//! 인프라(IaC 생성 · 보안 감사 · 옮길 운영 의존성) 화면과 개발환경(Devcontainer · Compose · 시드 · 런타임 점검) 화면.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use feedev_core::{
    AnalysisReportRecord, DesignStatus, InfraReadiness, InfraSubmission, ProjectDetail, ProjectRepo, SubmitInfraPr,
    design::{
        analyze::AsIsReport,
        devenv::{self, DevEnvBundle, RuntimeTool},
        infra::{
            self, DEFAULT_LOCAL_AWS_ENDPOINT, InfraAuditFinding, InfraBundle, InfraDatastore, InfraService, InfraSpec, LocalAwsActionRequest, LocalAwsBundle, LocalAwsInspectorSnapshot, LocalAwsStatus,
            LocalAwsTestEventRequest, OpsCoverage,
        },
        spec::SpecFile,
    },
    perm,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    analysis_page::{OpenMenu, write_files, write_question},
    app::menu_label,
    client::Api,
    code_runner::{self, SpecWritePlan, WriteMode},
    local_settings,
    ui::{self, chip, error_banner, field, note},
};

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

/// 알림의 종류. 결과에 맞는 색으로 보인다(실패는 따로 빨간 오류 띠로 보인다)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tone {
    #[default]
    Info,
    Ok,
    Warn,
}

fn notice_box(msg: &str, tone: Tone, cx: &App) -> Div {
    let (border, text) = match tone {
        Tone::Ok => (cx.theme().success, cx.theme().success),
        Tone::Warn => (cx.theme().warning, cx.theme().foreground),
        Tone::Info => (cx.theme().border, cx.theme().foreground),
    };
    div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().text_color(text).child(msg.to_string())
}

// ---- 판단 도우미 --------------------------------------------------------------------

/// 데이터저장소 종류를 사람이 읽는 이름으로
pub fn datastore_label(kind: &str) -> String {
    match kind {
        "postgres" => "PostgreSQL",
        "mysql" => "MySQL",
        "mariadb" => "MariaDB",
        "redis" => "Redis",
        "s3" => "파일 저장소(S3)",
        "queue" => "메시지 큐",
        other => other,
    }
    .to_string()
}

/// 분석에서 찾은 기존 시스템의 DB 엔진(연계 신호에서)
pub fn legacy_db_engines(rep: &AsIsReport) -> Vec<String> {
    const ENGINES: [&str; 7] = ["mariadb", "mysql", "oracle", "mssql", "sql server", "postgresql", "mongodb"];
    rep.integrations.iter().filter(|i| ENGINES.iter().any(|e| i.to_ascii_lowercase().contains(e))).cloned().collect()
}

/// 기존 시스템의 스택 요약: 프레임워크, 많이 쓴 언어 둘, DB
pub fn legacy_stack(rep: &AsIsReport) -> Vec<String> {
    let mut out = rep.frameworks.clone();
    let mut langs: Vec<(&String, &usize)> = rep.languages.iter().collect();
    langs.sort_by(|a, b| b.1.cmp(a.1));
    out.extend(langs.into_iter().take(2).map(|(l, _)| l.clone()));
    out.extend(legacy_db_engines(rep));
    out
}

/// 서비스 칩: 'api · node:24-alpine(제안) · 포트 8080 · 기존 Spring Boot 2.3.12.RELEASE · Java 1.8'
pub fn service_label(s: &InfraService) -> String {
    let proposed = if s.runtime_status == "제안" { "(제안)" } else { "" };
    let legacy = if s.legacy_runtime.is_empty() { String::new() } else { format!(" · 기존 {}", s.legacy_runtime) };
    format!("{} · {}{proposed} · 포트 {}{legacy}", s.id, s.runtime, s.port)
}

fn engine_of(d: &InfraDatastore) -> String {
    if d.engine.is_empty() { datastore_label(&d.kind) } else { d.engine.clone() }
}

/// 저장소 칩: 'main-db · PostgreSQL 16(제안) · 기존 MariaDB'
pub fn datastore_chip_label(d: &InfraDatastore) -> String {
    let proposed = if d.kind_status == "제안" { "(제안)" } else { "" };
    let legacy = if d.legacy_engine.is_empty() { String::new() } else { format!(" · 기존 {}", d.legacy_engine) };
    format!("{} · {}{proposed}{legacy}", d.id, engine_of(d))
}

/// 분석이 채운 레거시 값(기존 스택 요약, 서비스의 기존 실행 환경, 저장소의 기존 엔진)이 묶음에 있는지.
/// 있으면 데스크톱이 분석의 연계 이름으로 따로 짐작하지 않는다
pub fn has_legacy_values(spec: &InfraSpec) -> bool {
    !spec.basis.is_empty() || spec.services.iter().any(|s| !s.legacy_runtime.is_empty()) || spec.datastores.iter().any(|d| !d.legacy_engine.is_empty())
}

/// 기존 DB와 제안된 DB가 다를 때의 안내. 엔진 이름 뒤에 조사를 붙이지 않도록 괄호에 넣는다(예: 'Oracle를' 같은 어색한 말이 나오지 않게)
pub fn engine_change_warning(legacy: &str, proposed: &str) -> String {
    format!("기존 시스템의 DB({legacy})와 제안된 DB({proposed})가 다릅니다. [{}]에서 목표 DB와 이관 방법을 확인하십시오.", menu_label("review"))
}

/// [Docker LocalStack 시작]을 막는 까닭. 보이는 파일과 다른 설계 기준의 파일을 쓰지 않는다
pub fn docker_up_problem(has_bundle: bool, stale: bool) -> Option<&'static str> {
    if !has_bundle {
        Some("먼저 [IaC 생성 및 보안 감사]를 실행하십시오")
    } else if stale {
        Some("설계 기준을 바꿨는데 파일은 앞 기준입니다. 먼저 [IaC 생성 및 보안 감사]로 다시 만든 뒤 Docker LocalStack을 시작하십시오.")
    } else {
        None
    }
}

/// [Docker LocalStack 시작·중지]가 쓰는 compose 파일(Docker 폴더 기준)
const DOCKER_COMPOSE_FILE: &str = "infra/local-aws/docker-compose.local-aws.yml";
/// Docker LocalStack 의 compose 프로젝트 이름. 만든 compose 파일이 있는 폴더 이름(local-aws)과 같아서, 예전에 다른 폴더(코드 폴더 등)에서 띄운 것도 같은 이름으로 끈다
const DOCKER_PROJECT: &str = "local-aws";

/// [Docker LocalStack 시작·중지]가 파일을 두는 폴더: 이 컴퓨터의 FEEDEV 앱 데이터 아래 프로젝트별 폴더.
/// 구현 코드 폴더에는 쓰지 않는다(추적하지 않는 파일로 남아 [AI 구현+검증]이 시작 전 확인에서 멈춘다). 코드 저장소에 넣을 infra/ 파일은 인프라 PR 로 올린다
pub fn docker_folder(slug: &str) -> PathBuf {
    docker_folder_in(&crate::local_server::app_dir(), slug)
}

/// 앱 데이터 폴더(`app_dir`) 아래 이 프로젝트의 Docker 폴더(`local-aws/<slug>`, 폴더 이름에 쓰지 못할 글자는 뺀다)
fn docker_folder_in(app_dir: &Path, slug: &str) -> PathBuf {
    let clean: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    app_dir.join("local-aws").join(if clean.is_empty() { "project" } else { &clean })
}

/// [Docker LocalStack 시작]이 파일을 쓸 폴더를 이 컴퓨터 설정과 함께 고른다. 늘 앱 데이터(`app_dir`)의 Docker 폴더다:
/// 설정에 이 프로젝트의 구현 코드 폴더나 설계 작업 폴더가 있어도 그 폴더는 고르지 않는다.
/// 앱 데이터 폴더가 그 폴더 안에 있으면 Docker 폴더도 그 안이 되므로, 고르지 않고 까닭을 돌려준다
pub fn pick_docker_folder(settings: &local_settings::LocalSettings, server: &str, slug: &str, app_dir: &Path) -> Result<PathBuf, String> {
    let folder = docker_folder_in(app_dir, slug);
    let project = [("구현 코드 폴더", settings.code_workspace_for(server, slug)), ("설계 작업 폴더", settings.workspace_for(server, slug))];
    match project.into_iter().find_map(|(what, dir)| dir.filter(|dir| folder.starts_with(dir)).map(|dir| (what, dir))) {
        Some((what, dir)) => Err(format!(
            "이 컴퓨터의 FEEDEV 앱 데이터 폴더({})가 이 프로젝트의 {what}({}) 안에 있습니다. Docker LocalStack 파일이 그 폴더에 남지 않게 아무 파일도 쓰지 않았습니다. {what}를 다시 고르십시오.",
            app_dir.display(),
            dir.display()
        )),
        None => Ok(folder),
    }
}

/// Docker LocalStack 을 켜고 끄는 명령(Docker 폴더에서 돌린다). 끌 때 구성 파일이 없으면 파일 없이 compose 프로젝트 이름으로 끈다
pub fn docker_command(up: bool, has_compose: bool) -> String {
    match (up, has_compose) {
        (true, _) => format!("docker compose -p {DOCKER_PROJECT} -f {DOCKER_COMPOSE_FILE} up -d"),
        (false, true) => format!("docker compose -p {DOCKER_PROJECT} -f {DOCKER_COMPOSE_FILE} down -v"),
        (false, false) => format!("docker compose -p {DOCKER_PROJECT} down -v"),
    }
}

/// [Docker LocalStack 시작] 확인 상자에 덧붙이는 안내: 어디에 쓰고 어디에는 쓰지 않는지, 코드 저장소에 넣을 파일은 어떻게 올리는지
pub const DOCKER_FOLDER_NOTE: &str =
    "이 폴더는 이 컴퓨터의 FEEDEV 앱 데이터 아래 이 프로젝트의 Docker 실행 파일 자리입니다. 구현 코드 폴더에는 쓰지 않습니다. 개발 코드 저장소에 넣을 인프라 파일은 [개발 코드 저장소에 PR로 올리기]로 올리십시오.";

/// 기존 DB 엔진과 제안된 엔진이 다른 저장소: (기존, 제안)
pub fn engine_changes(spec: &InfraSpec) -> Vec<(String, String)> {
    spec.datastores
        .iter()
        .filter(|d| !d.legacy_engine.is_empty())
        .map(|d| (d.legacy_engine.clone(), engine_of(d)))
        .filter(|(legacy, engine)| !engine.to_ascii_lowercase().contains(&legacy.to_ascii_lowercase()))
        .collect()
}

/// 옮길 운영 의존성 수: [빠짐, 확인 필요, 대응]
pub fn coverage_counts(list: &[OpsCoverage]) -> [usize; 3] {
    let count = |s: &str| list.iter().filter(|c| c.status == s).count();
    [count("빠짐"), count("확인 필요"), count("대응")]
}

/// 옮길 운영 의존성 한 줄을 (앞, 대응 리소스, 뒤)로 나눈다: ('[메일] 메일 발송', 'SES 발신자 …', ' · 메모 (파일:줄)').
/// 화면은 대응 리소스를 '→' 뒤에 굵게 보인다
pub fn coverage_parts(c: &OpsCoverage) -> (String, String, String) {
    let head = format!("[{}] {}", c.kind, c.name);
    let mut tail = String::new();
    if !c.note.is_empty() {
        tail.push_str(&format!(" · {}", c.note));
    }
    if !c.location.is_empty() {
        tail.push_str(&format!(" ({})", c.location));
    }
    (head, c.target.clone(), tail)
}

/// 옮길 운영 의존성의 대응 상태 색: 빠짐은 위험, 확인 필요는 주의, 대응은 좋음
pub fn coverage_mark(status: &str) -> Mark {
    match status {
        "빠짐" => Mark::Bad,
        "확인 필요" => Mark::Warn,
        "대응" => Mark::Good,
        _ => Mark::Plain,
    }
}

/// 옮길 운영 의존성 목록 아래의 안내. 대응한 것의 수를 함께 적는다(무엇으로 대응했는지는 각 줄의 '→' 뒤에 있다)
pub fn coverage_note(counts: [usize; 3]) -> String {
    let [missing, to_check, covered] = counts;
    let mut out = String::new();
    if covered > 0 {
        out.push_str(&format!("대응 {covered}건은 새 인프라 리소스가 맡습니다('→' 뒤가 그 리소스 이름). "));
    }
    if to_check > 0 {
        out.push_str(&format!("확인 필요 {to_check}건은 사람이 정할 것입니다. "));
    }
    if missing > 0 {
        out.push_str(&format!("빠진 {missing}건은 설계 원본의 인프라에 리소스를 더하거나 옮길 방법을 정한 뒤 다시 만드십시오."));
    } else {
        out.push_str("빠진 것은 없습니다.");
    }
    out
}

/// 감사 지적을 급한 것부터(P0 → P1 → P2)
pub fn sorted_findings(findings: &[InfraAuditFinding]) -> Vec<&InfraAuditFinding> {
    let rank = |s: &str| match s {
        "P0" => 0,
        "P1" => 1,
        "P2" => 2,
        _ => 3,
    };
    let mut out: Vec<&InfraAuditFinding> = findings.iter().collect();
    out.sort_by_key(|f| rank(&f.severity));
    out
}

/// 이 묶음에 없는 에뮬레이터 리소스. 같은 에뮬레이터를 다른 프로젝트가 함께 쓰는 중일 수 있다
pub fn foreign_resources(bundle: &LocalAwsBundle, insp: &LocalAwsInspectorSnapshot, prefix: &str) -> Vec<String> {
    let ours: BTreeSet<&str> = bundle.resources.iter().map(|r| r.name.as_str()).collect();
    let mut names: Vec<String> = Vec::new();
    names.extend(insp.buckets.iter().map(|b| b.name.clone()));
    names.extend(insp.queues.iter().map(|q| q.name.clone()));
    names.extend(insp.log_groups.iter().map(|l| l.name.clone()));
    names.extend(insp.dynamodb_tables.keys().cloned());
    names.into_iter().filter(|n| !ours.contains(n.as_str()) && (prefix.is_empty() || !n.contains(prefix))).collect()
}

/// 작업본의 이름. Git 프로젝트의 작업본은 서버가 받아 둔 사본이라 '서버 사본(main@1a2b3c4)'으로 부른다
fn work_label(status: Option<&DesignStatus>) -> String {
    match status {
        Some(s) if s.source == "git" => match &s.design_repo {
            Some(r) if !r.head_commit.is_empty() => format!("서버 사본({}@{})", r.branch, r.head_commit.chars().take(7).collect::<String>()),
            Some(r) if !r.branch.is_empty() => format!("서버 사본({})", r.branch),
            _ => "서버 사본(design/)".into(),
        },
        _ => "작업본".into(),
    }
}

fn version_label(v: &str, status: Option<&DesignStatus>) -> String {
    if v == "work" { work_label(status) } else { v.to_string() }
}

/// 묶음을 만든 설계 기준: '이 파일은 v0.2에서 만듦(1d3284f8)'. 서버가 기준을 돌려주지 않으면(예전 서버) 고른 기준과 버전의 내용 값으로 적는다
pub fn bundle_basis(version: &str, tree_hash: &str, picked: Option<&str>, status: Option<&DesignStatus>) -> String {
    let made_from = if version.is_empty() { picked.unwrap_or_default() } else { version };
    let tree: String = if tree_hash.is_empty() { status.and_then(|s| s.versions.iter().find(|m| m.id == made_from)).map(|m| m.tree_hash.chars().take(8).collect()).unwrap_or_default() } else { tree_hash.chars().take(8).collect() };
    let tree = if tree.is_empty() { String::new() } else { format!("({tree})") };
    format!("이 파일은 {}에서 만듦{tree}", version_label(made_from, status))
}

/// 코어 점검(앱 프로세스의 PATH)으로 찾지 못한 도구를, 데스크톱이 실행 파일을 찾는 자리(`agents::search_dirs`: Homebrew·~/.local/bin 등)에서 한 번 더 찾는다.
/// Finder로 연 앱은 PATH가 짧아 /opt/homebrew/bin의 mvn·gradle·psql을 못 볼 수 있다. 점검할 도구와 버전 인자는 코어의 목록(`RUNTIME_PROBES`)을 그대로 쓴다.
/// 앱이 시작할 때 그 자리들을 PATH 뒤에 더해 두면(인프라 카드 2의 Docker 감지도 그것으로 풀린다) 코어 점검이 이미 찾으므로 여기서는 고칠 것이 없다. 그 전에 연 화면과 시험을 위해 남겨 둔다
pub fn complete_runtimes(mut tools: Vec<RuntimeTool>, dirs: &[PathBuf]) -> Vec<RuntimeTool> {
    for tool in tools.iter_mut().filter(|t| !t.available) {
        let Some(&(_, _, bin, args)) = devenv::RUNTIME_PROBES.iter().find(|p| p.0 == tool.id) else { continue };
        // macOS의 /usr/bin/java는 JDK가 없으면 설치 창을 띄울 수 있어 코어가 따로 본다
        if bin == "java" {
            continue;
        }
        let Some(path) = crate::agents::find_binary(bin, dirs) else { continue };
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let out = crate::agents::run(&path, &args, &[], &std::env::temp_dir(), dirs, Duration::from_secs(15));
        if out.ok {
            tool.available = true;
            tool.version = out.output.lines().map(str::trim).find(|l| !l.is_empty() && !l.chars().all(|c| c == '-' || c == '=')).map(|l| l.chars().take(80).collect()).unwrap_or_default();
        }
    }
    tools
}

/// 설계 원본이 없거나 초안이 아직 없으면 할 일. 화면마다 같은 처방을 보인다
pub fn design_missing_hint(status: Option<&DesignStatus>, can_set_folder_here: bool) -> Option<String> {
    let st = status?;
    if st.source == "none" {
        return Some(crate::app::missing_design_hint(can_set_folder_here));
    }
    (!st.has_design && st.versions.is_empty()).then(|| format!("설계 초안이 아직 없습니다. [{}]에서 기존 코드를 분석해 초안과 첫 버전을 만드십시오.", menu_label("analysis")))
}

// ---- 배포 준비: 요약 · 인프라 PR · 이관 계획 -----------------------------------------

/// 칩·글의 색
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Plain,
    Good,
    Warn,
    Bad,
}

fn mark_chip(label: impl Into<SharedString>, mark: Mark, cx: &App) -> Div {
    let c = chip(label, cx);
    match mark {
        Mark::Plain => c,
        Mark::Good => c.border_color(cx.theme().success),
        Mark::Warn => c.border_color(cx.theme().warning),
        Mark::Bad => c.border_color(cx.theme().danger).text_color(cx.theme().danger),
    }
}

fn abbrev(text: &str, n: usize) -> String {
    text.trim().chars().take(n).collect()
}

/// 설계 기준의 이름(작업본은 '작업본')
fn version_name(v: &str, status: Option<&DesignStatus>) -> String {
    version_label(basis_key(v), status)
}

/// 설계 기준을 견줄 꼴: 빈 값은 작업본(`work`)이다(요청의 '비우면 작업본'과 같다)
fn basis_key(v: &str) -> &str {
    let v = v.trim();
    if v.is_empty() { "work" } else { v }
}

/// 기준과 내용 해시 한 마디: 'v0.2(1d3284f8)'. 해시를 모르면 기준 이름만
fn basis_with_hash(version: &str, tree_hash: &str, status: Option<&DesignStatus>) -> String {
    let hash = abbrev(tree_hash, 8);
    let name = version_name(version, status);
    if hash.is_empty() { name } else { format!("{name}({hash})") }
}

/// 인프라 PR의 새 가지 이름(서버와 같은 꼴): `feedev/infra-<버전>`. 작업본은 `work`
pub fn pr_branch(version: &str) -> String {
    format!("feedev/infra-{}", basis_key(version))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// 인프라 PR로 올릴 파일: 운영 IaC·로컬 AWS 묶음과 개발환경 묶음에서 서버와 같은 규칙(`feedev_core::design::infra_pr_path`:
/// `infra/` 아래 전부 · 맨 위 Dockerfile · 맨 위 docker-compose*.yml)으로 고른다. 같은 경로가 둘이면 앞의 것(인프라 묶음)을 쓴다.
/// 확인 창에 보이는 목록이다. 서버가 같은 생성기로 그 기준의 묶음을 다시 만들어 같은 규칙으로 올린다
pub fn pr_files(bundle: &InfraBundle, devenv: Option<&DevEnvBundle>) -> Vec<String> {
    let dev = devenv.into_iter().flat_map(|d| d.files.iter());
    let mut out: Vec<String> = Vec::new();
    for f in bundle.files.iter().chain(&bundle.local_aws.files).chain(dev).filter(|f| feedev_core::design::infra_pr_path(&f.path)) {
        if !out.contains(&f.path) {
            out.push(f.path.clone());
        }
    }
    out
}

/// 프로젝트 저장소 가운데 쓰임이 '개발 코드'인 것(인프라 PR을 올릴 곳)
pub fn code_repos_of(repos: Vec<ProjectRepo>) -> Vec<ProjectRepo> {
    repos.into_iter().filter(|r| r.role == "code").collect()
}

/// 대상 저장소: 고른 것이 아직 있으면 그것, 없으면 첫 개발 코드 저장소
pub fn pick_repo(repos: &[ProjectRepo], picked: Option<&str>) -> Option<String> {
    picked.filter(|id| repos.iter().any(|r| r.id == *id)).map(str::to_string).or_else(|| repos.first().map(|r| r.id.clone()))
}

/// 확인 창의 대상 저장소 한 줄: 'acme/order-api · 기준 가지 main (github.com)'
pub fn repo_line(r: &ProjectRepo) -> String {
    let host = if r.host_name.is_empty() { String::new() } else { format!(" ({})", r.host_name) };
    format!("{} · 기준 가지 {}{host}", r.path, if r.branch.is_empty() { "기본 가지" } else { r.branch.as_str() })
}

/// 대상 저장소를 서버가 받아 오지 못한 상태면 올리기 전에 알린다(같은 연결로 올리므로 토큰·주소 문제면 올리기도 실패한다)
pub fn repo_warning(r: &ProjectRepo) -> Option<String> {
    (r.state == "error").then(|| {
        let why = if r.error.trim().is_empty() { String::new() } else { format!("({})", r.error.trim()) };
        format!("대상 저장소를 서버가 받아 오지 못한 상태입니다{why}. 올리기 전에 [{}]에서 동기화와 연결 토큰을 확인하십시오.", menu_label("repos"))
    })
}

/// 개발 코드 저장소가 있는지. 저장소 목록을 알면 그것으로, 모르면(저장소를 볼 권한이 없는 등) 서버 요약으로 본다. 둘 다 모르면 `None`
pub fn code_repo_known(repos: Option<&[ProjectRepo]>, readiness: Option<&InfraReadiness>) -> Option<bool> {
    repos.map(|r| !r.is_empty()).or(readiness.map(|r| r.code_repo_ready))
}

/// 개발 코드 저장소가 없을 때의 안내(서버가 막을 때의 문구와 같다)
pub fn no_code_repo_message() -> String {
    format!("인프라를 올릴 개발 코드 저장소가 없습니다. [{}]에서 쓰임을 개발 코드로 연결하십시오", menu_label("repos"))
}

/// 저장소를 연결하는 사람. [저장소]를 볼 수만 있는 사람(개발자)은 연결하지 못한다
const REPO_MANAGER_NOTE: &str = "개발 코드 저장소 연결은 저장소 관리 권한이 있는 사람(프로젝트 관리자)이 합니다.";

/// 개발 코드 저장소가 없을 때 단추 아래 안내. 연결할 수 있는 사람에게는 서버와 같은 문구를, 그 밖에는 요청하라고 적는다
pub fn no_repo_guidance(can_manage_repos: bool) -> String {
    if can_manage_repos { no_code_repo_message() } else { format!("인프라를 올릴 개발 코드 저장소가 없습니다. {REPO_MANAGER_NOTE} 그 사람에게 연결을 요청하십시오") }
}

/// [개발 코드 저장소에 PR로 올리기]를 막는 까닭. 없으면 누를 수 있다
pub fn pr_block_reason(can_work: bool, code_repo: Option<bool>, has_bundle: bool, stale: bool) -> Option<String> {
    if !can_work {
        return Some("인프라 PR은 설계 작업 권한이 있는 사람이 올립니다. 담당자에게 요청하십시오".into());
    }
    if code_repo == Some(false) {
        return Some(no_code_repo_message());
    }
    if !has_bundle {
        return Some("먼저 [IaC 생성 및 보안 감사]로 올릴 파일을 만드십시오".into());
    }
    stale.then(|| "설계 기준을 바꿨는데 파일은 앞 기준입니다. [IaC 생성 및 보안 감사]로 다시 만든 뒤 올리십시오".into())
}

/// 단추 아래에 보일 막는 까닭과, 저장소가 없어 막혔는지(빨갛게 보인다). 저장소가 없어 막힌 때만 연결할 사람에 맞춘 안내로 바꾼다
/// (설계 작업 권한이 없어 막힌 까닭은 그대로 보인다)
pub fn pr_block_text(reason: &str, can_work: bool, code_repo: Option<bool>, can_manage_repos: bool) -> (String, bool) {
    if can_work && code_repo == Some(false) { (no_repo_guidance(can_manage_repos), true) } else { (reason.to_string(), false) }
}

/// 인프라 PR을 올린 결과의 갈래
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PrOutcome {
    /// 가지와 PR이 있다
    Opened,
    /// 가지는 올렸지만 PR을 만들지 못했다
    BranchOnly,
    /// 올릴 변경이 없었다: 개발 코드 저장소의 기준 가지에 같은 인프라 파일이 이미 있다(이미 반영됨). 실패가 아니다
    Reflected,
}

pub fn pr_outcome(sub: &InfraSubmission) -> PrOutcome {
    if !sub.change_url.trim().is_empty() {
        PrOutcome::Opened
    } else if reflected(sub) {
        PrOutcome::Reflected
    } else {
        PrOutcome::BranchOnly
    }
}

/// 서버가 '올릴 변경이 없다(이미 반영됨)'고 알린 글인지: 새 서버의 '이미 반영됨' 기록, 예전 서버의 409 '…이미 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다'
fn already_there(text: &str) -> bool {
    ["이미 반영", "올릴 변경이 없습니다", "이미 같은 인프라 파일이 있습니다"].iter().any(|mark| text.contains(mark))
}

/// '이미 반영됨' 기록인지: PR 없이, 개발 코드 저장소의 기준 가지에 같은 인프라 파일이 이미 있다고 적혀 있다(같은 내용 다시 올리기의 결과)
pub fn reflected(sub: &InfraSubmission) -> bool {
    sub.change_url.trim().is_empty() && already_there(&sub.error)
}

/// 브라우저로 열 PR 주소. http(s) 주소만 연다(서버가 준 글을 다른 꼴의 주소로 열지 않게)
pub fn pr_web_url(sub: &InfraSubmission) -> Option<String> {
    let url = sub.change_url.trim();
    let low = url.to_ascii_lowercase();
    ((low.starts_with("https://") || low.starts_with("http://")) && !url.contains(char::is_whitespace)).then(|| url.to_string())
}

fn pr_name(sub: &InfraSubmission) -> String {
    if sub.change_number.trim().is_empty() { "PR".into() } else { format!("PR #{}", sub.change_number.trim()) }
}

/// 카드 3(인프라 PR)의 설명. 올라가는 파일은 서버와 같은 규칙(`feedev_core::design::infra_pr_path`)으로 고른다: 하위 폴더의 Dockerfile·compose 는 올라가지 않는다
const PR_CARD_NOTE: &str = "인프라 파일(infra/ 아래 전부 · 맨 위 Dockerfile · 맨 위 docker-compose*.yml)을 개발 코드 저장소의 새 가지 feedev/infra-<버전>에 올리고 PR을 만듭니다. 서버가 같은 생성기로 그 기준의 파일을 다시 만들어 올리고, 올린 기록(버전 · 내용 해시 · 커밋 · PR)을 남깁니다. 기준 가지에는 직접 올리지 않습니다.";

/// '이미 반영됨'(올릴 변경이 없음)의 다음 할 일. 배포 준비 요약과 올린 결과가 같은 말을 쓴다
const REFLECTED_NEXT: &str = "다음: 이 기준의 인프라 파일은 개발 코드 저장소의 기준 가지에 이미 들어 있어 올릴 변경이 없습니다(이미 반영됨). 배포 준비를 마쳤습니다. 설계를 바꾸면 [IaC 생성 및 보안 감사]로 다시 만든 뒤 올리십시오.";

/// 올린 결과 알림: (결과 한 줄, 다음 할 일, 오류 색으로 보일지)
pub fn pr_result_text(sub: &InfraSubmission) -> (String, String, bool) {
    let commit = abbrev(&sub.commit, 7);
    let at = if commit.is_empty() { String::new() } else { format!(" · 커밋 {commit}") };
    // 서버가 가지 이름을 비워 보내도 '가지 ' 꼬리만 남지 않게 한다
    let branch = if sub.branch.trim().is_empty() { String::new() } else { format!(" · 가지 {}", sub.branch.trim()) };
    match pr_outcome(sub) {
        PrOutcome::Opened => (
            format!("인프라 PR을 올렸습니다({}){branch}{at}", pr_name(sub)),
            "다음: 개발 코드 저장소에서 PR을 검토하고 병합하십시오. 운영 클라우드 적용(terraform plan·apply)은 병합한 뒤 그 저장소의 배포 절차를 따릅니다. 설계를 바꾸면 다시 만들어 올리십시오.".into(),
            false,
        ),
        // 같은 내용을 다시 올렸다: 서버 글(어느 가지에 이미 있는지)을 그대로 보이고, 토큰·다시 보내기 안내는 하지 않는다
        PrOutcome::Reflected => {
            let why = sub.error.trim();
            (if why.contains("이미 반영") { why.to_string() } else { format!("이미 반영됨: {why}") }, REFLECTED_NEXT.into(), false)
        }
        PrOutcome::BranchOnly => {
            // 서버의 오류 글은 보통 '가지는 올렸지만 …을 만들지 못했습니다: 까닭'이다. 겹쳐 쓰지 않는다
            let head = if sub.error.trim().is_empty() { "가지는 올렸지만 PR을 만들지 못했습니다".to_string() } else { sub.error.trim().to_string() };
            (
                format!("{head}{branch}{at}"),
                format!(
                    "다음: [PR만 다시 만들기]를 누르면 가지는 그대로 두고 PR만 다시 만듭니다. 계속 실패하면 호스트에서 이 가지로 PR을 직접 만들거나, [{}]에서 연결 토큰에 PR 쓰기 권한이 있는지 확인하십시오.",
                    menu_label("repos")
                ),
                true,
            )
        }
    }
}

/// 같은 인프라 파일을 같은 저장소에 이미 올린 가장 최근 기록.
/// 올라갈 파일의 내용 해시(`content_hash`, F-1)를 알면 그것으로 견준다: 버전이 달라도 파일이 같으면 같은 내용이다(화면·문서만 바꾼 새 버전 등).
/// 내용 해시가 없는 기록(예전 서버)은 설계 기준(버전·설계 해시)으로 견주고, 그 해시도 모르면 견주지 않는다. 작업본은 빈 값과 `work`를 같은 기준으로 본다
pub fn already_submitted<'a>(subs: &'a [InfraSubmission], version: &str, tree_hash: &str, content_hash: &str, repo: Option<&str>) -> Option<&'a InfraSubmission> {
    let (hash, content) = (tree_hash.trim(), content_hash.trim());
    subs.iter().filter(|s| repo.is_none_or(|r| s.repo_name.is_empty() || s.repo_name == r)).find(|s| match s.content_hash.trim() {
        sent if !content.is_empty() && !sent.is_empty() => sent == content,
        _ => !hash.is_empty() && basis_key(&s.version) == basis_key(version) && s.tree_hash.trim() == hash,
    })
}

/// 확인 창에서 같은 내용을 이미 올렸을 때의 안내(`prev`는 `already_submitted`가 찾은 기록, `version`은 지금 올리려는 기준)
pub fn same_content_note(prev: &InfraSubmission, version: &str, status: Option<&DesignStatus>) -> String {
    let line = submission_line(prev, status);
    if reflected(prev) {
        format!("이 인프라 파일은 개발 코드 저장소의 기준 가지에 이미 들어 있습니다({line}). 올릴 변경이 없습니다.")
    } else if basis_key(&prev.version) == basis_key(version) {
        format!("같은 내용을 이미 올렸습니다({line}). 다시 올리면 앞 결과를 돌려주고, PR이 없으면 PR만 다시 만듭니다.")
    } else if pr_outcome(prev) == PrOutcome::BranchOnly {
        // 다른 기준으로 가지만 올라갔다: 검토할 PR이 없으므로 'PR을 병합하라'고 하지 않는다
        format!(
            "같은 인프라 파일을 {} 기준으로 가지에만 올렸고 PR은 없습니다({line}). 그 가지로 PR을 만들려면 위 '설계 기준'에서 {} 단추를 눌러 그 기준으로 다시 올리거나 호스트에서 직접 만드십시오.",
            version_name(&prev.version, status),
            version_name(&prev.version, status)
        )
    } else {
        format!(
            "같은 인프라 파일을 {} 기준으로 이미 올렸습니다({line}). 그 PR을 아직 병합하지 않았으면 다시 올리지 말고 그 PR을 검토·병합하십시오. 병합했으면 다시 올려도 '이미 반영됨'으로 끝납니다.",
            version_name(&prev.version, status)
        )
    }
}

/// 올린 기록 줄 앞의 칩: PR 번호(좋음) · '이미 반영됨'(좋음: 올릴 변경이 없었음) · 'PR 없음'(가지만 올라감)
pub fn history_chip(s: &InfraSubmission) -> (String, Mark) {
    match pr_outcome(s) {
        PrOutcome::Opened => (pr_name(s), Mark::Good),
        PrOutcome::Reflected => ("이미 반영됨".into(), Mark::Good),
        PrOutcome::BranchOnly => ("PR 없음".into(), Mark::Bad),
    }
}

/// 올린 기록 한 줄: '2026-11-30 10:12 · v0.2(1d3284f8) · acme/order-api · 가지 feedev/infra-v0.2 · 커밋 abc1234 · 김개발'
pub fn submission_line(s: &InfraSubmission, status: Option<&DesignStatus>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !s.submitted_at.trim().is_empty() {
        parts.push(crate::analysis_page::local_time(&s.submitted_at));
    }
    parts.push(basis_with_hash(&s.version, &s.tree_hash, status));
    if !s.repo_name.trim().is_empty() {
        parts.push(s.repo_name.trim().to_string());
    }
    if !s.branch.trim().is_empty() {
        parts.push(format!("가지 {}", s.branch.trim()));
    }
    let commit = abbrev(&s.commit, 7);
    if !commit.is_empty() {
        parts.push(format!("커밋 {commit}"));
    }
    if !s.submitted_by.trim().is_empty() {
        parts.push(s.submitted_by.trim().to_string());
    }
    parts.join(" · ")
}

/// 로컬 AWS 확인 상태의 이름
pub fn local_smoke_label(state: &str) -> &'static str {
    match state {
        "passed" => "통과",
        "failed" => "실패",
        _ => "아직 안 함",
    }
}

/// 마지막 인프라 PR이 지금 올라갈 것과 달라진 까닭
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outdated {
    /// 올라갈 인프라 파일의 내용 해시가 다르다(F-1: 둘 다 알 때)
    Files,
    /// 내용 해시를 모른다(예전 서버): 설계 기준(버전 이름, 작업본은 설계 해시)이 다르다
    Design,
}

/// 마지막 인프라 PR을 올린 뒤 지금 기준으로 올라갈 것이 달라졌는지와 그 까닭. 달라졌으면 다시 올려야 한다.
/// 요약과 마지막 PR이 둘 다 올라갈 인프라 파일의 내용 해시(`content_hash`)를 알면 그것만 견준다: 화면·문서만 바꾼 새 버전은 같은 파일을 만들므로 다시 올릴 것이 없다.
/// 하나라도 비면(예전 서버) 버전 이름으로 견주고, 작업본끼리만 설계 해시를 견준다(둘 다 알 때)
pub fn last_pr_outdated_why(r: &InfraReadiness) -> Option<Outdated> {
    let p = r.last_pr.as_ref()?;
    if r.version.trim().is_empty() {
        return None;
    }
    let (now, sent) = (r.content_hash.trim(), p.content_hash.trim());
    if !now.is_empty() && !sent.is_empty() {
        return (now != sent).then_some(Outdated::Files);
    }
    if basis_key(&p.version) != basis_key(&r.version) {
        return Some(Outdated::Design);
    }
    let (now, sent) = (r.tree_hash.trim(), p.tree_hash.trim());
    (basis_key(&r.version) == "work" && !now.is_empty() && !sent.is_empty() && now != sent).then_some(Outdated::Design)
}

/// 마지막 인프라 PR을 다시 올려야 하는지(`last_pr_outdated_why`가 있는지)
pub fn last_pr_outdated(r: &InfraReadiness) -> bool {
    last_pr_outdated_why(r).is_some()
}

/// 마지막 PR 칩의 덧붙임: ' · 그 뒤 인프라 파일이 바뀜'(내용 해시로 앎) · ' · 그 뒤 설계가 바뀜'(예전 서버: 설계 기준으로 앎)
fn outdated_tail(why: Option<Outdated>) -> &'static str {
    match why {
        Some(Outdated::Files) => " · 그 뒤 인프라 파일이 바뀜",
        Some(Outdated::Design) => " · 그 뒤 설계가 바뀜",
        None => "",
    }
}

/// 배포 준비 요약의 칩: 감사 · 빠진 운영 의존성 · 로컬 AWS 확인 · 개발 코드 저장소 · 마지막 PR
pub fn readiness_marks(r: &InfraReadiness, status: Option<&DesignStatus>) -> Vec<(String, Mark)> {
    let [p0, p1, p2] = r.audit_counts;
    let audit = if p0 > 0 { Mark::Bad } else if p1 > 0 { Mark::Warn } else { Mark::Good };
    let ops = if r.missing_ops.is_empty() { Mark::Good } else { Mark::Bad };
    let smoke = match r.local_smoke.as_str() {
        "passed" => Mark::Good,
        "failed" => Mark::Bad,
        _ => Mark::Warn,
    };
    let pr = match &r.last_pr {
        None => ("마지막 PR: 아직 없음".to_string(), Mark::Plain),
        Some(p) if pr_outcome(p) == PrOutcome::BranchOnly => ("마지막 PR: 가지만 올라감(PR 없음)".to_string(), Mark::Bad),
        Some(p) => {
            // 올린 뒤 올라갈 것이 달라졌으면 다시 올릴 것이라 주의 색으로 보인다(까닭: 인프라 파일이 바뀜, 예전 서버면 설계가 바뀜)
            let why = last_pr_outdated_why(r);
            let name = if pr_outcome(p) == PrOutcome::Reflected {
                "이미 반영됨".to_string()
            } else if p.change_number.trim().is_empty() {
                "올림".to_string()
            } else {
                format!("#{}", p.change_number.trim())
            };
            (format!("마지막 PR: {name} · {} 기준{}", version_name(&p.version, status), outdated_tail(why)), if why.is_some() { Mark::Warn } else { Mark::Good })
        }
    };
    vec![
        (format!("보안 감사 P0 {p0} · P1 {p1} · P2 {p2}"), audit),
        (format!("빠진 운영 의존성 {}건", r.missing_ops.len()), ops),
        (format!("로컬 AWS 확인: {}", local_smoke_label(&r.local_smoke)), smoke),
        (if r.code_repo_ready { "개발 코드 저장소: 연결됨" } else { "개발 코드 저장소: 없음" }.to_string(), if r.code_repo_ready { Mark::Good } else { Mark::Bad }),
        pr,
    ]
}

/// 보안 차단·빠진 운영 의존성을 고친 뒤 할 일(`done`: '인프라 값을 고친' 꼴). 요약의 기준이 이미 만든 버전이면 그 버전으로 다시 만들어도 같으므로,
/// 작업본에서 고치고 새 버전을 만든 뒤 그 버전으로 다시 만들라고 한다(그대로 따라 해도 요약이 바뀌지 않는 길을 막는다)
fn fix_then_rebuild(version: &str, done: &str) -> String {
    if basis_key(version) == "work" {
        format!("설계 원본의 {done} 뒤 [IaC 생성 및 보안 감사]로 다시 만드십시오.")
    } else {
        format!(
            "{} 버전은 다시 만들어도 내용이 같습니다. 작업본(설계 원본)의 {done} 뒤 [{}]에서 새 버전을 만들고, 아래 '설계 기준'을 그 버전으로 바꿔 [IaC 생성 및 보안 감사]로 다시 만드십시오.",
            version_name(version, None),
            menu_label("work")
        )
    }
}

/// 배포 준비의 다음 할 일 한 줄(이 화면의 단추 이름으로 적는다). 급한 것부터: 보안 차단 → 빠진 운영 의존성 → 로컬 AWS 확인 → 개발 코드 저장소 → PR.
/// `remote` 는 팀 서버(이 컴퓨터가 아님)에 붙어 있는지다. 그때 로컬 AWS 에뮬레이터는 서버 컴퓨터에서 뜬다
pub fn readiness_next_step(r: &InfraReadiness, remote: bool) -> String {
    if r.version.trim().is_empty() {
        return format!("다음: 설계 원본이 아직 없습니다. [{}]에서 기존 코드를 분석해 초안과 첫 버전을 만드십시오.", menu_label("analysis"));
    }
    let [p0, _, _] = r.audit_counts;
    if p0 > 0 {
        return format!("다음: 보안 차단(P0) {p0}건을 먼저 고치십시오. {}", fix_then_rebuild(&r.version, "인프라 값을 고친"));
    }
    if !r.missing_ops.is_empty() {
        let shown: Vec<&str> = r.missing_ops.iter().take(3).map(String::as_str).collect();
        let more = if r.missing_ops.len() > shown.len() { format!(" 외 {}건", r.missing_ops.len() - shown.len()) } else { String::new() };
        return format!(
            "다음: 빠진 운영 의존성 {}건({}{more})을 새 인프라에 대응시키십시오. {}",
            r.missing_ops.len(),
            shown.join(", "),
            fix_then_rebuild(&r.version, "인프라에 리소스를 더하거나 옮길 방법을 정한")
        );
    }
    match r.local_smoke.as_str() {
        "passed" => {}
        "failed" => return "다음: 로컬 AWS 확인이 실패했습니다. [로컬 AWS 인프라 생성·적용]을 다시 하고 실패한 확인 줄을 보십시오.".into(),
        // 팀 서버면 적용과 에뮬레이터는 서버 컴퓨터에서 돈다(아래 카드 2의 경고와 같은 말)
        _ if remote => {
            return "다음: [로컬 AWS 인프라 생성·적용]으로 서버 컴퓨터의 로컬 AWS 에뮬레이터에 리소스를 만들고 왕복 확인을 하십시오. 에뮬레이터는 서버 컴퓨터에서 뜨므로 이 컴퓨터의 앱이나 코드는 그 주소(127.0.0.1…)에 붙을 수 없습니다.".into();
        }
        _ => return "다음: [로컬 AWS 인프라 생성·적용]으로 이 컴퓨터에서 리소스를 만들고 왕복 확인을 하십시오.".into(),
    }
    if !r.code_repo_ready {
        return format!("다음: [{}]에서 개발 코드 저장소를 연결하십시오(쓰임: 개발 코드). 그래야 인프라 파일을 PR로 올릴 수 있습니다.", menu_label("repos"));
    }
    match &r.last_pr {
        None => "다음: [개발 코드 저장소에 PR로 올리기]로 인프라 파일을 올리십시오.".into(),
        // 올린 뒤 올라갈 것이 달라졌다(가지만 올라간 것도 같다): 지금 기준으로 다시 올린다
        Some(p) if last_pr_outdated(r) => {
            // '이미 반영됨' 기록은 PR이 없다
            let what = if pr_outcome(p) == PrOutcome::Reflected {
                "인프라 파일".to_string()
            } else if p.change_number.trim().is_empty() {
                "인프라 PR".to_string()
            } else {
                format!("인프라 PR(#{})", p.change_number.trim())
            };
            let files = last_pr_outdated_why(r) == Some(Outdated::Files);
            let (sent, now) = (basis_with_hash(&p.version, &p.tree_hash, None), basis_with_hash(&r.version, &r.tree_hash, None));
            // 같은 설계 기준인데 파일이 바뀌었으면(생성기가 바뀐 서버 등) 기준 대신 파일의 내용 해시를 견주어 보인다
            let compared = if files && sent == now { format!("올린 파일 {} · 지금 {}", abbrev(&p.content_hash, 8), abbrev(&r.content_hash, 8)) } else { format!("올린 기준 {sent} · 지금 {now}") };
            format!(
                "다음: 마지막 {what}을 올린 뒤 {}({compared}). [개발 코드 저장소에 PR로 올리기]로 지금 기준의 파일을 다시 올리십시오.",
                if files { "올라갈 인프라 파일이 바뀌었습니다" } else { "설계가 바뀌었습니다" }
            )
        }
        // 같은 파일이 개발 코드 저장소의 기준 가지에 이미 있다: 끝났다
        Some(p) if pr_outcome(p) == PrOutcome::Reflected => REFLECTED_NEXT.into(),
        // 가지만 올라갔다. 같은 파일을 다른 기준으로 올린 것이면(내용 해시가 같음) 그 기준을 밝힌다(이 기준으로 올리면 가지 이름이 다르다)
        Some(p) if pr_outcome(p) == PrOutcome::BranchOnly && basis_key(&p.version) != basis_key(&r.version) => format!(
            "다음: 같은 인프라 파일을 {} 기준으로 올린 가지{}에 PR이 없습니다. [개발 코드 저장소에 PR로 올리기]로 다시 올려 PR을 만드십시오(호스트에서 그 가지로 PR을 직접 만들어도 됩니다).",
            version_name(&p.version, None),
            if p.branch.trim().is_empty() { String::new() } else { format!("({})", p.branch.trim()) }
        ),
        Some(p) if pr_outcome(p) == PrOutcome::BranchOnly => "다음: 가지는 올라갔지만 PR이 없습니다. 같은 기준으로 [개발 코드 저장소에 PR로 올리기]를 다시 하면 가지는 그대로 두고 PR만 다시 만듭니다(호스트에서 그 가지로 직접 만들어도 됩니다).".into(),
        Some(p) => format!(
            "다음: 개발 코드 저장소에서 올린 PR{}을 검토하고 병합하십시오. 설계를 바꾸면 다시 만들어 올리십시오.",
            if p.change_number.trim().is_empty() { String::new() } else { format!("(#{})", p.change_number.trim()) }
        ),
    }
}

/// 화면을 처음 열 때의 설계 기준: 작업본(design/)이 있으면 작업본, 없으면 최근 버전(그것도 없으면 작업본). 배포 준비 요약도 이 기준으로 받는다
pub fn default_basis(status: Option<&DesignStatus>) -> String {
    match status {
        Some(s) if !s.has_design => s.versions.last().map(|v| v.id.clone()).unwrap_or_else(|| "work".into()),
        _ => "work".into(),
    }
}

/// [요약 기준(vX)으로 바꾸기] 단추의 이름
pub fn basis_switch_label(summary: &str, status: Option<&DesignStatus>) -> String {
    format!("요약 기준({})으로 바꾸기", version_name(summary, status))
}

/// 배포 준비 요약의 기준(`summary`: 서버가 실제로 쓴 기준)과 이 화면의 기준(`screen`)이 다를 때의 안내. 같으면 없다.
/// 예전 서버는 화면의 기준을 받지 않고 최근 버전으로 센다. 그러면 작업본에서 고치고 다시 만들어도 요약이 바뀌지 않는다
pub fn basis_gap_note(summary: &str, screen: &str, status: Option<&DesignStatus>) -> Option<String> {
    let summary = summary.trim();
    if summary.is_empty() || basis_key(summary) == basis_key(screen) {
        return None;
    }
    let why = if basis_key(screen) == "work" { format!(" 작업본에서 고친 것은 [{}]에서 새 버전을 만들어야 요약에 반영됩니다.", menu_label("work")) } else { String::new() };
    Some(format!(
        "배포 준비 요약은 {} 기준이고 이 화면은 {} 기준입니다. 위 다음 할 일을 이 화면에서 해도 요약은 바뀌지 않습니다.{why} 요약과 같은 기준으로 보려면 [{}]를 누르십시오.",
        version_name(summary, status),
        version_name(screen, status),
        basis_switch_label(summary, status)
    ))
}

/// 이 화면에서 '이미 반영됨'으로 끝난 올리기(`here`)가 요약과 같은 기준·같은 설계면, 요약이 '다시 올리라'거나 '가지만 올라감'이라고 할 때 그것을 마지막 PR로 본다
/// (열린 PR이 지금 것이면 그대로 둔다). 예전 서버는 같은 내용을 다시 올리면 409('올릴 변경이 없습니다')로 막고 기록을 남기지 않아, 그대로면 요약이 끝나지 않는다.
/// 가지만 올라간 뒤 그 가지를 호스트에서 직접 병합하고 지웠으면 다시 올릴 때 '이미 반영됨'이 된다. 그때도 요약이 'PR만 다시 만들라'에 머물지 않게 한다
pub fn with_reflected(r: &InfraReadiness, here: Option<&InfraSubmission>) -> InfraReadiness {
    let same_design = |s: &InfraSubmission| {
        let (a, b) = (s.tree_hash.trim(), r.tree_hash.trim());
        a.is_empty() || b.is_empty() || a == b
    };
    let superseded = |p: &InfraSubmission| last_pr_outdated(r) || pr_outcome(p) != PrOutcome::Opened;
    match here.filter(|s| reflected(s) && !r.version.trim().is_empty() && basis_key(&s.version) == basis_key(&r.version) && same_design(s)) {
        Some(s) if r.last_pr.as_ref().is_none_or(superseded) => InfraReadiness { last_pr: Some(s.clone()), ..r.clone() },
        _ => r.clone(),
    }
}

/// 이관 계획 문서의 한 항목. `marker`는 '☐'(확인할 것) · '☑'(확인함) · '·'(목록) · '1.'(차례)
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanItem {
    pub marker: String,
    pub text: String,
}

/// 이관 계획 문서의 한 묶음(소제목과 그 아래 항목)
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PlanSection {
    pub heading: String,
    pub items: Vec<PlanItem>,
}

/// 인프라 묶음의 이관 계획(`infra/migration/…`): 설명 문서에서 뽑은 확인 목록과 함께 든 파일(이관 도구 설정 초안 등)
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct MigrationPlan {
    /// 설명 문서(README 등)의 경로. 없으면 빈 글
    pub readme: String,
    pub title: String,
    pub sections: Vec<PlanSection>,
    /// `infra/migration/` 아래의 모든 파일(설명 문서 포함)
    pub files: Vec<String>,
}

fn md_heading(line: &str) -> Option<String> {
    let level = line.chars().take_while(|c| *c == '#').count();
    let rest = line.get(level..)?;
    ((1..=6).contains(&level) && rest.starts_with(' ')).then(|| rest.trim().trim_end_matches('#').trim().to_string())
}

fn md_clean(text: &str) -> String {
    text.replace("**", "").replace("__", "").trim().to_string()
}

/// 체크 칸(`[ ]`·`[x]`)으로 시작하면 (표식, 나머지)
fn md_checkbox(text: &str) -> Option<(&'static str, &str)> {
    let t = text.trim_start();
    for (prefix, marker) in [("[ ]", "☐"), ("[x]", "☑"), ("[X]", "☑")] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return Some((marker, rest.trim_start()));
        }
    }
    None
}

fn md_list_item(line: &str) -> Option<PlanItem> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(match md_checkbox(rest) {
                Some((marker, text)) => PlanItem { marker: marker.into(), text: md_clean(text) },
                None => PlanItem { marker: "·".into(), text: md_clean(rest) },
            });
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = line.get(digits..)?;
    if digits > 0 && (rest.starts_with(". ") || rest.starts_with(") ")) {
        let text = &rest[2..];
        return Some(match md_checkbox(text) {
            Some((marker, text)) => PlanItem { marker: marker.into(), text: md_clean(text) },
            None => PlanItem { marker: format!("{}.", &line[..digits]), text: md_clean(text) },
        });
    }
    None
}

fn md_table_cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| md_clean(c)).collect()
}

fn md_table_rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// 이관 계획 설명 문서(Markdown)에서 (제목, 소제목별 항목)을 뽑는다. 목록·체크 칸·차례 번호·표의 행을 항목으로 본다(표의 머리 행과 코드 블록은 뺀다)
pub fn parse_plan(text: &str) -> (String, Vec<PlanSection>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut title = String::new();
    let mut sections: Vec<PlanSection> = Vec::new();
    let mut in_code = false;
    for (ix, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code || line.is_empty() {
            continue;
        }
        if let Some(h) = md_heading(line) {
            if title.is_empty() && line.starts_with("# ") {
                title = md_clean(&h);
            } else {
                sections.push(PlanSection { heading: md_clean(&h), items: Vec::new() });
            }
            continue;
        }
        let item = if line.starts_with('|') {
            // 머리 행(다음 줄이 구분선)과 구분선은 항목이 아니다
            if md_table_rule(line) || lines.get(ix + 1).is_some_and(|next| md_table_rule(next)) {
                None
            } else {
                let mut cells: Vec<String> = md_table_cells(line).into_iter().filter(|c| !c.is_empty()).collect();
                let mut marker = "·".to_string();
                if let Some(pos) = cells.iter().position(|c| md_checkbox(c).is_some_and(|(_, rest)| rest.is_empty())) {
                    marker = md_checkbox(&cells[pos]).map(|(m, _)| m.to_string()).unwrap_or(marker);
                    cells.remove(pos);
                }
                (!cells.is_empty()).then(|| PlanItem { marker, text: cells.join(" · ") })
            }
        } else {
            md_list_item(line)
        };
        if let Some(item) = item.filter(|i| !i.text.is_empty()) {
            if sections.is_empty() {
                sections.push(PlanSection::default());
            }
            if let Some(last) = sections.last_mut() {
                last.items.push(item);
            }
        }
    }
    sections.retain(|s| !s.items.is_empty());
    (title, sections)
}

/// 인프라 묶음(운영 IaC · 로컬 AWS)에 `infra/migration/` 파일이 있으면 이관 계획을 만든다. 설명 문서는 README(없으면 첫 .md)다
pub fn migration_plan(bundle: &InfraBundle) -> Option<MigrationPlan> {
    let files: Vec<&SpecFile> = bundle.files.iter().chain(&bundle.local_aws.files).filter(|f| f.path.starts_with("infra/migration/")).collect();
    if files.is_empty() {
        return None;
    }
    // 아래 폴더(도구별 설명 등)의 README보다 infra/migration/ 바로 아래의 것을 먼저 쓴다
    let depth = |f: &&&SpecFile| f.path.matches('/').count();
    let readme = files.iter().filter(|f| file_name(&f.path).eq_ignore_ascii_case("readme.md")).min_by_key(depth).or_else(|| files.iter().filter(|f| f.path.to_ascii_lowercase().ends_with(".md")).min_by_key(depth));
    let (title, sections) = readme.map(|f| parse_plan(&f.content)).unwrap_or_default();
    let mut paths: Vec<String> = Vec::new();
    for f in &files {
        if !paths.contains(&f.path) {
            paths.push(f.path.clone());
        }
    }
    Some(MigrationPlan { readme: readme.map(|f| f.path.clone()).unwrap_or_default(), title, sections, files: paths })
}

/// 이관 계획 카드가 앞 `shown`묶음만 보일 때, 보이지 않은 묶음의 안내: '외 2묶음(되돌리기, 운영 전환)은 설명 문서(infra/migration/README.md)에 있습니다'
pub fn hidden_sections_note(plan: &MigrationPlan, shown: usize) -> Option<String> {
    let rest = plan.sections.get(shown..).filter(|r| !r.is_empty())?;
    let names: Vec<&str> = rest.iter().map(|s| s.heading.as_str()).filter(|h| !h.is_empty()).collect();
    let names = if names.is_empty() { String::new() } else { format!("({})", names.join(", ")) };
    Some(format!("외 {}묶음{names}은 설명 문서({})에 있습니다", rest.len(), plan.readme))
}

/// PR 확인 창에 보일 것: 기준 · 내용 해시 · 새 가지 · 올릴 파일 · 먼저 알릴 것
#[derive(Clone, Debug, PartialEq)]
pub struct PrConfirm {
    pub version: String,
    pub tree_hash: String,
    pub branch: String,
    pub files: Vec<String>,
    pub warnings: Vec<String>,
}

/// 확인 창에 보인 묶음이 올릴 파일의 내용 해시(F-1). 배포 준비 요약이 같은 기준이고 같은 설계(설계 해시)로 센 것일 때만 쓴다. 모르면 빈 글
pub fn confirm_content_hash<'a>(readiness: Option<&'a InfraReadiness>, confirm: &PrConfirm) -> &'a str {
    readiness
        .filter(|r| basis_key(&r.version) == basis_key(&confirm.version) && !r.tree_hash.trim().is_empty() && r.tree_hash.trim() == confirm.tree_hash.trim())
        .map(|r| r.content_hash.trim())
        .unwrap_or("")
}

/// 확인 창의 내용을 만든다. 보안 차단(P0)과 빠진 운영 의존성은 막지 않고 먼저 알린다
pub fn pr_confirm_of(bundle: &InfraBundle, version: &str, devenv: Option<&DevEnvBundle>) -> PrConfirm {
    let mut warnings = Vec::new();
    let p0 = bundle.audit.findings.iter().filter(|f| f.severity == "P0").count();
    if p0 > 0 {
        warnings.push(format!("보안 차단(P0) {p0}건이 그대로 들어갑니다. 병합하기 전에 고쳐야 합니다."));
    }
    let [missing, _, _] = coverage_counts(&bundle.ops_coverage);
    if missing > 0 {
        warnings.push(format!("옮길 운영 의존성 가운데 새 인프라에 없는 것이 {missing}건 있습니다(위 '빠짐')."));
    }
    if basis_key(version) == "work" {
        warnings.push("기준이 작업본(버전으로 남기지 않은 설계)입니다. 배포 준비라면 위 '설계 기준'에서 버전을 고른 뒤 올리기를 권합니다.".into());
    }
    if devenv.is_none() {
        warnings.push("개발환경 묶음을 받지 못해 이 목록에서 개발환경 compose 파일을 확인하지 못했습니다.".into());
    }
    PrConfirm { version: version.to_string(), tree_hash: bundle.tree_hash.clone(), branch: pr_branch(version), files: pr_files(bundle, devenv), warnings }
}

/// [전체 내보내기] 단추의 이름(안내 글이 같은 이름을 쓴다)
const EXPORT_ALL_LABEL: &str = "전체 내보내기 (IaC + 로컬 AWS)";

/// 올리지 못한 요청을 그대로 다시 보내는 단추의 이름
const RESEND_LABEL: &str = "다시 보내기";

/// 확인 창을 준비하는 사이 파일이 다시 만들어졌을 때의 안내
const CHANGED_WHILE_ASKING: &str = "확인 창을 준비하는 사이 인프라 파일이 바뀌었습니다. [개발 코드 저장소에 PR로 올리기]를 다시 누르십시오";

/// 인프라 PR을 올리지 못한 까닭의 갈래. 갈래마다 다음 할 일과 함께 둘 단추가 다르다
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PrRefusal {
    /// 이 화면이 먼저 막았다(까닭 글에 할 일이 있다. 단추 없음)
    Blocked,
    /// 개발 코드 저장소가 없다: [저장소]에서 연결한다
    NoCodeRepo,
    /// 화면의 파일이 그 사이 바뀌었다: [IaC 다시 만들기] 뒤 다시 올린다
    Changed,
    /// 권한이 없다: 담당자에게 요청한다
    NoPermission,
    /// 서버가 인프라 PR을 모른다(예전 서버의 404·405)
    OldServer,
    /// 올릴 변경이 없다(예전 서버의 409 '…이미 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다'): 실패가 아니라 '이미 반영됨'이다. [다시 보내기]·토큰 안내를 하지 않는다
    AlreadyReflected,
    /// 그 밖(서버에 붙지 못함·응답을 기다리다 끊김·Git 호스트 오류 등): 올린 기록을 보고 같은 요청을 다시 보낸다
    Other,
}

/// 서버가 그 경로를 모를 때(예전 서버) 데스크톱 클라이언트가 내는 글: '요청을 처리하지 못했습니다(404)'
fn unknown_route(err: &str) -> bool {
    let e = err.trim_end();
    e.starts_with("요청을 처리하지 못했습니다") && (e.ends_with("(404)") || e.ends_with("(405)"))
}

/// 서버가 돌려준 까닭으로 갈래를 정한다. 서버의 409 문구는 공유 약속(K-1)의 글이다(메뉴 이름이 바뀌어도 앞마디로 알아본다)
pub fn pr_refusal(err: &str) -> PrRefusal {
    let e = err.trim();
    if e.starts_with("인프라를 올릴 개발 코드 저장소가 없습니다") {
        PrRefusal::NoCodeRepo
    } else if already_there(e) {
        PrRefusal::AlreadyReflected
    } else if e.contains("그 사이 바뀌었습니다") {
        PrRefusal::Changed
    } else if e.contains("권한이 없습니다") {
        PrRefusal::NoPermission
    } else if unknown_route(e) {
        PrRefusal::OldServer
    } else {
        PrRefusal::Other
    }
}

/// 올리지 못했을 때 오류 글 아래에 보일 다음 할 일(오류 글에 이미 할 일이 있으면 `None`). 단추 이름은 이 화면의 것이다.
/// `can_manage_repos`: 저장소를 연결할 수 있다(저장소 관리 권한). 없으면 서버 문구의 '[저장소]에서 연결하십시오'를 할 수 없으므로 요청하라고 덧붙인다
pub fn pr_refusal_next(kind: PrRefusal, can_manage_repos: bool) -> Option<String> {
    match kind {
        PrRefusal::Blocked | PrRefusal::Changed => None,
        PrRefusal::AlreadyReflected => Some(REFLECTED_NEXT.into()),
        PrRefusal::NoCodeRepo => (!can_manage_repos).then(|| format!("다음: {REPO_MANAGER_NOTE} 그 사람에게 연결을 요청하십시오.")),
        PrRefusal::NoPermission => Some("다음: 인프라 PR은 설계 작업 권한이 있는 사람이 올립니다. 프로젝트 관리자에게 권한을 요청하거나, 권한이 있는 사람에게 올려 달라고 하십시오.".into()),
        PrRefusal::OldServer => Some(format!("다음: 이 서버는 인프라 PR을 아직 모릅니다(예전 서버). 서버를 새 버전으로 올린 뒤 다시 하십시오. 그때까지는 [{EXPORT_ALL_LABEL}]로 파일을 받아 저장소에 직접 올리십시오.")),
        PrRefusal::Other => Some(format!(
            "다음: 아래 올린 기록에서 이미 올라갔는지 확인한 뒤 [{RESEND_LABEL}]를 누르십시오(같은 내용이면 서버가 앞 결과를 돌려줍니다). 계속 실패하면 [{}]에서 연결 토큰에 쓰기 권한이 있는지 확인하십시오.",
            menu_label("repos")
        )),
    }
}

/// 시작할 때 '하는 중' 알림을 세운 일(로컬 AWS 적용 · Docker LocalStack 시작·중지)이 실패했을 때 남길 알림.
/// '하는 중' 알림은 지우고(오류 띠와 함께 남으면 아직 도는 것처럼 보인다), 실패해도 알릴 것(`kept`: 먼저 쓴 파일 안내)만 남긴다
pub fn notice_after_failure(kept: Option<String>) -> Option<String> {
    kept.map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

/// 배포 준비 요약·올린 기록을 받지 못했을 때 덧붙일 안내. 예전 서버(그 경로를 모름)만 따로 알린다
pub fn deploy_load_hint(err: &str) -> Option<&'static str> {
    unknown_route(err).then_some("이 서버는 배포 준비 요약과 인프라 PR을 아직 모릅니다(예전 서버). 서버를 새 버전으로 올리면 보입니다.")
}

/// 인프라 PR 올리기의 진행: 확인 창 준비 → 확인 창 → 올리는 중 → 결과(또는 올리지 못한 까닭)
#[derive(Debug, Default)]
pub struct PrFlow {
    /// 확인 창을 준비하거나 올리는 중이면 그 일(단추에 보인다)
    pub busy: Option<&'static str>,
    pub confirm: Option<PrConfirm>,
    /// 고른 대상 저장소(비우면 서버가 프로젝트의 첫 개발 코드 저장소를 쓴다)
    pub repo: Option<String>,
    /// 마지막으로 보낸 요청. 가지만 올라갔을 때 [PR만 다시 만들기]가 같은 요청을 다시 보낸다
    pub request: Option<SubmitInfraPr>,
    /// 이 화면에서 마지막으로 올린 결과
    pub result: Option<InfraSubmission>,
    /// 올리지 못한 까닭과 그 갈래(갈래에 따라 [IaC 다시 만들기]·[저장소로]·[다시 보내기]를 함께 둔다)
    pub error: Option<(String, PrRefusal)>,
}

impl PrFlow {
    /// [개발 코드 저장소에 PR로 올리기]: 막는 까닭이 있으면 그것만 알리고 `false`. 없으면 확인 창을 준비하기 시작한다
    pub fn begin_ask(&mut self, blocked: Option<String>) -> bool {
        if let Some(reason) = blocked {
            self.error = Some((reason, PrRefusal::Blocked));
            return false;
        }
        self.busy = Some("확인 창을 준비하는 중…");
        self.error = None;
        self.confirm = None;
        true
    }

    /// 확인 창을 준비한 결과. 개발 코드 저장소가 없거나(`no_repo`) 기다리는 사이 묶음이 바뀌었으면(`same`이 거짓) 창을 띄우지 않는다
    pub fn asked(&mut self, confirm: PrConfirm, no_repo: bool, same: bool) {
        self.busy = None;
        if no_repo {
            self.error = Some((no_code_repo_message(), PrRefusal::NoCodeRepo));
        } else if !same {
            // 이미 다시 만든 파일이 보이므로 [IaC 다시 만들기]는 두지 않는다. 단추를 다시 누르면 된다
            self.error = Some((CHANGED_WHILE_ASKING.into(), PrRefusal::Blocked));
        } else {
            self.confirm = Some(confirm);
        }
    }

    /// 확인 창의 [올리고 PR 만들기]: 창을 닫고 보낼 요청(확인 창에 보인 기준·내용 해시와 고른 저장소)
    pub fn confirm_request(&mut self) -> Option<SubmitInfraPr> {
        let c = self.confirm.take()?;
        Some(SubmitInfraPr { version: c.version, repo_id: self.repo.clone().unwrap_or_default(), tree_hash: c.tree_hash })
    }

    /// 보내기 시작한다(같은 요청을 다시 보낼 수 있게 붙들어 둔다)
    pub fn begin_send(&mut self, body: &SubmitInfraPr) {
        self.busy = Some("올리는 중…");
        self.error = None;
        self.request = Some(body.clone());
    }

    /// 올린 결과를 받는다. 받았으면 가지만 올라갔는지(`Some(true)`), 올리지 못했으면 `None`.
    /// 까닭의 갈래(`pr_refusal`)를 함께 둔다: 파일이 그 사이 바뀌었을 때만 [IaC 다시 만들기]가 소용 있다.
    /// 예전 서버가 같은 내용을 '올릴 변경이 없습니다'(409)로 막으면 실패가 아니라 '이미 반영됨' 결과로 받는다(그 기준·해시로)
    pub fn sent(&mut self, res: Result<InfraSubmission, String>) -> Option<bool> {
        self.busy = None;
        match res {
            Ok(sub) => {
                let partial = pr_outcome(&sub) == PrOutcome::BranchOnly;
                self.result = Some(sub);
                Some(partial)
            }
            Err(err) if pr_refusal(&err) == PrRefusal::AlreadyReflected => {
                let asked = self.request.clone().unwrap_or_default();
                self.result = Some(InfraSubmission { version: asked.version, tree_hash: asked.tree_hash, error: err, ..Default::default() });
                Some(false)
            }
            Err(err) => {
                let kind = pr_refusal(&err);
                self.error = Some((err, kind));
                None
            }
        }
    }

    /// 파일을 다시 만들었거나 설계 기준을 바꿨다: 앞 묶음의 확인 창과 까닭은 버린다(올린 결과는 남긴다)
    pub fn bundle_changed(&mut self) {
        self.confirm = None;
        self.error = None;
    }
}

fn make_scripts_runnable(folder: &Path, files: &[SpecFile]) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in files {
            if f.path.ends_with(".sh") {
                // 옆에 .new 로 쓴 사본도 바로 돌릴 수 있게 한다
                for path in [folder.join(&f.path), folder.join(format!("{}.new", f.path))] {
                    if path.is_file() {
                        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
                    }
                }
            }
        }
    }
    let _ = (folder, files);
}

/// 같은 이름 파일이 있어 쓰기 전에 묻는 중인 내보내기
struct PendingExport {
    folder: PathBuf,
    files: Vec<SpecFile>,
    plan: SpecWritePlan,
    what: &'static str,
}

fn export_question(p: &PendingExport, cx: &App) -> Div {
    let mut b = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(cx.theme().warning).child(div().text_sm().child(write_question(&p.folder, &p.plan)));
    if p.folder.join("design").is_dir() {
        b = b.child(note("이 폴더는 설계 작업 공간(design/이 있음)입니다. 덮어쓰면 덮일 파일의 지금 내용을 .feedev/checkpoint/에 먼저 남깁니다.", cx));
    }
    b
}

/// 쓰기 전에 같은 이름 파일을 센다. 없으면 바로 쓰고(`Ok(Ok(알림))`), 있으면 물을 거리를 돌려준다(`Ok(Err(묻기))`)
fn plan_export(folder: PathBuf, files: Vec<SpecFile>, what: &'static str) -> Result<Result<String, PendingExport>, String> {
    let plan = code_runner::spec_write_plan(&folder, &files)?;
    if plan.existing.is_empty() { write_export(&folder, &files, WriteMode::Overwrite, what).map(Ok) } else { Ok(Err(PendingExport { folder, files, plan, what })) }
}

fn write_export(folder: &Path, files: &[SpecFile], mode: WriteMode, what: &str) -> Result<String, String> {
    let msg = write_files(folder, files, mode, false, what)?;
    make_scripts_runnable(folder, files);
    Ok(msg)
}

/// [Docker LocalStack 시작·중지]의 뒤쪽 일. 시작은 `folder`(Docker 폴더)에 고른 방식으로 파일을 먼저 쓰고 띄운다(쓴 결과 알림도 돌려준다).
/// 중지는 묻지 않고 파일을 쓰지 않는다: 구성 파일이 있으면 그것으로, 없으면 compose 프로젝트 이름으로 끈다. `run` 은 (돌릴 폴더, 명령)을 받아 돌린다
fn docker_localstack_job(folder: &Path, files: &[SpecFile], up: bool, mode: WriteMode, run: impl Fn(&Path, &str) -> code_runner::VerifyOutcome) -> Result<(Option<String>, code_runner::VerifyOutcome), String> {
    if up {
        let wrote = write_export(folder, files, mode, "로컬 AWS 파일")?;
        return Ok((Some(wrote), run(folder, &docker_command(true, true))));
    }
    let has_compose = folder.join(DOCKER_COMPOSE_FILE).is_file();
    // 구성 파일이 없으면 폴더도 없을 수 있다. 폴더를 만들지 않고 앱 데이터 폴더(없으면 임시 폴더)에서 돌린다
    let at = if folder.is_dir() { folder.to_path_buf() } else { Some(crate::local_server::app_dir()).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir) };
    Ok((None, run(&at, &docker_command(false, has_compose))))
}

// ---- 인프라(IaC · 로컬 AWS 에뮬레이터) 화면 ------------------------------------

pub struct InfraView {
    api: Api,
    slug: String,
    can_work: bool,
    /// 이 컴퓨터 서버의 시스템 관리자(설계 작업 폴더를 정할 수 있다)
    can_set_folder: bool,
    /// 처음 현황을 받았다(그 전에는 '확인하는 중'을 보인다)
    loaded: bool,
    status: Option<DesignStatus>,
    version: String,
    bundle: Option<InfraBundle>,
    /// 지금 보이는 묶음을 만든 설계 기준. 고른 기준과 다르면 다시 만들어야 한다
    bundle_version: Option<String>,
    /// 가장 최근 분석(기존 시스템의 스택과 운영 의존성)
    latest_analysis: Option<AnalysisReportRecord>,
    tab: usize,
    // 로컬 AWS 에뮬레이터(LocalStack · 내장 에뮬레이터)
    aws_tools: Vec<RuntimeTool>,
    endpoint: Entity<InputState>,
    use_builtin: bool,
    local_aws_status: Option<LocalAwsStatus>,
    inspector: Option<LocalAwsInspectorSnapshot>,
    local_tab: usize,
    docker_log: String,
    /// [리소스 정리·중지]를 한 번 눌렀다(한 번 더 눌러야 실행한다)
    confirm_destroy: bool,
    /// [Docker LocalStack 시작] 전에 쓸 파일을 알리고 확인을 받는 중(폴더, 새로 생길 파일과 같은 이름 파일)
    confirm_docker: Option<(PathBuf, SpecWritePlan)>,
    pending_export: Option<PendingExport>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    tone: Tone,
    // 배포 준비(요약 · 인프라 PR)
    /// [저장소] 메뉴를 열 수 있다(저장소 보기 권한)
    can_open_repos: bool,
    /// 저장소를 연결할 수 있다(저장소 관리 권한). 없으면 개발 코드 저장소 연결을 요청하라고 안내한다
    can_manage_repos: bool,
    /// 서버의 배포 준비 요약. `None`: 받는 중, `Some(Err)`: 받지 못함
    readiness: Option<Result<InfraReadiness, String>>,
    /// 인프라 PR을 올린 기록(최근 먼저). `None`: 받는 중
    submissions: Option<Result<Vec<InfraSubmission>, String>>,
    /// 이 프로젝트의 개발 코드 저장소(쓰임 '개발 코드'). `None`: 아직 모름(받는 중이거나 저장소를 볼 권한이 없음)
    code_repos: Option<Vec<ProjectRepo>>,
    /// 인프라 PR 올리기의 진행(확인 창 · 올리는 중 · 결과)
    pr: PrFlow,
    /// 배포 준비 요약을 받은 차례. 늦게 온 앞 응답이 새 응답을 덮지 않게 한다
    deploy_seq: u64,
    /// 화면에 들인 마지막 차례. `deploy_seq`와 다르면 새로 받는 중이다([새로고침]에 보인다)
    deploy_applied: u64,
    /// 이관 계획 카드에서 펼쳐 보는 파일
    plan_file: Option<String>,
}

impl EventEmitter<OpenMenu> for InfraView {}

impl InfraView {
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let can_work = feedev_core::has(&project.permissions, perm::DESIGN_WORK);
        let can_open_repos = project.menu.iter().any(|m| m.id == "repos");
        let can_manage_repos = feedev_core::has(&project.permissions, perm::REPO_MANAGE);
        let can_set_folder = api.is_local() && system_admin;
        #[cfg(debug_assertions)]
        let default_ep = std::env::var("FEEDEV_DEV_AWS_ENDPOINT").unwrap_or_else(|_| DEFAULT_LOCAL_AWS_ENDPOINT.into());
        #[cfg(not(debug_assertions))]
        let default_ep = DEFAULT_LOCAL_AWS_ENDPOINT.to_string();
        let endpoint = cx.new(|cx| InputState::new(window, cx).placeholder("http://127.0.0.1:4566").default_value(default_ep));
        let mut this = Self {
            api,
            slug: project.summary.slug,
            can_work,
            can_set_folder,
            loaded: false,
            status: None,
            version: "work".into(),
            bundle: None,
            bundle_version: None,
            latest_analysis: None,
            tab: 0,
            aws_tools: Vec::new(),
            endpoint,
            use_builtin: true,
            local_aws_status: None,
            inspector: None,
            local_tab: 0,
            docker_log: String::new(),
            confirm_destroy: false,
            confirm_docker: None,
            pending_export: None,
            busy: false,
            error: None,
            notice: None,
            tone: Tone::Info,
            can_open_repos,
            can_manage_repos,
            readiness: None,
            submissions: None,
            code_repos: None,
            pr: PrFlow::default(),
            deploy_seq: 0,
            deploy_applied: 0,
            plan_file: None,
        };
        // 배포 준비 요약과 올린 기록은 도구 점검(느림)을 기다리지 않고 따로 받는다
        this.load_deploy(true, cx);
        let (api2, slug2) = (this.api.clone(), this.slug.clone());
        let ep2 = this.endpoint.read(cx).value().trim().to_string();
        ui::run(
            cx,
            move || {
                let st = api2.design_status(&slug2).ok();
                let ver = default_basis(st.as_ref());
                let bundle = api2.version_infra(&slug2, &ver).ok();
                let aws_status = api2.local_aws_status(&slug2, &ver, &ep2).ok();
                let insp = aws_status.as_ref().filter(|s| s.running).and_then(|_| api2.local_aws_inspect(&slug2, &ver, &ep2).ok());
                let tools = infra::detect_local_aws_tools();
                let latest = api2.list_analysis(&slug2).ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) });
                Ok((st, ver, bundle, aws_status, insp, tools, latest))
            },
            |this, res, cx| {
                this.loaded = true;
                if let Ok((st, ver, bundle, aws_status, insp, tools, latest)) = res {
                    this.status = st;
                    // 기다리는 사이 [IaC 생성 및 보안 감사]나 로컬 AWS 적용을 했으면 그 결과를 처음 받은 값으로 덮지 않는다
                    if this.bundle.is_none() {
                        this.bundle_version = bundle.as_ref().map(|_| ver.clone());
                        this.version = ver;
                        this.bundle = bundle;
                    }
                    if this.local_aws_status.is_none() {
                        this.local_aws_status = aws_status;
                        this.inspector = insp;
                    }
                    this.aws_tools = tools;
                    this.latest_analysis = latest;
                    #[cfg(debug_assertions)]
                    if std::env::var("FEEDEV_DEV_INFRA").as_deref() == Ok("apply") && this.can_work {
                        eprintln!("[dev] 로컬 AWS 자동 프로비저닝 시작: {}", this.endpoint.read(cx).value());
                        this.apply_local_aws(cx);
                    }
                    // 디버그 빌드 전용: 열자마자 인프라 PR 확인 창을 띄운다(pr), 확인 창이 뜨면 올리기까지 한다(pr-submit: 이 컴퓨터 서버일 때만)
                    #[cfg(debug_assertions)]
                    if matches!(std::env::var("FEEDEV_DEV_INFRA").as_deref(), Ok("pr") | Ok("pr-submit")) {
                        eprintln!("[dev] 인프라 PR 확인 창 열기: 기준 {} · 묶음 {}", this.version, if this.bundle.is_some() { "있음" } else { "없음" });
                        this.ask_infra_pr(cx);
                    }
                    let _ = cx;
                }
            },
        );
        this
    }

    fn tell(&mut self, tone: Tone, msg: impl Into<String>) {
        self.tone = tone;
        self.notice = Some(msg.into());
    }

    fn current_endpoint(&self, cx: &App) -> String {
        let ep = self.endpoint.read(cx).value().trim().to_string();
        if ep.is_empty() { DEFAULT_LOCAL_AWS_ENDPOINT.into() } else { ep }
    }

    /// 보이는 묶음을 만든 설계 기준. 서버가 묶음에 적어 준 값을 먼저 쓴다(예전 서버면 고른 기준)
    fn made_from(&self) -> Option<String> {
        self.bundle.as_ref().map(|b| if b.version.is_empty() { self.bundle_version.clone().unwrap_or_default() } else { b.version.clone() })
    }

    /// 지금 보이는 파일이 고른 설계 기준과 다르다
    fn stale(&self) -> bool {
        self.made_from().is_some_and(|v| v != self.version)
    }

    fn basis_of(&self, b: &InfraBundle) -> String {
        bundle_basis(&b.version, &b.tree_hash, self.bundle_version.as_deref(), self.status.as_ref())
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver, ep) = (self.api.clone(), self.slug.clone(), self.version.clone(), self.current_endpoint(cx));
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let b = api.version_infra(&slug, &ver)?;
                let st = api.local_aws_status(&slug, &ver, &ep).ok();
                Ok((b, st, ver))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((b, st, ver)) => {
                        let [missing, _, _] = coverage_counts(&b.ops_coverage);
                        let tone = if b.audit.passed && missing == 0 { Tone::Ok } else { Tone::Warn };
                        this.tell(tone, format!("만들었습니다({}): {} · {}", bundle_basis(&b.version, &b.tree_hash, Some(&ver), this.status.as_ref()), b.audit.summary, b.local_aws.summary));
                        this.tab = 0;
                        this.local_tab = 0;
                        this.bundle = Some(b);
                        this.bundle_version = Some(ver);
                        if st.is_some() {
                            this.local_aws_status = st;
                        }
                        // 확인 창은 앞 묶음의 것이라 닫고, 배포 준비 요약을 새 파일 기준으로 다시 받는다
                        this.pr.bundle_changed();
                        this.plan_file = None;
                        this.load_deploy(false, cx);
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn readiness_ok(&self) -> Option<&InfraReadiness> {
        self.readiness.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// 설계 기준을 바꾼다(위 '설계 기준' 단추 · [요약 기준(vX)으로 바꾸기]). 보이는 파일·내보내는 파일·로컬 AWS 적용·배포 준비 요약이 같은 기준을 쓰게 한다
    fn switch_basis(&mut self, version: String, cx: &mut Context<Self>) {
        if self.version != version {
            self.pr.bundle_changed();
            self.version = version;
            // 파일을 이미 만들었으면 곧바로 그 기준으로 다시 만든다(끝나면 요약도 다시 받는다)
            if self.bundle.is_some() && !self.busy {
                self.generate(cx);
            }
            // 요약은 파일을 다시 만들지 않아도 그 기준으로 다시 받는다
            self.load_deploy(false, cx);
        }
        cx.notify();
    }

    fn set_code_repos(&mut self, repos: Vec<ProjectRepo>) {
        self.pr.repo = pick_repo(&repos, self.pr.repo.as_deref());
        self.code_repos = Some(repos);
    }

    /// 배포 준비 요약과 인프라 PR 기록을 다시 받는다. `with_repos`이면 개발 코드 저장소 목록도 받는다(저장소 보기 권한이 있을 때).
    /// 요약은 이 화면의 설계 기준으로 받는다(`?version=`). 처음 열 때(기준을 아직 모름)는 화면과 같은 규칙(`default_basis`)으로 정한다
    fn load_deploy(&mut self, with_repos: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let repos_too = with_repos && self.can_open_repos;
        // 화면 기준이 작업본인데 작업본이 없으면(버전만 있는 프로젝트) 같은 규칙의 기본 기준으로 받는다. 받은 기준이 화면과 다르면 요약 상자가 맞추는 단추를 보인다
        let basis = Some(self.version.clone()).filter(|v| self.loaded && (v != "work" || self.status.as_ref().is_none_or(|s| s.has_design)));
        self.deploy_seq += 1;
        let seq = self.deploy_seq;
        ui::run(
            cx,
            move || {
                let basis = basis.unwrap_or_else(|| default_basis(api.design_status(&slug).ok().as_ref()));
                let readiness = api.infra_readiness_at(&slug, &basis);
                let subs = api.infra_submissions(&slug);
                let repos = if repos_too { api.project_git(&slug).ok().map(|g| code_repos_of(g.repos)) } else { None };
                Ok((readiness, subs, repos))
            },
            move |this, res, _| {
                let Ok((readiness, subs, repos)) = res else { return };
                // 저장소 목록은 따로 받은 것이라 차례와 상관없이 쓴다
                if let Some(repos) = repos {
                    this.set_code_repos(repos);
                }
                if seq == this.deploy_seq {
                    this.readiness = Some(readiness);
                    this.submissions = Some(subs);
                    this.deploy_applied = seq;
                }
            },
        );
    }

    /// [개발 코드 저장소에 PR로 올리기]: 올릴 파일 · 기준 · 대상 저장소 · 가지를 모아 확인 창을 띄운다
    fn ask_infra_pr(&mut self, cx: &mut Context<Self>) {
        let code_repo = code_repo_known(self.code_repos.as_deref(), self.readiness_ok());
        if !self.pr.begin_ask(pr_block_reason(self.can_work, code_repo, self.bundle.is_some(), self.stale())) {
            return cx.notify();
        }
        let Some(bundle) = self.bundle.clone() else {
            // 위 검사가 묶음 없음을 막지만, 단추가 '준비하는 중'에 멈추지 않게 한다
            self.pr.busy = None;
            return cx.notify();
        };
        let version = self.made_from().unwrap_or_else(|| self.version.clone());
        let (api, slug, repos_too, ver) = (self.api.clone(), self.slug.clone(), self.can_open_repos, version.clone());
        ui::run(
            cx,
            move || {
                // 개발환경 compose 파일도 함께 올라가므로 그 묶음을 받아 목록에 넣는다. 저장소 목록은 새로 받는다
                let devenv = api.version_devenv(&slug, &ver).ok();
                let repos = if repos_too { api.project_git(&slug).ok().map(|g| code_repos_of(g.repos)) } else { None };
                Ok((devenv, repos))
            },
            move |this, res, cx| {
                let (devenv, repos) = res.unwrap_or_default();
                if let Some(repos) = repos {
                    this.set_code_repos(repos);
                }
                let no_repo = this.code_repos.as_ref().is_some_and(|r| r.is_empty());
                // 기다리는 사이 파일을 다시 만들었거나 기준을 바꿨으면 띄우지 않는다(확인한 묶음과 올릴 묶음이 같게)
                let same = !this.stale() && this.made_from().as_deref() == Some(version.as_str()) && this.bundle.as_ref().is_some_and(|b| b.tree_hash == bundle.tree_hash);
                let confirm = pr_confirm_of(&bundle, &version, devenv.as_ref());
                #[cfg(debug_assertions)]
                eprintln!("[dev] 인프라 PR 확인 창: 기준 {} · 해시 {} · 가지 {} · 파일 {}개 · 저장소 {:?} · 알릴 것 {:?} · 저장소 없음 {no_repo} · 같은 묶음 {same}", confirm.version, confirm.tree_hash, confirm.branch, confirm.files.len(), this.pr.repo, confirm.warnings);
                this.pr.asked(confirm, no_repo, same);
                // 실제로 가지를 올리므로 팀 서버에서는 하지 않는다(시험용 Git 호스트를 붙인 이 컴퓨터 서버에서만)
                #[cfg(debug_assertions)]
                if std::env::var("FEEDEV_DEV_INFRA").as_deref() == Ok("pr-submit") && this.pr.confirm.is_some() && this.api.is_local() {
                    this.submit_infra_pr(cx);
                }
                let _ = cx;
            },
        );
    }

    /// 확인 창의 [올리고 PR 만들기]
    fn submit_infra_pr(&mut self, cx: &mut Context<Self>) {
        if let Some(body) = self.pr.confirm_request() {
            self.send_infra_pr(body, cx);
        }
    }

    /// 가지만 올라갔을 때: 같은 요청을 다시 보낸다(서버는 같은 내용이면 가지는 그대로 두고 PR만 다시 만든다)
    fn retry_infra_pr(&mut self, cx: &mut Context<Self>) {
        if let Some(body) = self.pr.request.clone() {
            self.send_infra_pr(body, cx);
        }
    }

    fn send_infra_pr(&mut self, body: SubmitInfraPr, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.pr.begin_send(&body);
        self.tell(Tone::Info, format!("인프라 파일을 {} 가지에 올리고 PR을 만드는 중…", pr_branch(&body.version)));
        ui::run(cx, move || api.submit_infra_pr(&slug, &body), |this, res, cx| {
            #[cfg(debug_assertions)]
            match &res {
                Ok(sub) => eprintln!("[dev] 인프라 PR 결과: {}", pr_result_text(sub).0),
                Err(err) => eprintln!("[dev] 인프라 PR 실패: {err}"),
            }
            match this.pr.sent(res) {
                Some(false) => {
                    let line = this.pr.result.as_ref().map(|s| pr_result_text(s).0).unwrap_or_default();
                    this.tell(Tone::Ok, line);
                    this.load_deploy(false, cx);
                }
                // 가지만 올라갔으면 위쪽 알림 대신 PR 카드에 오류 색으로 보인다
                Some(true) => {
                    this.notice = None;
                    this.load_deploy(false, cx);
                }
                // 올리지 못했으면 그 까닭을 PR 카드에 보인다. 응답을 놓쳤어도 서버가 올렸을 수 있으니
                // 올린 기록과 저장소 목록을 새로 받아 둔다(다시 보내기 전에 기록을 보게)
                None => {
                    this.notice = None;
                    this.load_deploy(true, cx);
                }
            }
        });
    }

    fn refresh_local_aws(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver, ep) = (self.api.clone(), self.slug.clone(), self.version.clone(), self.current_endpoint(cx));
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let st = api.local_aws_status(&slug, &ver, &ep)?;
                let insp = if st.running { api.local_aws_inspect(&slug, &ver, &ep).ok() } else { None };
                let tools = infra::detect_local_aws_tools();
                Ok((st, insp, tools))
            },
            |this, res, _| {
                this.busy = false;
                match res {
                    Ok((st, insp, tools)) => {
                        this.tell(Tone::Info, st.summary.clone());
                        this.local_aws_status = Some(st);
                        this.inspector = insp;
                        this.aws_tools = tools;
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn apply_local_aws(&mut self, cx: &mut Context<Self>) {
        if self.stale() {
            self.error = Some("설계 기준을 바꿨는데 파일은 앞 기준입니다. 먼저 [IaC 생성 및 보안 감사]로 다시 만드십시오.".into());
            return cx.notify();
        }
        let (api, slug, ver, ep) = (self.api.clone(), self.slug.clone(), self.version.clone(), self.current_endpoint(cx));
        let body = LocalAwsActionRequest { version: ver.clone(), endpoint: ep.clone(), use_builtin_emulator: self.use_builtin, stop_emulator: false };
        self.busy = true;
        self.error = None;
        self.tell(Tone::Info, "로컬 AWS 에뮬레이터에 백엔드 인프라를 만들고 왕복 검증하는 중…");
        ui::run(
            cx,
            move || {
                let st = api.local_aws_apply(&slug, &body)?;
                let insp = if st.running { api.local_aws_inspect(&slug, &ver, &ep).ok() } else { None };
                Ok((st, insp))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((st, insp)) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 로컬 AWS 적용 완료: {} · 리소스 {} · 스모크 {}", st.summary, st.provisioned.len(), st.smoke_checks.len());
                        let tone = if st.healthy { Tone::Ok } else { Tone::Warn };
                        this.tell(tone, st.summary.clone());
                        this.local_aws_status = Some(st);
                        this.inspector = insp;
                        // 로컬 AWS 확인 결과가 배포 준비 요약에 들어간다
                        this.load_deploy(false, cx);
                        #[cfg(debug_assertions)]
                        if std::env::var("FEEDEV_DEV_INFRA").as_deref() == Ok("apply") {
                            this.fire_test_event("all", cx);
                        }
                    }
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 로컬 AWS 적용 실패: {err}");
                        // '만들고 왕복 검증하는 중…' 알림은 지운다(오류 띠와 함께 남으면 아직 도는 것처럼 보인다)
                        this.notice = notice_after_failure(None);
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn fire_test_event(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = LocalAwsTestEventRequest { version: self.version.clone(), endpoint: self.current_endpoint(cx), kind: kind.into(), payload: format!("FEEDEV 데스크톱 라이브 테스트 ({kind})") };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.local_aws_test_event(&slug, &body), move |this, res, _| {
            this.busy = false;
            match res {
                Ok(snap) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[dev] 로컬 AWS 테스트 이벤트 완료 ({kind}): {}", snap.summary);
                    this.tell(Tone::Ok, format!("테스트 이벤트를 보냈습니다 — {}", snap.summary));
                    this.inspector = Some(snap);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn destroy_local_aws(&mut self, stop_emulator: bool, cx: &mut Context<Self>) {
        self.confirm_destroy = false;
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = LocalAwsActionRequest { version: self.version.clone(), endpoint: self.current_endpoint(cx), use_builtin_emulator: false, stop_emulator };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.local_aws_destroy(&slug, &body), |this, res, _| {
            this.busy = false;
            match res {
                Ok(st) => {
                    this.tell(Tone::Info, st.summary.clone());
                    this.local_aws_status = Some(st);
                    this.inspector = None;
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_files(&mut self, include_prod: bool, include_local: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else { return };
        if self.stale() {
            self.error = Some("설계 기준을 바꿨는데 파일은 앞 기준입니다. 먼저 [IaC 생성 및 보안 감사]로 다시 만드십시오.".into());
            return cx.notify();
        }
        let (prompt, what) = if include_prod && include_local {
            ("인프라(IaC + 로컬 AWS) 파일을 쓸 폴더", "인프라 파일")
        } else if include_local {
            ("로컬 AWS 에뮬레이터 파일을 쓸 폴더", "로컬 AWS 파일")
        } else {
            ("IaC 파일을 쓸 폴더", "운영 IaC 파일")
        };
        let mut files = Vec::new();
        if include_prod {
            files.extend(bundle.files.clone());
        }
        if include_local {
            files.extend(bundle.local_aws.files.clone());
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.error = None;
                // 같은 이름 파일이 없으면 바로 쓰고, 있으면 쓰기 전에 묻는다
                match plan_export(folder, files, what) {
                    Ok(Ok(msg)) => this.tell(Tone::Ok, msg),
                    Ok(Err(pending)) => this.pending_export = Some(pending),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn resolve_export(&mut self, mode: Option<WriteMode>, cx: &mut Context<Self>) {
        if let Some(p) = self.pending_export.take() {
            match mode {
                Some(mode) => match write_export(&p.folder, &p.files, mode, p.what) {
                    Ok(msg) => self.tell(Tone::Ok, msg),
                    Err(err) => self.error = Some(err),
                },
                None => self.tell(Tone::Info, "내보내기를 그만두었습니다. 아무 파일도 쓰지 않았습니다."),
            }
        }
        cx.notify();
    }

    /// [Docker LocalStack 시작]이 파일을 쓸 폴더(`pick_docker_folder`): 앱 데이터의 Docker 폴더. 구현 코드 폴더·설계 작업 공간이 아니다
    fn docker_target(&self) -> Result<PathBuf, String> {
        pick_docker_folder(&local_settings::load(), &self.api.server, &self.slug, &crate::local_server::app_dir())
    }

    /// [Docker LocalStack 시작]은 폴더에 파일을 먼저 쓴다. 무엇을 어디에 쓰는지 알리고 확인을 받는다
    fn ask_docker_up(&mut self, cx: &mut Context<Self>) {
        if let Some(problem) = docker_up_problem(self.bundle.is_some(), self.stale()) {
            self.error = Some(problem.into());
            return cx.notify();
        }
        let target = match self.docker_target() {
            Ok(target) => target,
            Err(err) => {
                self.error = Some(err);
                return cx.notify();
            }
        };
        let Some(bundle) = &self.bundle else { return };
        // 무엇을 어디에 쓰는지(같은 이름 파일 수까지) 먼저 알리고 고르게 한다
        match code_runner::spec_write_plan(&target, &bundle.local_aws.files) {
            Ok(plan) => self.confirm_docker = Some((target, plan)),
            Err(err) => self.error = Some(err),
        }
        cx.notify();
    }

    /// Docker LocalStack 을 켜거나 끈다. 켤 때는 확인 상자에 보인 폴더(앱 데이터의 Docker 폴더)에, 고른 방식(`mode`)으로 infra/local-aws/ 파일을 먼저 쓴다.
    /// 끌 때는 묻지 않고 파일도 쓰지 않는다(`docker_localstack_job`)
    fn run_docker_localstack(&mut self, up: bool, mode: WriteMode, cx: &mut Context<Self>) {
        let confirmed = self.confirm_docker.take().map(|(dir, _)| dir);
        // 끌 때는 파일이 필요 없다
        let files = match (&self.bundle, up) {
            (Some(bundle), true) => bundle.local_aws.files.clone(),
            (_, false) => Vec::new(),
            (None, true) => {
                self.error = Some("먼저 [IaC 생성 및 보안 감사]를 실행하십시오".into());
                return cx.notify();
            }
        };
        if up && let Some(problem) = docker_up_problem(true, self.stale()) {
            self.error = Some(problem.into());
            return cx.notify();
        }
        let target_dir = match (up, confirmed) {
            // 물어본 폴더와 다른 곳에 쓰지 않는다
            (true, Some(dir)) => dir,
            (true, None) => match self.docker_target() {
                Ok(dir) => dir,
                Err(err) => {
                    self.error = Some(err);
                    return cx.notify();
                }
            },
            // 끌 때는 파일을 쓰지 않는다(있는 구성 파일만 읽는다)
            (false, _) => docker_folder(&self.slug),
        };
        self.busy = true;
        self.error = None;
        self.tell(Tone::Info, if up { "Docker LocalStack 컨테이너를 기동하는 중…" } else { "Docker LocalStack 컨테이너를 중지하는 중…" });
        ui::run(
            cx,
            move || docker_localstack_job(&target_dir, &files, up, mode, |dir, cmd| code_runner::run_verify_command(dir, cmd, Duration::from_secs(180))),
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((wrote, out)) => {
                        this.docker_log = out.output_tail;
                        let wrote = wrote.map(|w| format!("{w} ")).unwrap_or_default();
                        if out.passed {
                            this.tell(Tone::Ok, format!("{wrote}{}", out.summary));
                            this.refresh_local_aws(cx);
                        } else {
                            // '기동하는 중…' 알림 대신 먼저 쓴 파일 안내만 남긴다
                            this.notice = notice_after_failure(Some(wrote));
                            this.tone = Tone::Info;
                            this.error = Some(out.summary);
                        }
                    }
                    Err(err) => {
                        // 파일을 쓰지 못했거나 명령을 띄우지 못했다: '기동하는 중…' 알림을 지운다
                        this.notice = notice_after_failure(None);
                        this.error = Some(err);
                    }
                }
            },
        );
    }
}

impl Render for InfraView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let remote = !self.api.is_local();
        let stale = self.stale();
        // 제목은 왼쪽 메뉴·개요 카드와 같은 이름이다
        let mut page = ui::page("infra", menu_label("infra"), cx).child(note(
            "설계 원본(model.json)에서 운영용 Terraform·Kubernetes·Docker 구성을 만들고 보안을 감사합니다. 로컬 AWS(LocalStack 또는 FEEDEV 내장 에뮬레이터)에 백엔드 인프라(S3·SQS·SNS·Secrets·SSM·KMS·Logs·Events·SES·DynamoDB·ECR)를 만들어 확인한 뒤, 개발 코드 저장소에 PR로 올립니다.",
            cx,
        ));
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(notice_box(msg, self.tone, cx));
        }
        // 설계 원본이 없으면 서버 오류 대신 할 일과 그 메뉴로 가는 단추를 보인다
        let design_hint = design_missing_hint(self.status.as_ref(), self.can_set_folder);
        if let Some(hint) = &design_hint {
            page = page.child(
                ui::row()
                    .flex_wrap()
                    .child(div().text_sm().text_color(danger).child(hint.clone()))
                    .child(Button::new("infra-go-analysis").small().label(format!("{} 열기", menu_label("analysis"))).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("analysis"))))),
            );
        }
        // 배포 준비 요약(감사 · 빠진 운영 의존성 · 로컬 AWS 확인 · 개발 코드 저장소 · 마지막 PR)과 다음 할 일
        if design_hint.is_none() {
            page = page.child(self.readiness_box(cx));
        }

        let mut versions = vec!["work".to_string()];
        if let Some(st) = &self.status {
            for v in st.versions.iter().rev().take(10) {
                versions.push(v.id.clone());
            }
        }
        let ver_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("설계 기준")).children(versions.into_iter().enumerate().map(|(ix, v)| {
            let sel = self.version == v;
            let label = version_label(&v, self.status.as_ref());
            // 인프라 PR을 올리는 동안에는 기준을 바꾸지 않는다(올리는 묶음과 보이는 묶음이 같게)
            Button::new(("infra-ver", ix)).xsmall().label(label).selected(sel).disabled(self.pr.busy.is_some()).on_click(cx.listener(move |this, _, _, cx| this.switch_basis(v.clone(), cx)))
        }));

        // ---- 카드 1: 운영 IaC 생성 · 보안 감사 ------------------------------------
        let gen_button = Button::new("infra-gen").small().label(if self.busy { "생성 중" } else { "IaC 생성 및 보안 감사" }).disabled(self.busy || self.pr.busy.is_some()).on_click(cx.listener(|this, _, _, cx| this.generate(cx)));
        let mut c1 = card("1. 운영 IaC 생성 · 보안 감사 (Terraform · Kubernetes · Docker)", cx).child(ver_row).child(
            ui::row()
                .flex_wrap()
                .child(if self.bundle.is_none() || stale { gen_button.primary() } else { gen_button })
                .children(self.bundle.is_some().then(|| Button::new("infra-export-all").small().label(EXPORT_ALL_LABEL).disabled(self.busy || stale).on_click(cx.listener(|this, _, window, cx| this.export_files(true, true, window, cx)))))
                .children(self.bundle.is_some().then(|| Button::new("infra-export").small().ghost().label("운영 IaC만 내보내기").disabled(self.busy || stale).on_click(cx.listener(|this, _, window, cx| this.export_files(true, false, window, cx))))),
        );
        if let Some(p) = &self.pending_export {
            c1 = c1.child(
                export_question(p, cx).child(
                    ui::row()
                        .flex_wrap()
                        .child(Button::new("infra-export-replace").small().danger().label("덮어쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::Overwrite), cx))))
                        .child(Button::new("infra-export-side").small().label("옆에 .new로 쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::SideBySide), cx))))
                        .child(Button::new("infra-export-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(None, cx)))),
                ),
            );
        }
        if !self.loaded {
            c1 = c1.child(note("설계 기준과 이미 만든 파일을 확인하는 중…", cx));
        }
        if let Some(b) = &self.bundle {
            let basis = self.basis_of(b);
            if stale {
                c1 = c1.child(div().text_sm().text_color(danger).child(format!(
                    "설계 기준을 {}(으)로 바꿨지만 아래 파일은 다른 기준입니다({basis}). {}",
                    version_label(&self.version, self.status.as_ref()),
                    if self.busy { "다시 만드는 중입니다…" } else { "[IaC 생성 및 보안 감사]로 다시 만드십시오. 그때까지 내보내기와 로컬 AWS 적용은 막아 둡니다." }
                )));
            }
            let [missing, to_check, covered] = coverage_counts(&b.ops_coverage);
            // 막지는 않지만 확인할 지적(P1·P2: 빠진 운영 의존성, 제안 단계의 목표 스택 등)
            let to_review = b.audit.findings.iter().filter(|f| f.severity != "P0").count();
            let audit_chip = if !b.audit.passed {
                chip("보안 차단 (P0)", cx).border_color(danger).text_color(danger)
            } else if to_review > 0 {
                chip(format!("감사 통과 · 확인할 것 {to_review}건"), cx).border_color(warning)
            } else {
                chip("감사 통과", cx)
            };
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(basis.clone(), cx))
                    .child(audit_chip)
                    .child(chip(format!("클라우드 {}", b.spec.cloud), cx))
                    .child(chip(format!("리전 {}", b.spec.region), cx))
                    .child(chip(format!("서비스 {}개", b.spec.services.len()), cx))
                    .child(chip(format!("데이터저장소 {}개", b.spec.datastores.len()), cx)),
            );
            // 목표 스택: 분석에서 정하지 않은 제안 값이다. 근거(기존 스택)와 남은 질문을 함께 보인다
            if b.spec.status == "제안" || !b.spec.ask.is_empty() {
                let mut target = h_flex().gap_2().flex_wrap().items_center().child(chip("목표 스택: 제안(확정 전)", cx).border_color(warning));
                if !b.spec.ask.is_empty() {
                    target = target.child(div().text_xs().text_color(warning).child(format!("확인할 것: {}", b.spec.ask)));
                }
                c1 = c1.child(target);
            }
            let mut stack = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("새 시스템"));
            for s in &b.spec.services {
                stack = stack.child(chip(service_label(s), cx));
            }
            for d in &b.spec.datastores {
                stack = stack.child(chip(datastore_chip_label(d), cx));
            }
            c1 = c1.child(stack);
            if has_legacy_values(&b.spec) {
                // 분석이 채운 값(설계 원본의 기존 스택)을 쓴다. 분석의 연계 이름으로 따로 짐작하지 않는다
                if !b.spec.basis.is_empty() {
                    c1 = c1.child(div().text_xs().text_color(muted).child(b.spec.basis.clone()));
                }
                for (legacy, proposed) in engine_changes(&b.spec) {
                    c1 = c1.child(div().text_xs().text_color(danger).child(engine_change_warning(&legacy, &proposed)));
                }
            } else {
                // 예전 설계 원본: 가장 최근 분석의 스택으로 짐작한다
                let proposed_db: Vec<String> = b.spec.datastores.iter().map(engine_of).collect();
                match &self.latest_analysis {
                    Some(rep) => {
                        let legacy = legacy_stack(&rep.as_is);
                        c1 = c1.child(div().text_xs().text_color(muted).child(format!("기존 시스템(분석): {}", if legacy.is_empty() { "스택을 찾지 못함".to_string() } else { legacy.join(" · ") })));
                        let legacy_db = legacy_db_engines(&rep.as_is);
                        let differs = !legacy_db.is_empty() && !legacy_db.iter().any(|l| proposed_db.iter().any(|p| p.to_ascii_lowercase().contains(&l.to_ascii_lowercase())));
                        if differs {
                            c1 = c1.child(div().text_xs().text_color(danger).child(engine_change_warning(&legacy_db.join(", "), &proposed_db.join(", "))));
                        }
                    }
                    None if self.loaded => c1 = c1.child(note(format!("기존 시스템 분석이 없어 견주지 못했습니다. [{}]에서 분석하면 기존 스택을 나란히 보입니다.", menu_label("analysis")), cx)),
                    None => {}
                }
            }
            c1 = c1.child(note("런타임·포트·DB 엔진에 '(제안)'이 붙은 것은 설계에서 아직 정하지 않은 값입니다. 정해지면 설계 원본에 적고 다시 만드십시오.", cx));
            // 감사 통과가 기존 기능을 다 옮겼다는 뜻은 아니다: 옮길 운영 의존성이 새 인프라에 있는지 보인다
            if !b.ops_coverage.is_empty() {
                let mut deps = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(if missing > 0 { danger } else { warning }).child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .items_center()
                        .child(div().text_xs().font_semibold().child("옮길 운영 의존성 — 기존 시스템이 쓰던 것이 새 인프라에 있는지"))
                        .child(if missing > 0 { chip(format!("빠짐 {missing}건"), cx).border_color(danger).text_color(danger) } else { chip("빠짐 0건", cx) })
                        .child(chip(format!("확인 필요 {to_check}건"), cx))
                        .child(chip(format!("대응 {covered}건"), cx)),
                );
                for status in ["빠짐", "확인 필요", "대응"] {
                    for c in b.ops_coverage.iter().filter(|c| c.status == status) {
                        // 대응한 것은 맡은 새 리소스 이름을 '→' 뒤에 굵게 보인다
                        let (head, target, tail) = coverage_parts(c);
                        let mut text = h_flex().flex_1().min_w_0().flex_wrap().gap_1().text_xs().text_color(if status == "빠짐" { danger } else { cx.theme().foreground }).child(div().child(head));
                        if !target.is_empty() {
                            text = text.child(div().child("→")).child(div().font_semibold().child(target));
                        }
                        if !tail.is_empty() {
                            text = text.child(div().text_color(muted).child(tail));
                        }
                        deps = deps.child(h_flex().gap_2().items_start().child(mark_chip(status, coverage_mark(status), cx)).child(text));
                    }
                }
                c1 = c1.child(deps.child(note(coverage_note([missing, to_check, covered]), cx)));
            } else if let Some(rep) = self.latest_analysis.as_ref().filter(|r| !r.as_is.ops_dependencies.is_empty()) {
                // 설계 원본에 옮길 운영 의존성 목록이 없는데(예전 초안), 가장 최근 분석에는 위치가 있는 목록이 있다: 그 목록을 확인할 것으로 보인다
                let deps_all = &rep.as_is.ops_dependencies;
                let mut deps = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(warning).child(div().text_xs().font_semibold().child(format!(
                    "기존 시스템의 운영 의존성 {}건(가장 최근 분석) — 이 설계 원본에는 대응 목록이 없어 새 인프라에 있는지 직접 확인하십시오",
                    deps_all.len()
                )));
                for d in deps_all.iter().take(12) {
                    let at = if d.file.is_empty() { String::new() } else { format!(" ({})", crate::analysis_page::location_label(&d.file, Some(d.line))) };
                    deps = deps.child(div().text_xs().child(format!("· {}{at}", crate::analysis_page::ops_label(d))));
                }
                if deps_all.len() > 12 {
                    deps = deps.child(div().text_xs().text_color(muted).child(format!("외 {}건은 [{}]의 분석 결과에 있습니다", deps_all.len() - 12, menu_label("analysis"))));
                }
                c1 = c1.child(deps.child(note(format!("[{}]에서 초안을 다시 만들면 이 목록이 설계 원본에 들어가고, 새 인프라에 대응하는지 '빠짐·확인 필요·대응'으로 나눠 보입니다.", menu_label("analysis")), cx)));
            } else if let Some(rep) = &self.latest_analysis {
                // 예전 설계 원본과 예전 분석(옮길 운영 의존성 목록이 없음): 가장 최근 분석의 신호로 확인할 목록을 보인다
                let a = &rep.as_is;
                let legacy_db = legacy_db_engines(a);
                let links: Vec<&String> = a.integrations.iter().filter(|i| !legacy_db.contains(i)).collect();
                let count = links.len() + a.background_jobs.len() + usize::from(!a.env_vars.is_empty());
                if count > 0 {
                    let mut deps = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(warning).child(div().text_xs().font_semibold().child(format!(
                        "기존 시스템의 운영 의존성 — 이 설계 원본에는 운영 의존성 목록이 없어 새 인프라에 자동으로 맞추지 못했습니다. 대응 리소스가 있는지 직접 확인하거나, [{}]에서 초안을 다시 만드십시오",
                        menu_label("analysis")
                    )));
                    if !links.is_empty() {
                        deps = deps.child(div().text_xs().child(format!("· 외부 연계: {}", links.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))));
                    }
                    if !a.background_jobs.is_empty() {
                        deps = deps.child(div().text_xs().child(format!("· 주기·비동기 작업: {}", a.background_jobs.join(", "))));
                    }
                    if !a.env_vars.is_empty() {
                        let more = if a.env_vars.len() > 10 { format!(" 외 {}개", a.env_vars.len() - 10) } else { String::new() };
                        deps = deps.child(div().text_xs().child(format!("· 환경 변수 {}개: {}{more}", a.env_vars.len(), a.env_vars.iter().take(10).cloned().collect::<Vec<_>>().join(", "))));
                    }
                    c1 = c1.child(deps);
                }
            }
            c1 = c1.child(note("보안 감사는 새 인프라 파일의 보안 규칙과 목표 스택·옮길 운영 의존성을 봅니다. 기존 시스템의 기능이 다 옮겨졌는지는 보지 않습니다.", cx));
            for f in sorted_findings(&b.audit.findings) {
                let color = match f.severity.as_str() {
                    "P0" => danger,
                    "P1" => warning,
                    _ => muted,
                };
                c1 = c1.child(div().text_xs().text_color(color).child(format!("· [{}] {} ({}) — {}", f.severity, f.rule, f.target, f.message)));
            }
            let tab_row = h_flex().gap_1().flex_wrap().children(b.files.iter().enumerate().map(|(ix, f)| {
                Button::new(("infra-tab", ix)).xsmall().label(f.path.clone()).selected(self.tab == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = ix;
                    cx.notify();
                }))
            }));
            let content = b.files.get(self.tab).map(|f| f.content.as_str()).unwrap_or("");
            let total = content.lines().count();
            let mut preview_lines: Vec<String> = content.lines().take(180).map(|l| if l.is_empty() { " ".into() } else { l.to_string() }).collect();
            if total > 180 {
                preview_lines.push(format!("… (+{}줄 더 있음 · [내보내기]로 전체 확인)", total - 180));
            }
            let copy_content = content.to_string();
            c1 = c1
                .child(h_flex().gap_2().items_center().justify_between().child(tab_row).child(Button::new("infra-copy").xsmall().ghost().label("파일 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_content.clone()));
                    this.tell(Tone::Info, "선택한 인프라 파일을 클립보드에 복사했습니다.");
                    cx.notify();
                }))))
                .child(div().id("infra-preview").max_h(px(300.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(preview_lines.into_iter().map(|l| div().text_xs().child(l))));
        }
        page = page.child(c1);
        // DB 엔진이 바뀌면 생성기가 넣는 이관 계획(infra/migration/…)의 확인 목록
        if let Some(plan_card) = self.migration_card(cx) {
            page = page.child(plan_card);
        }

        // ---- 카드 2: 로컬 AWS 에뮬레이터 (LocalStack · 내장 에뮬레이터) -------------
        let docker_ready = self.aws_tools.iter().any(|t| t.id == "docker" && t.available);
        let mut c2 = card("2. 로컬 AWS 에뮬레이터로 백엔드 인프라 구축 (LocalStack · 내장 에뮬레이터)", cx)
            .child(note("외부 LocalStack(Docker)이 실행 중이면 그대로 연결하고, Docker 나 Terraform 이 없어도 FEEDEV 내장 AWS 에뮬레이터를 바로 띄워 실제 AWS 프로토콜(SigV4)로 리소스를 만들고 왕복 스모크 검증까지 수행합니다.", cx));
        if remote {
            c2 = c2.child(div().px_3().py_2().rounded(px(4.)).border_1().border_color(warning).text_sm().child(format!(
                "지금 붙은 서버({})는 이 컴퓨터가 아닙니다. 로컬 AWS 에뮬레이터는 서버 컴퓨터에서 뜨고, 아래 주소(127.0.0.1…)는 서버 컴퓨터 안의 주소입니다. 이 컴퓨터의 앱이나 코드는 그 주소에 붙을 수 없습니다.",
                self.api.server
            )));
        }

        if !self.loaded {
            c2 = c2.child(note("이 컴퓨터의 도구를 확인하는 중…", cx));
        } else if !self.aws_tools.is_empty() {
            let title = if remote { "이 컴퓨터의 도구(에뮬레이터를 띄우는 서버 컴퓨터와 다를 수 있음)" } else { "이 컴퓨터의 도구" };
            let mut tools_box = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(border).child(div().text_xs().text_color(muted).child(title));
            for t in &self.aws_tools {
                tools_box = tools_box.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(chip(if t.available { "준비됨" } else { "없음" }, cx))
                        .child(div().w(px(210.)).text_xs().font_semibold().child(t.label.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(t.version.clone())),
                );
            }
            c2 = c2.child(tools_box);
        }

        c2 = c2.child(
            h_flex()
                .gap_3()
                .items_end()
                .flex_wrap()
                .child(div().w(px(260.)).child(field(if remote { "에뮬레이터 주소 (서버 컴퓨터 안의 루프백 주소)" } else { "에뮬레이터 주소 (루프백 전용)" }, Input::new(&self.endpoint), cx)))
                .child(Switch::new("aws-use-builtin").label("LocalStack 미실행 시 내장 AWS 에뮬레이터 자동 시작").checked(self.use_builtin).on_change(cx.listener(|this, v: &bool, _, cx| {
                    this.use_builtin = *v;
                    cx.notify();
                }))),
        );

        // 같은 에뮬레이터를 여러 프로젝트가 함께 쓴다
        if let Some(b) = &self.bundle {
            let prefix = b.spec.project_slug.as_str();
            let mut shared = Vec::new();
            if prefix.is_empty() || prefix == "app" || prefix != self.slug {
                shared.push(format!("리소스 이름 바탕이 '{}'입니다(이 프로젝트 주소는 '{}'). 다른 프로젝트와 같은 이름의 리소스가 생길 수 있습니다.", if prefix.is_empty() { "(없음)" } else { prefix }, self.slug));
            }
            if let Some(insp) = &self.inspector {
                let foreign = foreign_resources(&b.local_aws, insp, prefix);
                if !foreign.is_empty() {
                    let more = if foreign.len() > 4 { format!(" 외 {}개", foreign.len() - 4) } else { String::new() };
                    shared.push(format!("이 에뮬레이터에는 이 프로젝트 묶음에 없는 리소스 {}개가 있습니다(예: {}{more}). 다른 프로젝트가 함께 쓰는 중일 수 있습니다.", foreign.len(), foreign.iter().take(4).cloned().collect::<Vec<_>>().join(", ")));
                }
            }
            if !shared.is_empty() {
                let mut warn = v_flex().gap_1().px_3().py_2().rounded(px(4.)).border_1().border_color(warning);
                for s in shared {
                    warn = warn.child(div().text_xs().child(s));
                }
                c2 = c2.child(warn.child(div().text_xs().child("[리소스 정리·중지]나 다른 주소로 다시 띄우기는 같은 에뮬레이터를 쓰는 다른 프로젝트에도 영향을 줍니다.")));
            }
        }

        let mut actions = ui::row().flex_wrap();
        if self.can_work {
            actions = actions.child(
                Button::new("local-aws-apply").small().primary().label(if self.busy { "만드는 중…" } else { "로컬 AWS 인프라 생성·적용" }).disabled(self.busy || stale).on_click(cx.listener(|this, _, _, cx| this.apply_local_aws(cx))),
            );
        }
        actions = actions.child(Button::new("local-aws-status").small().label("상태 새로고침").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.refresh_local_aws(cx))));
        if self.can_work {
            actions = actions.child(Button::new("local-aws-destroy").small().ghost().label("리소스 정리·중지").disabled(self.busy || self.confirm_destroy).on_click(cx.listener(|this, _, _, cx| {
                // 한 번 더 누르게 한다
                this.confirm_destroy = true;
                cx.notify();
            })));
        }
        if self.bundle.is_some() {
            actions = actions.child(Button::new("local-aws-export").small().ghost().label("infra/local-aws/ 내보내기").disabled(self.busy || stale).on_click(cx.listener(|this, _, window, cx| this.export_files(false, true, window, cx))));
            let env_text = self
                .local_aws_status
                .as_ref()
                .map(|st| st.env_vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"))
                .or_else(|| self.bundle.as_ref().and_then(|b| b.local_aws.files.iter().find(|f| f.path.ends_with(".env.local-aws")).map(|f| f.content.clone())))
                .unwrap_or_default();
            actions = actions.child(Button::new("local-aws-copy-env").small().ghost().label(".env.local-aws 복사").on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(env_text.clone()));
                if remote {
                    this.tell(Tone::Warn, "로컬 AWS 접속 환경변수(.env.local-aws)를 복사했습니다. 이 값의 주소는 서버 컴퓨터 안의 주소라 이 컴퓨터에서는 붙지 않습니다.");
                } else {
                    this.tell(Tone::Info, "로컬 AWS 접속 환경변수(.env.local-aws)를 복사했습니다.");
                }
                cx.notify();
            })));
            if docker_ready {
                actions = actions
                    .child(Button::new("docker-ls-up").small().ghost().label("Docker LocalStack 시작").disabled(self.busy || stale || self.confirm_docker.is_some()).on_click(cx.listener(|this, _, _, cx| this.ask_docker_up(cx))))
                    .child(Button::new("docker-ls-down").small().ghost().label("Docker LocalStack 중지").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(false, WriteMode::SkipExisting, cx))));
            }
        }
        c2 = c2.child(actions);
        if self.confirm_destroy {
            c2 = c2.child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(danger)
                    .child(div().text_sm().text_color(danger).child("이 에뮬레이터의 리소스를 지우고 에뮬레이터를 끕니다. 같은 주소를 쓰는 다른 프로젝트가 있으면 그 리소스도 지워지거나 끊길 수 있습니다. 정말 할까요?"))
                    .child(
                        ui::row()
                            .child(Button::new("local-aws-destroy-confirm").small().danger().label("정말 정리·중지").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.destroy_local_aws(true, cx))))
                            .child(Button::new("local-aws-destroy-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_destroy = false;
                                cx.notify();
                            }))),
                    ),
            );
        }
        if let Some((dir, plan)) = &self.confirm_docker {
            let total = plan.new_files.len() + plan.existing.len();
            let same = plan.existing.len();
            let mut ask = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(warning);
            let mut buttons = ui::row().flex_wrap();
            if same == 0 {
                ask = ask.child(div().text_sm().child(format!("Docker LocalStack을 시작하려면 {}에 infra/local-aws/ 파일 {total}개를 먼저 씁니다(같은 이름 0개 있음). 계속할까요?", dir.display())));
                ask = ask.child(note(DOCKER_FOLDER_NOTE, cx));
                buttons = buttons.child(Button::new("docker-ls-up-confirm").small().primary().label("파일 쓰고 시작").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(true, WriteMode::Overwrite, cx))));
            } else {
                ask = ask.child(div().text_sm().child(format!("Docker LocalStack을 시작하기 전에 {}", write_question(dir, plan))));
                ask = ask.child(note(format!("{DOCKER_FOLDER_NOTE} 옆에 .new로 쓰면 지금 있는 파일 그대로 시작합니다."), cx));
                buttons = buttons
                    .child(Button::new("docker-ls-up-confirm").small().danger().label("덮어쓰고 시작").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(true, WriteMode::Overwrite, cx))))
                    .child(Button::new("docker-ls-up-side").small().label("옆에 .new로 쓰고 시작").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(true, WriteMode::SideBySide, cx))));
            }
            buttons = buttons.child(Button::new("docker-ls-up-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                this.confirm_docker = None;
                this.tell(Tone::Info, "Docker LocalStack을 시작하지 않았습니다. 아무 파일도 쓰지 않았습니다.");
                cx.notify();
            })));
            c2 = c2.child(ask.child(buttons));
        }

        if let Some(st) = &self.local_aws_status {
            let mode_label = match st.mode.as_str() {
                "builtin" => "내장 AWS 에뮬레이터",
                "localstack" => "LocalStack (Docker)",
                "stopped" => "중지됨",
                other => other,
            };
            let mut status_box = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(chip(if st.running { format!("실행 중 · {mode_label}") } else { "중지됨".into() }, cx))
                    .child(chip(if st.healthy { "전체 정상" } else if st.running { "일부 미생성" } else { "미실행" }, cx))
                    .child(chip(if remote { format!("{} (서버 컴퓨터)", st.endpoint) } else { st.endpoint.clone() }, cx))
                    .child(div().text_xs().text_color(muted).child(st.summary.clone())),
            );
            if !st.services.is_empty() {
                status_box = status_box.child(h_flex().gap_1().flex_wrap().children(st.services.keys().map(|s| chip(s.clone(), cx))));
            }
            if !st.smoke_checks.is_empty() {
                status_box = status_box.child(div().pt_1().text_xs().font_semibold().child("실시간 왕복 스모크 검증"));
                for sc in &st.smoke_checks {
                    status_box = status_box.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(chip(if sc.passed { "통과" } else { "실패" }, cx))
                            .child(chip(sc.service.clone(), cx))
                            .child(div().text_xs().font_semibold().child(sc.operation.clone()))
                            .child(div().text_xs().text_color(muted).child(sc.detail.clone())),
                    );
                }
            }
            if !st.provisioned.is_empty() {
                status_box = status_box.child(div().pt_1().text_xs().font_semibold().child(format!("로컬 AWS 리소스 현황 ({}개)", st.provisioned.len())));
                for item in &st.provisioned {
                    let st_kr = match item.status.as_str() {
                        "created" => "생성됨",
                        "exists" | "ready" => "준비됨",
                        "missing" => "미생성",
                        _ => "오류",
                    };
                    status_box = status_box.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(chip(item.service.clone(), cx))
                            .child(chip(st_kr, cx))
                            .child(div().text_xs().font_semibold().child(item.name.clone()))
                            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(if item.arn_or_url.is_empty() { item.detail.clone() } else { item.arn_or_url.clone() })),
                    );
                }
            }
            c2 = c2.child(status_box);

            if st.running {
                let mut explorer = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(border).child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().font_semibold().child("에뮬레이터 내부 데이터 탐색기 & 라이브 테스트 이벤트"))
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .children(self.can_work.then(|| Button::new("aws-evt-s3").xsmall().label("S3 업로드").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fire_test_event("s3", cx)))))
                                .children(self.can_work.then(|| Button::new("aws-evt-sqs").xsmall().label("SQS 메시지").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fire_test_event("sqs", cx)))))
                                .children(self.can_work.then(|| Button::new("aws-evt-ses").xsmall().label("SES 메일").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fire_test_event("ses", cx)))))
                                .children(self.can_work.then(|| Button::new("aws-evt-all").xsmall().primary().label("전체 테스트 이벤트").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.fire_test_event("all", cx))))),
                        ),
                );
                if let Some(insp) = &self.inspector {
                    explorer = explorer.child(div().text_xs().text_color(muted).child(insp.summary.clone()));
                    for b in &insp.buckets {
                        let preview = if b.sample_keys.is_empty() { "비어 있음".into() } else { b.sample_keys.iter().take(4).cloned().collect::<Vec<_>>().join(", ") };
                        explorer = explorer.child(h_flex().gap_2().items_center().child(chip("S3", cx)).child(div().text_xs().font_semibold().child(format!("{} ({}개)", b.name, b.object_count))).child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(preview)));
                    }
                    for q in &insp.queues {
                        let preview = q.sample_bodies.first().cloned().unwrap_or_else(|| "대기 메시지 없음".into());
                        explorer = explorer.child(h_flex().gap_2().items_center().child(chip("SQS", cx)).child(div().text_xs().font_semibold().child(format!("{} ({}건)", q.name, q.message_count))).child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(preview)));
                    }
                    for mail in insp.sent_emails.iter().take(5) {
                        explorer = explorer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(chip("SES 메일함", cx))
                                .child(div().text_xs().font_semibold().child(format!("{} -> {}", mail.from, mail.to)))
                                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(format!("{} | {}", mail.subject, mail.body_preview))),
                        );
                    }
                    for lg in insp.log_groups.iter().filter(|g| g.event_count > 0).take(4) {
                        let recent = lg.recent_events.first().cloned().unwrap_or_default();
                        explorer = explorer.child(h_flex().gap_2().items_center().child(chip("Logs", cx)).child(div().text_xs().font_semibold().child(format!("{} ({}건)", lg.name, lg.event_count))).child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(recent)));
                    }
                    if !insp.parameters.is_empty() {
                        let param_line = insp.parameters.iter().take(6).map(|p| format!("{}={}", p.name, p.value)).collect::<Vec<_>>().join("  ·  ");
                        explorer = explorer.child(h_flex().gap_2().items_center().child(chip(format!("SSM {}개", insp.parameters.len()), cx)).child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(param_line)));
                    }
                }
                c2 = c2.child(explorer);
            }
        }

        if !self.docker_log.is_empty() {
            c2 = c2.child(div().id("docker-ls-log").max_h(px(160.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).children(self.docker_log.lines().take(40).map(|l| div().text_xs().child(l.to_string()))));
        }

        if let Some(b) = &self.bundle
            && !b.local_aws.files.is_empty()
        {
            let la = &b.local_aws;
            c2 = c2.child(div().pt_1().text_xs().font_semibold().child(format!("생성된 LocalStack · Terraform 로컬 파일 ({}개) — {}", la.files.len(), la.summary)));
            let local_tabs = h_flex().gap_1().flex_wrap().children(la.files.iter().enumerate().map(|(ix, f)| {
                let short = f.path.strip_prefix("infra/local-aws/").unwrap_or(&f.path).to_string();
                Button::new(("local-aws-tab", ix)).xsmall().label(short).selected(self.local_tab == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.local_tab = ix;
                    cx.notify();
                }))
            }));
            let lcontent = la.files.get(self.local_tab).map(|f| f.content.as_str()).unwrap_or("");
            let lcopy = lcontent.to_string();
            let llines: Vec<String> = lcontent.lines().take(160).map(|l| if l.is_empty() { " ".into() } else { l.to_string() }).collect();
            c2 = c2
                .child(h_flex().gap_2().items_center().justify_between().child(local_tabs).child(Button::new("local-aws-copy-file").xsmall().ghost().label("파일 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(lcopy.clone()));
                    this.tell(Tone::Info, "선택한 로컬 AWS 파일을 클립보드에 복사했습니다.");
                    cx.notify();
                }))))
                .child(div().id("local-aws-preview").max_h(px(300.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(llines.into_iter().map(|l| div().text_xs().child(l))));
        }

        page.child(c2).child(self.pr_card(stale, cx))
    }
}

impl InfraView {
    /// 화면 위쪽의 배포 준비 요약. 이 화면의 설계 기준으로 받는다(예전 서버는 최근 버전으로 세어 기준이 다르면 알린다)
    fn readiness_box(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut b = v_flex().gap_2().p_3().rounded(cx.theme().radius).border_1().border_color(cx.theme().border);
        let head = h_flex().gap_2().items_center().justify_between();
        // 받는 동안에는 앞 요약을 그대로 두고 단추로 알린다
        let loading = self.deploy_seq != self.deploy_applied;
        let refresh = Button::new("infra-ready-refresh").xsmall().ghost().label(if loading && self.readiness.is_some() { "받는 중…" } else { "새로고침" }).disabled(self.pr.busy.is_some() || loading).on_click(cx.listener(|this, _, _, cx| {
            this.load_deploy(true, cx);
            cx.notify();
        }));
        match &self.readiness {
            None => b.child(head.child(div().text_sm().font_semibold().child("배포 준비 요약")).child(refresh)).child(note("확인하는 중…", cx)),
            Some(Err(err)) => b
                .child(head.child(div().text_sm().font_semibold().child("배포 준비 요약")).child(refresh))
                .child(note(format!("배포 준비 요약을 받지 못했습니다: {err}"), cx))
                .children(deploy_load_hint(err).map(|hint| div().text_xs().text_color(muted).child(hint))),
            Some(Ok(r)) => {
                // 이 화면에서 '이미 반영됨'으로 끝난 올리기는 요약의 마지막 PR로 본다(예전 서버는 그 결과를 기록으로 남기지 않는다)
                let r = &with_reflected(r, self.pr.result.as_ref());
                let basis = if r.version.trim().is_empty() {
                    String::new()
                } else {
                    let hash = abbrev(&r.tree_hash, 8);
                    format!(" · {} 기준{}", version_name(&r.version, self.status.as_ref()), if hash.is_empty() { String::new() } else { format!("({hash})") })
                };
                b = b.child(head.child(div().text_sm().font_semibold().child(format!("배포 준비 요약{basis}"))).child(refresh));
                let mut chips = h_flex().gap_2().flex_wrap().items_center();
                for (label, mark) in readiness_marks(r, self.status.as_ref()) {
                    chips = chips.child(mark_chip(label, mark, cx));
                }
                if let Some((p, url)) = r.last_pr.as_ref().and_then(|p| pr_web_url(p).map(|u| (p, u))) {
                    chips = chips.child(Button::new("infra-ready-open-pr").xsmall().ghost().label(format!("{} 열기", pr_name(p))).on_click(move |_, _, cx| cx.open_url(&url)));
                }
                b = b.child(chips);
                if !r.missing_ops.is_empty() {
                    let shown: Vec<&str> = r.missing_ops.iter().take(6).map(String::as_str).collect();
                    let more = if r.missing_ops.len() > shown.len() { format!(" 외 {}건", r.missing_ops.len() - shown.len()) } else { String::new() };
                    b = b.child(div().text_xs().text_color(cx.theme().danger).child(format!("빠진 운영 의존성: {}{more}", shown.join(", "))));
                }
                b = b.child(div().text_sm().child(readiness_next_step(r, !self.api.is_local())));
                // 요약의 기준이 이 화면의 기준과 다르면(예전 서버는 화면의 기준을 받지 않고 최근 버전으로 센다) 왜 요약이 바뀌지 않는지와 맞추는 단추를 둔다.
                // 기준을 바꾼 뒤 새 요약을 받는 동안에는 앞 기준의 요약이라 알리지 않는다
                if self.loaded
                    && !loading
                    && let Some(gap) = basis_gap_note(&r.version, &self.version, self.status.as_ref())
                {
                    let target = r.version.trim().to_string();
                    b = b.child(
                        v_flex().gap_1().px_3().py_2().rounded(px(4.)).border_1().border_color(cx.theme().warning).child(div().text_xs().child(gap)).child(
                            ui::row().child(
                                Button::new("infra-ready-use-basis")
                                    .xsmall()
                                    .label(basis_switch_label(&target, self.status.as_ref()))
                                    .disabled(self.busy || self.pr.busy.is_some())
                                    .on_click(cx.listener(move |this, _, _, cx| this.switch_basis(target.clone(), cx))),
                            ),
                        ),
                    );
                }
                if !r.code_repo_ready && !r.version.trim().is_empty() && !self.can_manage_repos {
                    b = b.child(div().text_xs().text_color(cx.theme().warning).child(format!("{REPO_MANAGER_NOTE} 그 사람에게 연결을 요청하십시오.")));
                }
                if !self.can_work {
                    // 다음 할 일의 [로컬 AWS 인프라 생성·적용]·[개발 코드 저장소에 PR로 올리기]는 이 계정에서 누를 수 없다
                    b = b.child(div().text_xs().text_color(cx.theme().warning).child("로컬 AWS 적용과 인프라 PR은 설계 작업 권한이 있는 사람이 합니다. 위 다음 할 일은 그 사람에게 요청하십시오."));
                }
                b.child(div().text_xs().text_color(muted).child(format!(
                    "요약은 이 화면의 설계 기준({})으로 받습니다. 기준을 바꾸면 요약도 그 기준으로 다시 받습니다. 로컬 AWS 확인은 서버가 아는 마지막 결과입니다.",
                    version_name(&self.version, self.status.as_ref())
                )))
            }
        }
    }

    /// 이관 계획 카드: 설명 문서의 확인 목록과 함께 든 파일(이관 도구 설정 초안 등)
    fn migration_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let b = self.bundle.as_ref()?;
        let plan = migration_plan(b)?;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        // 문서 제목에 '이관'이 있으면 그대로 쓴다('이관 계획 — … 이관 계획'처럼 겹치지 않게)
        let title = if plan.title.is_empty() {
            "이관 계획".to_string()
        } else if plan.title.contains("이관") {
            plan.title.clone()
        } else {
            format!("이관 계획 — {}", plan.title)
        };
        let mut c = card(&title, cx);
        let changes = engine_changes(&b.spec);
        if !changes.is_empty() {
            let mut row = h_flex().gap_2().flex_wrap().items_center();
            for (legacy, proposed) in changes {
                row = row.child(mark_chip(format!("기존 {legacy} → 새 {proposed}"), Mark::Warn, cx));
            }
            c = c.child(row);
        }
        if plan.sections.is_empty() {
            c = c.child(note(if plan.readme.is_empty() { "설명 문서(README)가 없어 확인 목록을 보이지 못했습니다. 아래 파일을 직접 여십시오." } else { "설명 문서에서 확인 목록을 찾지 못했습니다. 아래 파일을 직접 여십시오." }, cx));
        }
        for s in plan.sections.iter().take(8) {
            let mut sec = v_flex().gap_1();
            if !s.heading.is_empty() {
                sec = sec.child(div().text_xs().font_semibold().child(s.heading.clone()));
            }
            for item in s.items.iter().take(14) {
                sec = sec.child(h_flex().gap_2().items_start().child(div().w(px(22.)).flex_shrink_0().text_xs().text_color(muted).child(item.marker.clone())).child(div().flex_1().min_w_0().text_xs().child(item.text.clone())));
            }
            if s.items.len() > 14 {
                sec = sec.child(div().text_xs().text_color(muted).child(format!("외 {}개는 파일에 있습니다", s.items.len() - 14)));
            }
            c = c.child(sec);
        }
        // 보이지 않은 묶음이 있으면 소리 없이 빼지 않고 알린다
        if let Some(rest) = hidden_sections_note(&plan, 8) {
            c = c.child(div().text_xs().text_color(muted).child(rest));
        }
        // 함께 든 파일: 눌러서 이 카드 안에서 펼쳐 본다
        let files_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child(format!("파일 {}개", plan.files.len()))).children(plan.files.iter().enumerate().map(|(ix, path)| {
            let p = path.clone();
            let open = self.plan_file.as_deref() == Some(path.as_str());
            Button::new(("plan-file", ix)).xsmall().label(path.strip_prefix("infra/migration/").unwrap_or(path).to_string()).selected(open).on_click(cx.listener(move |this, _, _, cx| {
                this.plan_file = if this.plan_file.as_deref() == Some(p.as_str()) { None } else { Some(p.clone()) };
                cx.notify();
            }))
        }));
        c = c.child(files_row);
        if let Some(path) = &self.plan_file
            && let Some(f) = b.files.iter().chain(&b.local_aws.files).find(|f| &f.path == path)
        {
            let lines: Vec<String> = f.content.lines().take(160).map(|l| if l.is_empty() { " ".into() } else { l.to_string() }).collect();
            let copy = f.content.clone();
            c = c
                .child(h_flex().justify_end().child(Button::new("plan-file-copy").xsmall().ghost().label("파일 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    this.tell(Tone::Info, "이관 계획 파일을 클립보드에 복사했습니다.");
                    cx.notify();
                }))))
                .child(div().id("plan-file-preview").max_h(px(260.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(lines.into_iter().map(|l| div().text_xs().child(l))));
        }
        Some(c.child(note(format!("확인 목록은 이관하기 전에 사람이 하나씩 확인할 것입니다. 이 파일들은 [{EXPORT_ALL_LABEL}]와 인프라 PR에 함께 들어갑니다."), cx)))
    }

    /// 카드 3: 개발 코드 저장소에 인프라 PR 올리기 · 올린 기록
    fn pr_card(&self, stale: bool, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let border = cx.theme().border;
        let mut c = card("3. 배포 준비 — 개발 코드 저장소에 PR로 올리기", cx).child(note(PR_CARD_NOTE, cx));
        let code_repo = code_repo_known(self.code_repos.as_deref(), self.readiness_ok());
        let blocked = pr_block_reason(self.can_work, code_repo, self.bundle.is_some(), stale);
        let mut actions = ui::row().flex_wrap().child(
            Button::new("infra-pr")
                .small()
                .primary()
                .label(self.pr.busy.unwrap_or("개발 코드 저장소에 PR로 올리기"))
                .disabled(self.pr.busy.is_some() || self.busy || blocked.is_some() || self.pr.confirm.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.ask_infra_pr(cx))),
        );
        // 저장소를 연결할 수 있는 사람에게만 [저장소로]를 둔다(볼 수만 있으면 그 화면에서 연결하지 못한다)
        if code_repo == Some(false) && self.can_open_repos && self.can_manage_repos {
            actions = actions.child(Button::new("infra-pr-go-repos").small().label(format!("{}로", menu_label("repos"))).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("repos")))));
        }
        c = c.child(actions);
        // 처음 받는 동안에는 '먼저 만드십시오'를 보이지 않는다(받으면 파일이 보인다)
        if let Some(reason) = blocked.as_ref().filter(|_| self.loaded || code_repo == Some(false)) {
            let (reason, no_repo) = pr_block_text(reason, self.can_work, code_repo, self.can_manage_repos);
            c = c.child(div().text_xs().text_color(if no_repo { danger } else { muted }).child(reason));
        }

        // 확인 창: 올릴 파일 · 기준 · 내용 해시 · 대상 저장소 · 가지
        if let Some(p) = &self.pr.confirm {
            let mut ask = v_flex().gap_2().p_3().rounded(px(4.)).border_1().border_color(warning).child(div().text_sm().font_semibold().child("개발 코드 저장소에 이 인프라 파일을 PR로 올릴까요?"));
            let hash = abbrev(&p.tree_hash, 12);
            ask = ask.child(div().text_xs().child(format!("· 기준: {}{}", version_name(&p.version, self.status.as_ref()), if hash.is_empty() { String::new() } else { format!(" (내용 해시 {hash})") })));
            match self.code_repos.as_deref() {
                Some(repos) if repos.len() > 1 => {
                    let picker = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().child("· 대상 저장소:")).children(repos.iter().enumerate().map(|(ix, r)| {
                        let id = r.id.clone();
                        Button::new(("infra-pr-repo", ix)).xsmall().label(repo_line(r)).selected(self.pr.repo.as_deref() == Some(r.id.as_str())).on_click(cx.listener(move |this, _, _, cx| {
                            this.pr.repo = Some(id.clone());
                            cx.notify();
                        }))
                    }));
                    ask = ask.child(picker);
                }
                Some(repos) => {
                    if let Some(r) = repos.iter().find(|r| Some(r.id.as_str()) == self.pr.repo.as_deref()).or(repos.first()) {
                        ask = ask.child(div().text_xs().child(format!("· 대상 저장소: {}", repo_line(r))));
                    }
                }
                None => ask = ask.child(div().text_xs().child("· 대상 저장소: 프로젝트의 첫 개발 코드 저장소(서버가 정함)")),
            }
            ask = ask.child(div().text_xs().child(format!("· 새 가지: {}", p.branch)));
            ask = ask.child(div().text_xs().child(format!("· 올릴 파일 {}개", p.files.len()))).child(div().id("infra-pr-files").max_h(px(140.)).overflow_y_scroll().px_3().py_1().rounded(px(4.)).border_1().border_color(border).children(p.files.iter().map(|f| div().text_xs().text_color(muted).child(f.clone()))));
            for w in &p.warnings {
                ask = ask.child(div().text_xs().text_color(warning).child(format!("· {w}")));
            }
            let target = self.code_repos.as_deref().and_then(|rs| rs.iter().find(|r| Some(r.id.as_str()) == self.pr.repo.as_deref()));
            if let Some(w) = target.and_then(repo_warning) {
                ask = ask.child(div().text_xs().text_color(warning).child(format!("· {w}")));
            }
            let repo_name = target.map(|r| r.path.as_str());
            // 올라갈 파일의 내용 해시: 같은 기준·같은 설계로 받은 배포 준비 요약이 알려 준다(F-1). 모르면 설계 기준으로 견준다
            let content = confirm_content_hash(self.readiness_ok(), p);
            if let Some(Ok(subs)) = &self.submissions
                && let Some(prev) = already_submitted(subs, &p.version, &p.tree_hash, content, repo_name)
            {
                ask = ask.child(div().text_xs().text_color(warning).child(format!("· {}", same_content_note(prev, &p.version, self.status.as_ref()))));
            }
            ask = ask.child(note("올리기 직전에 서버가 이 기준의 파일을 다시 만들어 견줍니다. 그 사이 설계가 바뀌었으면 올리지 않고 알립니다.", cx)).child(
                ui::row()
                    .flex_wrap()
                    // 파일을 다시 만드는 중(또는 로컬 AWS 작업 중)에는 보이는 묶음이 곧 바뀔 수 있어 올리지 않는다
                    .child(Button::new("infra-pr-confirm").small().primary().label("올리고 PR 만들기").disabled(self.pr.busy.is_some() || self.busy).on_click(cx.listener(|this, _, _, cx| this.submit_infra_pr(cx))))
                    .child(Button::new("infra-pr-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                        this.pr.confirm = None;
                        this.tell(Tone::Info, "인프라 PR을 올리지 않았습니다.");
                        cx.notify();
                    }))),
            );
            c = c.child(ask);
        }

        if let Some((err, kind)) = &self.pr.error {
            let mut block = v_flex().gap_2().child(error_banner(err, cx));
            if let Some(next) = pr_refusal_next(*kind, self.can_manage_repos) {
                block = block.child(div().text_xs().text_color(muted).child(next));
            }
            // 까닭에 맞는 단추만 둔다: 파일이 바뀜 → 다시 만들기, 저장소 없음 → 저장소로, 그 밖 → 같은 요청 다시 보내기
            let button = match kind {
                PrRefusal::Changed if self.can_work => Some(Button::new("infra-pr-regen").small().label("IaC 다시 만들기").disabled(self.busy || self.pr.busy.is_some()).on_click(cx.listener(|this, _, _, cx| {
                    this.pr.error = None;
                    this.generate(cx);
                }))),
                PrRefusal::NoCodeRepo if self.can_open_repos && self.can_manage_repos && code_repo != Some(false) => {
                    Some(Button::new("infra-pr-err-go-repos").small().label(format!("{}로", menu_label("repos"))).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("repos")))))
                }
                PrRefusal::Other if self.pr.request.is_some() => Some(
                    Button::new("infra-pr-resend")
                        .small()
                        .label(if self.pr.busy.is_some() { "보내는 중…" } else { RESEND_LABEL })
                        .disabled(self.busy || self.pr.busy.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.retry_infra_pr(cx))),
                ),
                _ => None,
            };
            c = c.child(block.children(button.map(|b| ui::row().child(b))));
        }

        // 이 화면에서 올린 결과
        if let Some(sub) = &self.pr.result {
            let (line, next, partial) = pr_result_text(sub);
            let mut res = v_flex().gap_1().p_3().rounded(px(4.)).border_1().border_color(if partial { danger } else { cx.theme().success }).child(div().text_sm().text_color(if partial { danger } else { cx.theme().foreground }).child(line));
            let mut buttons = ui::row().flex_wrap();
            let url = sub.change_url.trim().to_string();
            if !partial && !url.is_empty() {
                res = res.child(div().text_xs().text_color(muted).child(format!("PR 주소: {url}")));
            }
            if !partial && let Some(url) = pr_web_url(sub) {
                buttons = buttons.child(Button::new("infra-pr-open").xsmall().primary().label(format!("{} 열기", pr_name(sub))).on_click(move |_, _, cx| cx.open_url(&url)));
            }
            if partial && self.pr.request.is_some() {
                buttons = buttons.child(Button::new("infra-pr-retry").xsmall().primary().label(if self.pr.busy.is_some() { "다시 만드는 중…" } else { "PR만 다시 만들기" }).disabled(self.pr.busy.is_some()).on_click(cx.listener(|this, _, _, cx| this.retry_infra_pr(cx))));
            }
            res = res.child(div().text_xs().text_color(muted).child(next)).child(buttons);
            c = c.child(res);
        }

        // 올린 기록(최근 먼저)
        let mut history = v_flex().gap_1().child(div().text_xs().font_semibold().child("올린 기록 (최근 먼저)"));
        match &self.submissions {
            None => history = history.child(note("올린 기록을 불러오는 중…", cx)),
            Some(Err(err)) => history = history.child(note(format!("올린 기록을 받지 못했습니다: {err}"), cx)).children(deploy_load_hint(err).map(|hint| div().text_xs().text_color(muted).child(hint))),
            Some(Ok(subs)) if subs.is_empty() => history = history.child(note("아직 올린 인프라 PR이 없습니다.", cx)),
            Some(Ok(subs)) => {
                for (ix, s) in subs.iter().take(10).enumerate() {
                    let partial = pr_outcome(s) == PrOutcome::BranchOnly;
                    let (label, mark) = history_chip(s);
                    let mut row = h_flex().gap_2().items_center().flex_wrap().child(mark_chip(label, mark, cx)).child(div().flex_1().min_w_0().text_xs().child(submission_line(s, self.status.as_ref())));
                    if let Some(url) = pr_web_url(s) {
                        row = row.child(Button::new(("infra-sub-open", ix)).xsmall().ghost().label("열기").on_click(move |_, _, cx| cx.open_url(&url)));
                    }
                    history = history.child(row);
                    if partial && !s.error.trim().is_empty() {
                        history = history.child(div().pl_4().text_xs().text_color(danger).child(s.error.trim().to_string()));
                    }
                }
                if subs.len() > 10 {
                    history = history.child(div().text_xs().text_color(muted).child(format!("외 {}건", subs.len() - 10)));
                }
            }
        }
        c.child(history)
    }
}

// ---- 개발환경(devenv) 화면 ----------------------------------------------------

pub struct DevEnvView {
    api: Api,
    slug: String,
    /// 이 컴퓨터 서버의 시스템 관리자(설계 작업 폴더를 정할 수 있다)
    can_set_folder: bool,
    /// 처음 현황과 런타임 점검을 받았다
    loaded: bool,
    status: Option<DesignStatus>,
    version: String,
    runtimes: Vec<RuntimeTool>,
    /// 가장 최근 분석(기존 시스템의 DB 엔진을 알린다)
    latest_analysis: Option<AnalysisReportRecord>,
    bundle: Option<DevEnvBundle>,
    bundle_version: Option<String>,
    tab: usize,
    sandbox_cmd: Entity<InputState>,
    sandbox_out: String,
    pending_export: Option<PendingExport>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    tone: Tone,
}

impl EventEmitter<OpenMenu> for DevEnvView {}

impl DevEnvView {
    pub fn new(api: Api, project: ProjectDetail, system_admin: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let can_set_folder = api.is_local() && system_admin;
        let this = Self {
            api,
            slug: project.summary.slug,
            can_set_folder,
            loaded: false,
            status: None,
            version: "work".into(),
            runtimes: Vec::new(),
            latest_analysis: None,
            bundle: None,
            bundle_version: None,
            tab: 0,
            sandbox_cmd: cx.new(|cx| InputState::new(window, cx).placeholder("예: docker compose -f docker-compose.dev.yml config -q").default_value("docker compose -f docker-compose.dev.yml config -q")),
            sandbox_out: String::new(),
            pending_export: None,
            busy: false,
            error: None,
            notice: None,
            tone: Tone::Info,
        };
        let (api2, slug2) = (this.api.clone(), this.slug.clone());
        ui::run(
            cx,
            move || {
                let status = api2.design_status(&slug2).ok();
                let latest = api2.list_analysis(&slug2).ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) });
                // 런타임 점검은 코어의 목록(Docker · Git · Node · Python · Cargo · psql · JDK · Maven · Gradle)을 그대로 쓴다.
                // 앱의 PATH에서 못 찾은 것은 흔히 설치되는 자리(Homebrew 등)에서 한 번 더 찾는다
                let runtimes = complete_runtimes(devenv::detect_local_runtimes(), &crate::agents::search_dirs());
                // 레거시와 다른 점(기존 DB 엔진, 제안 단계의 실행 환경, 빌드 도구)을 런타임 카드 위에 보이려고 묶음을 미리 받는다
                let ver = match &status {
                    Some(s) if !s.has_design => s.versions.last().map(|v| v.id.clone()).unwrap_or_else(|| "work".into()),
                    _ => "work".into(),
                };
                let bundle = api2.version_devenv(&slug2, &ver).ok();
                Ok((status, runtimes, latest, ver, bundle))
            },
            |this, res, _| {
                this.loaded = true;
                if let Ok((st, rts, latest, ver, bundle)) = res {
                    this.status = st;
                    this.runtimes = rts;
                    this.latest_analysis = latest;
                    // 기다리는 사이 [개발환경 구성 생성]으로 만든 묶음이 있으면 덮지 않는다
                    if this.bundle.is_none() {
                        this.bundle_version = bundle.as_ref().map(|_| ver.clone());
                        this.bundle = bundle;
                        this.version = ver;
                    }
                }
            },
        );
        this
    }

    fn tell(&mut self, tone: Tone, msg: impl Into<String>) {
        self.tone = tone;
        self.notice = Some(msg.into());
    }

    fn stale(&self) -> bool {
        self.bundle.is_some() && self.bundle_version.as_deref() != Some(self.version.as_str())
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.version.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.version_devenv(&slug, &ver).map(|b| (b, ver)), |this, res, _| {
            this.busy = false;
            match res {
                Ok((b, ver)) => {
                    this.tell(Tone::Ok, format!("{} 기준 개발환경 표준 파일 {}개를 만들었습니다.", version_label(&ver, this.status.as_ref()), b.files.len()));
                    this.tab = 0;
                    this.bundle = Some(b);
                    this.bundle_version = Some(ver);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn verify_postgres_ddl_seed(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.version.clone());
        self.busy = true;
        self.error = None;
        self.tell(Tone::Info, "임시 로컬 PostgreSQL DB에서 schema.sql + seed.sql 드라이런 검증을 실행하는 중…");
        ui::run(
            cx,
            move || {
                let spec = api.version_spec(&slug, &ver)?;
                let devenv = api.version_devenv(&slug, &ver)?;
                // 런타임 카드가 찾은 자리(앱의 PATH 밖의 Homebrew 등 포함)의 PostgreSQL 도구를 쓴다
                let dirs = crate::agents::search_dirs();
                let pg = |name: &str| crate::agents::find_binary(name, &dirs).unwrap_or_else(|| PathBuf::from(name));
                let seed = devenv.files.iter().find(|f| f.path.ends_with("seed.sql")).map(|f| f.content.clone()).unwrap_or_default();
                let tmp = std::env::temp_dir().join(format!("feedev-pg-verify-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&tmp);
                let ddl_path = tmp.join("schema.sql");
                let seed_path = tmp.join("seed.sql");
                std::fs::write(&ddl_path, &spec.ddl_sql).map_err(|e| format!("schema.sql 기록 실패: {e}"))?;
                std::fs::write(&seed_path, &seed).map_err(|e| format!("seed.sql 기록 실패: {e}"))?;
                let db_name = format!("feedev_dryrun_{}", std::process::id());
                let _ = std::process::Command::new(pg("dropdb")).args(["--if-exists", &db_name]).output();
                let created = std::process::Command::new(pg("createdb")).arg(&db_name).output().map_err(|e| format!("createdb 실행 실패(PostgreSQL CLI 확인): {e}"))?;
                if !created.status.success() {
                    let _ = std::fs::remove_dir_all(&tmp);
                    return Err(format!("임시 DB 생성 실패: {}", String::from_utf8_lossy(&created.stderr).trim()));
                }
                let ddl_out = std::process::Command::new(pg("psql")).args(["-d", &db_name, "-v", "ON_ERROR_STOP=1", "-f"]).arg(&ddl_path).output();
                let res = match ddl_out {
                    Ok(o) if o.status.success() => {
                        let seed_out = std::process::Command::new(pg("psql")).args(["-d", &db_name, "-v", "ON_ERROR_STOP=1", "-f"]).arg(&seed_path).output();
                        match seed_out {
                            Ok(so) if so.status.success() => {
                                let cnt_out = std::process::Command::new(pg("psql")).args(["-d", &db_name, "-tAc", "SELECT count(*) FROM information_schema.tables WHERE table_schema='public';"]).output();
                                let tables = cnt_out.ok().map(|c| String::from_utf8_lossy(&c.stdout).trim().to_string()).unwrap_or_else(|| "?".into());
                                Ok(format!("PostgreSQL 드라이런 통과: 테이블 {tables}개 생성 + 예시 시드 입력 성공 (임시 DB 정리 완료)"))
                            }
                            Ok(so) => Err(format!("seed.sql 실행 오류: {}", String::from_utf8_lossy(&so.stderr).trim())),
                            Err(e) => Err(format!("psql 시드 실행 실패: {e}")),
                        }
                    }
                    Ok(o) => Err(format!("schema.sql 실행 오류: {}", String::from_utf8_lossy(&o.stderr).trim())),
                    Err(e) => Err(format!("psql DDL 실행 실패: {e}")),
                };
                let _ = std::process::Command::new(pg("dropdb")).args(["--if-exists", &db_name]).output();
                let _ = std::fs::remove_dir_all(&tmp);
                res
            },
            |this, res, _| {
                this.busy = false;
                match res {
                    Ok(msg) => {
                        this.tell(Tone::Ok, msg.clone());
                        this.sandbox_out = msg;
                    }
                    Err(err) => {
                        this.notice = None;
                        this.sandbox_out = err.clone();
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else { return };
        if self.stale() {
            self.error = Some("설계 기준을 바꿨는데 파일은 앞 기준입니다. 먼저 [개발환경 구성 생성]으로 다시 만드십시오.".into());
            return cx.notify();
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("개발환경 파일을 쓸 폴더".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                this.error = None;
                // 같은 이름 파일이 없으면 바로 쓰고, 있으면 쓰기 전에 묻는다
                match plan_export(folder, bundle.files.clone(), "개발환경 파일") {
                    Ok(Ok(msg)) => this.tell(Tone::Ok, msg),
                    Ok(Err(pending)) => this.pending_export = Some(pending),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn resolve_export(&mut self, mode: Option<WriteMode>, cx: &mut Context<Self>) {
        if let Some(p) = self.pending_export.take() {
            match mode {
                Some(mode) => match write_export(&p.folder, &p.files, mode, p.what) {
                    Ok(msg) => self.tell(Tone::Ok, msg),
                    Err(err) => self.error = Some(err),
                },
                None => self.tell(Tone::Info, "내보내기를 그만두었습니다. 아무 파일도 쓰지 않았습니다."),
            }
        }
        cx.notify();
    }

    fn pick_code_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("로컬 코드 폴더 고르기".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut cfg = local_settings::load();
                cfg.set_code_workspace(&this.api.server, &this.slug, Some(folder.to_string_lossy().into_owned()));
                let _ = local_settings::save(&cfg);
                this.tell(Tone::Info, format!("로컬 코드 폴더를 연결했습니다: {}", folder.display()));
                cx.notify();
            });
        })
        .detach();
    }

    fn run_sandbox_check(&mut self, cx: &mut Context<Self>) {
        let folder = local_settings::load()
            .code_workspace_for(&self.api.server, &self.slug)
            .or_else(|| self.api.is_local().then(|| self.status.as_ref().and_then(|s| s.folder.as_ref()).map(std::path::PathBuf::from)).flatten());
        let Some(dir) = folder.filter(|p| p.is_dir()) else {
            self.error = Some("연결된 코드 폴더가 없습니다. 이 화면의 [코드 폴더 고르기]로 폴더를 먼저 고르십시오".into());
            return cx.notify();
        };
        let cmd = self.sandbox_cmd.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || Ok(code_runner::run_verify_command(&dir, &cmd, Duration::from_secs(120))), |this, res, _| {
            this.busy = false;
            if let Ok(out) = res {
                this.sandbox_out = out.output_tail;
                // 점검이 실패하면 일반 알림이 아니라 오류로 보인다
                if out.passed {
                    this.error = None;
                    this.tell(Tone::Ok, out.summary);
                } else {
                    this.notice = None;
                    this.error = Some(format!("{} — 아래 출력을 보고 고치십시오.", out.summary));
                }
            }
        });
    }
}

impl Render for DevEnvView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let stale = self.stale();
        let mut page = ui::page("devenv", "개발환경 (Devcontainer · Compose · 예시 시드 · 런타임)", cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(notice_box(msg, self.tone, cx));
        }
        if let Some(hint) = design_missing_hint(self.status.as_ref(), self.can_set_folder) {
            page = page.child(
                ui::row()
                    .flex_wrap()
                    .child(div().text_sm().text_color(danger).child(hint))
                    .child(Button::new("devenv-go-analysis").small().label(format!("{} 열기", menu_label("analysis"))).on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("analysis"))))),
            );
        }

        // 개발환경이 레거시와 다른 점(기존 DB 엔진, 제안 단계의 실행 환경, 레거시 빌드 도구). 설계 원본의 분석 값으로 서버가 만든다
        let notes: &[String] = self.bundle.as_ref().map(|b| b.notes.as_slice()).unwrap_or(&[]);
        if !notes.is_empty() {
            let mut b = v_flex().gap_1().p_3().rounded(cx.theme().radius).border_1().border_color(warning).child(div().text_sm().font_semibold().child("기존 시스템과 다른 점"));
            for n in notes {
                b = b.child(div().text_xs().child(format!("· {n}")));
            }
            page = page.child(b);
        }

        // 카드 1: 로컬 런타임 진단
        let mut c1 = card("이 컴퓨터의 개발 · 샌드박스 런타임 상태", cx);
        if !self.loaded {
            c1 = c1.child(note("이 컴퓨터의 도구를 확인하는 중…", cx));
        }
        for rt in &self.runtimes {
            c1 = c1.child(h_flex().gap_2().child(chip(if rt.available { "준비됨" } else { "없음" }, cx)).child(div().w(px(210.)).text_sm().child(rt.label.clone())).child(div().text_xs().text_color(muted).child(rt.version.clone())));
        }
        page = page.child(c1);

        // 카드 2: 개발환경 파일 생성
        let mut versions = vec!["work".to_string()];
        if let Some(st) = &self.status {
            for v in st.versions.iter().rev().take(10) {
                versions.push(v.id.clone());
            }
        }
        let ver_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("설계 기준")).children(versions.into_iter().enumerate().map(|(ix, v)| {
            let sel = self.version == v;
            let label = version_label(&v, self.status.as_ref());
            Button::new(("devenv-ver", ix)).xsmall().label(label).selected(sel).on_click(cx.listener(move |this, _, _, cx| {
                if this.version != v {
                    this.version = v.clone();
                    // 내보내는 파일이 고른 기준과 같게 곧바로 다시 만든다
                    if this.bundle.is_some() && !this.busy {
                        this.generate(cx);
                    }
                }
                cx.notify();
            }))
        }));
        let psql_ready = self.runtimes.iter().any(|r| r.id == "psql" && r.available);
        let mut c2 = card("표준 개발환경 파일 생성 (.devcontainer · Compose · .env.example · seed.sql)", cx).child(ver_row).child(
            ui::row()
                .flex_wrap()
                .child(Button::new("devenv-gen").small().primary().label(if self.busy { "생성 중" } else { "개발환경 구성 생성" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate(cx))))
                .children(psql_ready.then(|| Button::new("devenv-pg-verify").small().label("PostgreSQL 스키마+시드 드라이런 검증").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.verify_postgres_ddl_seed(cx)))))
                .children(self.bundle.is_some().then(|| Button::new("devenv-export").small().label("폴더에 내보내기").disabled(self.busy || stale).on_click(cx.listener(|this, _, window, cx| this.export(window, cx))))),
        );
        // 드라이런은 PostgreSQL만 본다. 기존 시스템이 다른 DB면 그 사실을 함께 알린다(설계 원본의 분석 값이 있으면 위 '다른 점'이 이미 알린다)
        if let Some(rep) = self.latest_analysis.as_ref().filter(|_| notes.is_empty()) {
            let other: Vec<String> = legacy_db_engines(&rep.as_is).into_iter().filter(|e| !e.eq_ignore_ascii_case("PostgreSQL")).collect();
            if !other.is_empty() {
                c2 = c2.child(div().text_xs().text_color(danger).child(format!("기존 시스템의 DB는 {}입니다. 이 드라이런은 새 설계의 PostgreSQL 스키마만 확인하며, 기존 DB와의 호환이나 데이터 이관은 보지 않습니다.", other.join(", "))));
            }
        }
        if self.loaded && !psql_ready {
            c2 = c2.child(note("PostgreSQL CLI(psql)가 없어 스키마+시드 드라이런은 할 수 없습니다.", cx));
        }
        if let Some(p) = &self.pending_export {
            c2 = c2.child(
                export_question(p, cx).child(
                    ui::row()
                        .flex_wrap()
                        .child(Button::new("devenv-export-replace").small().danger().label("덮어쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::Overwrite), cx))))
                        .child(Button::new("devenv-export-side").small().label("옆에 .new로 쓰기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(Some(WriteMode::SideBySide), cx))))
                        .child(Button::new("devenv-export-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| this.resolve_export(None, cx)))),
                ),
            );
        }
        if let Some(b) = &self.bundle {
            if stale {
                c2 = c2.child(div().text_sm().text_color(danger).child(format!(
                    "설계 기준을 바꿨지만 아래 파일은 {} 기준입니다. {}",
                    self.bundle_version.as_deref().map(|v| version_label(v, self.status.as_ref())).unwrap_or_default(),
                    if self.busy { "다시 만드는 중입니다…" } else { "[개발환경 구성 생성]으로 다시 만드십시오." }
                )));
            }
            let tab_row = h_flex().gap_1().flex_wrap().children(b.files.iter().enumerate().map(|(ix, f)| {
                Button::new(("devenv-tab", ix)).xsmall().label(f.path.clone()).selected(self.tab == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = ix;
                    cx.notify();
                }))
            }));
            let content = b.files.get(self.tab).map(|f| f.content.as_str()).unwrap_or("");
            c2 = c2.child(tab_row).child(div().id("devenv-preview").max_h(px(320.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(content.lines().take(140).map(|l| div().text_xs().child(if l.is_empty() { " ".into() } else { l.to_string() }))));
        }
        page = page.child(c2);

        // 카드 3: 빠른 환경 점검 명령 실행
        let linked = local_settings::load().code_workspace_for(&self.api.server, &self.slug);
        let linked_label = linked.as_ref().map(|p| format!("연결된 코드 폴더: {}", p.display())).unwrap_or_else(|| "연결된 로컬 코드 폴더가 없습니다. 오른쪽 [코드 폴더 고르기]로 폴더를 고르십시오.".into());
        let mut c3 = card("로컬 작업 폴더 환경 점검 명령 실행", cx)
            .child(h_flex().gap_2().items_center().justify_between().child(div().text_xs().text_color(muted).child(linked_label)).child(Button::new("devenv-pick-code").xsmall().label("코드 폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_code_folder(window, cx)))))
            .child(h_flex().gap_2().items_end().child(div().flex_1().child(field("점검 명령", Input::new(&self.sandbox_cmd), cx))).child(Button::new("devenv-run").small().label("실행").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_sandbox_check(cx)))));
        if !self.sandbox_out.is_empty() {
            c3 = c3.child(div().id("devenv-out").max_h(px(200.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).children(self.sandbox_out.lines().map(|l| div().text_xs().child(l.to_string()))));
        }
        page.child(c3)
    }
}

#[cfg(test)]
mod tests {
    use feedev_core::design::{
        analyze::AsIsReport,
        infra::{AwsBucketSnapshot, AwsQueueSnapshot, InfraAuditFinding, InfraAuditReport, InfraBundle, InfraDatastore, InfraService, InfraSpec, LocalAwsBundle, LocalAwsInspectorSnapshot, LocalAwsResource, OpsCoverage},
        spec::SpecFile,
    };
    use serde_json::json;

    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use feedev_core::DesignStatus;

    use super::{
        CHANGED_WHILE_ASKING, EXPORT_ALL_LABEL, Mark, MigrationPlan, PlanItem, PlanSection, PrFlow, PrOutcome, PrRefusal, RESEND_LABEL, already_submitted, bundle_basis, code_repo_known, code_repos_of, complete_runtimes, coverage_counts,
        coverage_mark, coverage_note, coverage_parts, datastore_chip_label, datastore_label, deploy_load_hint, design_missing_hint, docker_up_problem, engine_change_warning, engine_changes, foreign_resources, has_legacy_values,
        hidden_sections_note, last_pr_outdated, legacy_db_engines, legacy_stack, local_smoke_label, migration_plan, no_code_repo_message, no_repo_guidance, pr_block_text, parse_plan, pick_repo, plan_export, pr_block_reason, pr_branch, pr_confirm_of, pr_files,
        pr_outcome, pr_refusal, pr_refusal_next, pr_result_text, pr_web_url, readiness_marks, readiness_next_step, repo_line, repo_warning, service_label, sorted_findings, submission_line, version_label,
    };
    use super::{Outdated, REFLECTED_NEXT, basis_gap_note, basis_switch_label, confirm_content_hash, default_basis, history_chip, last_pr_outdated_why, notice_after_failure, reflected, same_content_note, with_reflected};
    use super::{PR_CARD_NOTE, fix_then_rebuild};
    use super::{DOCKER_FOLDER_NOTE, docker_command, docker_folder, docker_localstack_job, pick_docker_folder};
    use feedev_core::{InfraReadiness, InfraSubmission, ProjectRepo, SubmitInfraPr};
    use feedev_core::design::devenv::{DevEnvBundle, RuntimeTool};

    #[test]
    fn db_change_is_told_without_awkward_particles_and_docker_waits_for_fresh_files() {
        // 엔진 이름 뒤에 조사를 붙이지 않는다('Oracle를', 'PostgreSQL 16와' 같은 말이 나오지 않게)
        let w = engine_change_warning("Oracle", "PostgreSQL 16");
        assert_eq!(w, "기존 시스템의 DB(Oracle)와 제안된 DB(PostgreSQL 16)가 다릅니다. [설계 검토]에서 목표 DB와 이관 방법을 확인하십시오.");
        // 보이는 파일과 다른 설계 기준이면 Docker LocalStack을 시작하지 않는다(내보내기·적용과 같은 규칙)
        assert!(docker_up_problem(false, false).unwrap().contains("[IaC 생성 및 보안 감사]"));
        assert!(docker_up_problem(true, true).unwrap().contains("다시 만든 뒤"));
        assert_eq!(docker_up_problem(true, false), None);
    }

    #[test]
    fn docker_localstack_files_stay_out_of_the_code_folder_and_stopping_writes_nothing() {
        use crate::code_runner::{VerifyOutcome, WriteMode};
        use std::{cell::RefCell, path::PathBuf};
        // Docker 실행 파일은 이 컴퓨터의 앱 데이터 아래 프로젝트별 폴더에 둔다(구현 코드 폴더가 아니다)
        let app = crate::local_server::app_dir();
        assert_eq!(docker_folder("order-api"), app.join("local-aws").join("order-api"));
        assert_eq!(docker_folder("../x"), app.join("local-aws").join("x"));
        assert!(DOCKER_FOLDER_NOTE.contains("구현 코드 폴더에는 쓰지 않습니다") && DOCKER_FOLDER_NOTE.contains("[개발 코드 저장소에 PR로 올리기]"));
        let dir = std::env::temp_dir().join(format!("feedev-docker-ls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 구현 코드 폴더(Git 저장소, 앞 구현이 끝난 깨끗한 상태)
        let code = dir.join("code");
        std::fs::create_dir_all(&code).unwrap();
        let init = "git init -q -b main && echo a > README.md && git add -A && git -c user.name=시험 -c user.email=t@example.com commit -q -m init";
        assert!(std::process::Command::new("/bin/sh").args(["-c", init]).current_dir(&code).status().unwrap().success());
        let docker = dir.join("app/local-aws/order");
        let compose = docker.join("infra/local-aws/docker-compose.local-aws.yml");
        let file = |path: &str, content: &str| SpecFile { path: path.into(), content: content.into() };
        let files = vec![file("infra/local-aws/docker-compose.local-aws.yml", "services: {}\n"), file("infra/local-aws/init-aws.sh", "#!/bin/sh\n")];
        let ran: RefCell<Vec<(PathBuf, String)>> = RefCell::new(Vec::new());
        let run = |at: &std::path::Path, cmd: &str| {
            ran.borrow_mut().push((at.to_path_buf(), cmd.to_string()));
            VerifyOutcome { passed: true, exit_code: Some(0), duration_ms: 1, summary: "끝남".into(), output_tail: String::new() }
        };
        // 시작: Docker 폴더에 파일을 쓰고 그 폴더에서 띄운다
        let (wrote, out) = docker_localstack_job(&docker, &files, true, WriteMode::Overwrite, &run).unwrap();
        assert!(out.passed && wrote.as_deref().is_some_and(|w| w.contains("새로 쓴 파일 2개")), "{wrote:?}");
        assert!(compose.is_file() && docker.join("infra/local-aws/init-aws.sh").is_file());
        assert_eq!(ran.borrow().last().cloned(), Some((docker.clone(), "docker compose -p local-aws -f infra/local-aws/docker-compose.local-aws.yml up -d".to_string())));
        // 구현 코드 폴더에는 아무것도 남지 않아 다음 [AI 구현+검증]이 시작 전 확인에서 멈추지 않는다
        assert!(!code.join("infra").exists());
        assert!(crate::code_runner::preflight(&code).is_ok());
        // 중지: 묻지 않고 파일을 쓰지 않는다. 구성 파일이 있으면 그것으로 끈다(있는 파일도 고치지 않는다)
        std::fs::write(&compose, "사람이 고친 구성\n").unwrap();
        let (wrote, _) = docker_localstack_job(&docker, &[], false, WriteMode::SkipExisting, &run).unwrap();
        assert!(wrote.is_none());
        assert_eq!(std::fs::read_to_string(&compose).unwrap(), "사람이 고친 구성\n");
        assert_eq!(ran.borrow().last().cloned(), Some((docker.clone(), "docker compose -p local-aws -f infra/local-aws/docker-compose.local-aws.yml down -v".to_string())));
        // 구성 파일이 없으면 다시 쓰지 않고 compose 프로젝트 이름으로 끈다(예전에 다른 폴더에서 띄운 것도 같은 이름이다)
        std::fs::remove_dir_all(dir.join("app")).unwrap();
        let (wrote, _) = docker_localstack_job(&docker, &files, false, WriteMode::SkipExisting, &run).unwrap();
        assert!(wrote.is_none() && !docker.exists() && !dir.join("app").exists());
        let (at, cmd) = ran.borrow().last().cloned().unwrap();
        assert!(cmd == "docker compose -p local-aws down -v" && at.is_dir() && !at.starts_with(&dir), "{at:?} {cmd}");
        assert_eq!(docker_command(false, false), "docker compose -p local-aws down -v");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// [Docker LocalStack 시작]이 쓸 폴더는 이 컴퓨터 설정에 이 프로젝트의 구현 코드 폴더가 있어도 앱 데이터의 Docker 폴더다(코드 폴더 아래가 아니다)
    #[test]
    fn docker_localstack_picks_the_app_data_folder_even_when_the_project_has_a_code_folder() {
        use crate::local_settings::LocalSettings;
        let server = "http://127.0.0.1:4320/";
        let root = std::env::temp_dir().join(format!("feedev-docker-pick-{}", std::process::id()));
        let (app, code, design) = (root.join("app"), root.join("code"), root.join("design"));
        let mut settings = LocalSettings::default();
        settings.set_code_workspace(server, "order", Some(code.display().to_string()));
        settings.set_workspace(server, "order", Some(design.display().to_string()));
        let picked = pick_docker_folder(&settings, server, "order", &app).unwrap();
        assert_eq!(picked, app.join("local-aws").join("order"));
        assert!(!picked.starts_with(&code) && !picked.starts_with(&design), "{picked:?}");
        // 화면이 쓰는 앱 데이터 폴더로도 같다(중지가 쓰는 폴더와 같다)
        assert_eq!(pick_docker_folder(&settings, server, "order", &crate::local_server::app_dir()).unwrap(), docker_folder("order"));
        // 앱 데이터 폴더가 이 프로젝트의 코드 폴더 안이면 Docker 폴더도 그 안이 되므로 고르지 않는다
        let err = pick_docker_folder(&settings, server, "order", &code.join("feedev-data")).unwrap_err();
        assert!(err.contains(&format!("구현 코드 폴더({}) 안에 있습니다", code.display())) && err.ends_with("구현 코드 폴더를 다시 고르십시오."), "{err}");
        let err = pick_docker_folder(&settings, server, "order", &design.join("feedev-data")).unwrap_err();
        assert!(err.contains(&format!("설계 작업 폴더({}) 안에 있습니다", design.display())), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn tools_outside_the_app_path_are_found_where_they_are_usually_installed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("feedev-runtimes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script("mvn", "echo 'Apache Maven 3.9.9 (시험용)'");
        // gradle 은 빈 줄과 줄긋기로 시작한다
        script("gradle", "echo ''; echo '------------------------------------------------------------'; echo 'Gradle 8.10'");
        script("java", "echo 'openjdk 21'");
        let tool = |id: &str, available: bool| RuntimeTool { id: id.into(), label: id.into(), available, version: if available { "있음".into() } else { String::new() } };
        let tools = complete_runtimes(vec![tool("mvn", false), tool("gradle", false), tool("java", false), tool("git", true), tool("nope", false)], std::slice::from_ref(&dir));
        let by = |id: &str| tools.iter().find(|t| t.id == id).unwrap().clone();
        assert!(by("mvn").available && by("mvn").version == "Apache Maven 3.9.9 (시험용)", "{:?}", by("mvn"));
        assert_eq!(by("gradle").version, "Gradle 8.10");
        // java 는 코어가 JDK 유무를 따로 본다(macOS 설치 창). 이미 찾은 것과 코어 목록에 없는 것은 그대로 둔다
        assert!(!by("java").available);
        assert_eq!(by("git").version, "있음");
        assert!(!by("nope").available);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn status(source: &str, has_design: bool) -> DesignStatus {
        DesignStatus { source: source.into(), can_work: true, folder: None, design_repo: None, has_design, same_as: None, versions: vec![], show_work: false, can_init: false }
    }

    fn spec(services: Vec<InfraService>, datastores: Vec<InfraDatastore>) -> InfraSpec {
        InfraSpec { project_slug: "order".into(), cloud: "aws".into(), region: "ap-northeast-2".into(), services, datastores, status: String::new(), basis: String::new(), ask: String::new() }
    }

    #[test]
    fn legacy_stack_and_db_engines_come_from_the_analysis() {
        let mut rep = AsIsReport { frameworks: vec!["Spring Boot".into()], integrations: vec!["MariaDB".into(), "이메일/SMTP/SES".into()], ..Default::default() };
        rep.languages.insert("Java/Kotlin".into(), 11);
        rep.languages.insert("SQL".into(), 1);
        rep.languages.insert("HTML/Template".into(), 4);
        assert_eq!(legacy_db_engines(&rep), vec!["MariaDB".to_string()]);
        assert_eq!(legacy_stack(&rep), vec!["Spring Boot".to_string(), "Java/Kotlin".into(), "HTML/Template".into(), "MariaDB".into()]);
        assert_eq!(datastore_label("postgres"), "PostgreSQL");
        assert_eq!(datastore_label("s3"), "파일 저장소(S3)");
    }

    #[test]
    fn proposed_stack_is_shown_next_to_the_legacy_one() {
        let api = InfraService { id: "api".into(), name: "주문 API".into(), runtime: "node:24-alpine".into(), port: 8080, runtime_status: "제안".into(), legacy_runtime: "Spring Boot 2.3.12.RELEASE · Java 1.8".into(), ..Default::default() };
        assert_eq!(service_label(&api), "api · node:24-alpine(제안) · 포트 8080 · 기존 Spring Boot 2.3.12.RELEASE · Java 1.8");
        let fixed = InfraService { id: "web".into(), runtime: "nginx:1.27".into(), port: 80, ..Default::default() };
        assert_eq!(service_label(&fixed), "web · nginx:1.27 · 포트 80");
        let db = InfraDatastore { id: "main-db".into(), kind: "postgres".into(), engine: "PostgreSQL 16".into(), kind_status: "제안".into(), legacy_engine: "MariaDB".into(), ..Default::default() };
        assert_eq!(datastore_chip_label(&db), "main-db · PostgreSQL 16(제안) · 기존 MariaDB");
        // 예전 묶음(엔진 이름이 없음)은 종류로 이름을 붙인다
        assert_eq!(datastore_chip_label(&InfraDatastore { id: "files".into(), kind: "s3".into(), ..Default::default() }), "files · 파일 저장소(S3)");

        let with_legacy = spec(vec![api], vec![db.clone()]);
        assert!(has_legacy_values(&with_legacy));
        assert_eq!(engine_changes(&with_legacy), vec![("MariaDB".to_string(), "PostgreSQL 16".to_string())]);
        // 같은 엔진이면 바뀌는 것으로 보지 않는다
        let same = spec(vec![], vec![InfraDatastore { legacy_engine: "PostgreSQL".into(), ..db }]);
        assert!(engine_changes(&same).is_empty());
        // 분석 값이 없는 예전 설계 원본이면 데스크톱이 분석으로 짐작한다
        assert!(!has_legacy_values(&spec(vec![], vec![InfraDatastore { id: "x".into(), kind: "postgres".into(), ..Default::default() }])));
    }

    #[test]
    fn ops_coverage_is_counted_and_findings_come_most_urgent_first() {
        let item = |status: &str, name: &str| OpsCoverage { kind: "메일".into(), name: name.into(), location: "src/main/resources/application.properties:4".into(), status: status.into(), target: String::new(), note: String::new() };
        let list = vec![item("빠짐", "메일 발송"), item("확인 필요", "환경 변수 5개"), item("대응", "주문 DB"), item("빠짐", "예약 작업")];
        assert_eq!(coverage_counts(&list), [2, 1, 1]);
        let mut covered = item("대응", "메일 발송");
        covered.target = "SES 발신자 order-local-mail".into();
        covered.note = "발신 주소 확인".into();
        // 대응 리소스는 따로 떼어 '→' 뒤에 굵게 보인다
        assert_eq!(
            coverage_parts(&covered),
            ("[메일] 메일 발송".to_string(), "SES 발신자 order-local-mail".to_string(), " · 발신 주소 확인 (src/main/resources/application.properties:4)".to_string())
        );
        assert_eq!(coverage_parts(&item("빠짐", "예약 작업")).1, "");
        assert_eq!((coverage_mark("빠짐"), coverage_mark("확인 필요"), coverage_mark("대응"), coverage_mark("?")), (Mark::Bad, Mark::Warn, Mark::Good, Mark::Plain));
        let f = |sev: &str, rule: &str| InfraAuditFinding { severity: sev.into(), rule: rule.into(), target: "api".into(), message: "m".into() };
        let findings = vec![f("P2", "IAC-STACK-01"), f("P1", "IAC-OPS-01"), f("P0", "IAC-SEC-01")];
        let rules: Vec<&str> = sorted_findings(&findings).iter().map(|x| x.rule.as_str()).collect();
        assert_eq!(rules, vec!["IAC-SEC-01", "IAC-OPS-01", "IAC-STACK-01"]);
    }

    #[test]
    fn files_say_which_design_they_were_made_from() {
        let mut st = status("folder", true);
        st.versions = vec![serde_json::from_value(json!({ "id": "v0.2", "treeHash": "1d3284f8aa00" })).unwrap()];
        // 서버가 묶음에 적어 준 기준과 내용 값
        assert_eq!(bundle_basis("v0.2", "1d3284f8ffffffff", Some("work"), Some(&st)), "이 파일은 v0.2에서 만듦(1d3284f8)");
        assert_eq!(bundle_basis("work", "abcdef0123", None, Some(&st)), "이 파일은 작업본에서 만듦(abcdef01)");
        // 예전 서버: 고른 기준과 버전의 내용 값으로 적는다
        assert_eq!(bundle_basis("", "", Some("v0.2"), Some(&st)), "이 파일은 v0.2에서 만듦(1d3284f8)");
        assert_eq!(bundle_basis("", "", Some("work"), None), "이 파일은 작업본에서 만듦");
    }

    #[test]
    fn resources_of_other_projects_are_noticed() {
        let bundle = LocalAwsBundle {
            resources: vec![LocalAwsResource { service: "s3".into(), name: "order-local-assets".into(), description: String::new(), config: Default::default() }],
            ..Default::default()
        };
        let insp = LocalAwsInspectorSnapshot {
            buckets: vec![AwsBucketSnapshot { name: "order-local-assets".into(), ..Default::default() }, AwsBucketSnapshot { name: "billing-local-assets".into(), ..Default::default() }],
            queues: vec![AwsQueueSnapshot { name: "order-local-jobs".into(), ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(foreign_resources(&bundle, &insp, "order"), vec!["billing-local-assets".to_string()]);
        // 이름 바탕이 비면 묶음에 없는 것은 모두 남의 것으로 본다
        assert_eq!(foreign_resources(&bundle, &insp, "").len(), 2);
    }

    #[test]
    fn missing_design_points_to_the_analysis_screen() {
        assert!(design_missing_hint(None, true).is_none());
        assert!(design_missing_hint(Some(&status("none", false)), true).unwrap().contains("설계 작업 폴더를 정하십시오"));
        assert!(design_missing_hint(Some(&status("none", false)), false).unwrap().contains("관리자에게"));
        assert!(design_missing_hint(Some(&status("folder", false)), true).unwrap().contains("초안"));
        assert!(design_missing_hint(Some(&status("folder", true)), true).is_none());
    }

    #[test]
    fn work_copy_is_named_by_where_it_lives() {
        assert_eq!(version_label("work", Some(&status("folder", true))), "작업본");
        assert_eq!(version_label("work", None), "작업본");
        assert_eq!(version_label("work", Some(&status("git", true))), "서버 사본(design/)");
        let mut git = status("git", true);
        git.design_repo = Some(
            serde_json::from_value(json!({
                "id": "r1", "connectionId": "c1", "connectionLabel": "GitHub", "hostName": "github.com", "role": "design", "path": "acme/order-design",
                "branch": "main", "subdir": "", "webUrl": "", "state": "ready", "error": "", "headCommit": "c260e10abcdef", "headSubject": "초안"
            }))
            .unwrap(),
        );
        assert_eq!(version_label("work", Some(&git)), "서버 사본(main@c260e10)");
        assert_eq!(version_label("v0.2", Some(&git)), "v0.2");
    }

    #[test]
    fn exports_write_at_once_when_nothing_would_be_replaced() {
        let dir = std::env::temp_dir().join(format!("feedev-infra-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files = vec![SpecFile { path: "infra/local-aws/provision.sh".into(), content: "echo hi".into() }];
        match plan_export(dir.clone(), files.clone(), "로컬 AWS 파일") {
            Ok(Ok(msg)) => assert!(msg.contains("새로 쓴 파일 1개"), "{msg}"),
            _ => panic!("같은 이름 파일이 없으면 바로 쓴다"),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(std::fs::metadata(dir.join("infra/local-aws/provision.sh")).unwrap().permissions().mode() & 0o111, 0, "스크립트는 바로 돌릴 수 있다");
        }
        // 같은 이름이 있으면 쓰지 않고 묻는다
        match plan_export(dir.clone(), files, "로컬 AWS 파일") {
            Ok(Err(pending)) => assert_eq!(pending.plan.existing, vec!["infra/local-aws/provision.sh".to_string()]),
            _ => panic!("같은 이름 파일이 있으면 묻는다"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 배포 준비: 인프라 PR · 요약 · 이관 계획 -------------------------------------

    fn spec_file(path: &str, content: &str) -> SpecFile {
        SpecFile { path: path.into(), content: content.into() }
    }

    fn bundle_with(files: Vec<SpecFile>, local: &[&str]) -> InfraBundle {
        InfraBundle {
            spec: spec(vec![], vec![]),
            files,
            audit: InfraAuditReport { passed: true, summary: String::new(), findings: vec![] },
            local_aws: LocalAwsBundle { files: local.iter().map(|p| spec_file(p, "")).collect(), ..Default::default() },
            ops_coverage: vec![],
            version: "v0.2".into(),
            tree_hash: "1d3284f8aa00".into(),
        }
    }

    fn devenv_with(paths: &[&str]) -> DevEnvBundle {
        DevEnvBundle { project: "order".into(), files: paths.iter().map(|p| spec_file(p, "")).collect(), runtimes: vec![], notes: vec![] }
    }

    fn repo(id: &str, role: &str, path: &str) -> ProjectRepo {
        serde_json::from_value(json!({
            "id": id, "connectionId": "c1", "connectionLabel": "GitHub", "hostName": "github.com", "role": role, "path": path,
            "branch": "main", "subdir": "", "webUrl": "", "state": "ready", "error": "", "headCommit": "", "headSubject": ""
        }))
        .unwrap()
    }

    fn opened(version: &str, hash: &str) -> InfraSubmission {
        InfraSubmission {
            version: version.into(),
            tree_hash: hash.into(),
            repo_name: "acme/order-api".into(),
            branch: format!("feedev/infra-{version}"),
            commit: "abc1234def5678".into(),
            change_url: "https://github.com/acme/order-api/pull/12".into(),
            change_number: "12".into(),
            submitted_by: "김개발".into(),
            ..Default::default()
        }
    }

    #[test]
    fn newly_covered_dependencies_are_counted_in_the_note() {
        let note = coverage_note([0, 1, 3]);
        assert!(note.starts_with("대응 3건은 새 인프라 리소스가 맡습니다('→' 뒤가 그 리소스 이름)."), "{note}");
        assert!(note.contains("확인 필요 1건") && note.ends_with("빠진 것은 없습니다."), "{note}");
        let gap = coverage_note([2, 0, 0]);
        assert!(!gap.contains("대응") && gap.contains("빠진 2건은 설계 원본의 인프라에 리소스를 더하거나"), "{gap}");
        // 예전 안내('대응 리소스는 자동으로 만들지 않습니다')처럼 생성기의 동작을 단정하지 않는다
        assert!(!coverage_note([1, 1, 1]).contains("자동으로 만들지 않습니다"));
    }

    #[test]
    fn the_pr_carries_infra_dockerfile_and_compose_files() {
        let b = bundle_with(
            vec![
                spec_file("infra/terraform/main.tf", ""),
                spec_file("infra/k8s/deployment.yaml", ""),
                spec_file("docker-compose.yml", ""),
                spec_file("Dockerfile", ""),
                spec_file("infra/migration/README.md", ""),
                spec_file("docs/notes.md", ""),
            ],
            &["infra/local-aws/docker-compose.local-aws.yml", "infra/local-aws/provision.sh", "infra/terraform/main.tf"],
        );
        let dev = devenv_with(&[".devcontainer/devcontainer.json", "docker-compose.dev.yml", ".env.example", "scripts/seed.sql"]);
        assert_eq!(
            pr_files(&b, Some(&dev)),
            [
                "infra/terraform/main.tf",
                "infra/k8s/deployment.yaml",
                "docker-compose.yml",
                "Dockerfile",
                "infra/migration/README.md",
                "infra/local-aws/docker-compose.local-aws.yml",
                "infra/local-aws/provision.sh",
                "docker-compose.dev.yml"
            ]
        );
        // 개발환경 묶음을 받지 못하면 그 compose 만 빠진다
        assert!(!pr_files(&b, None).contains(&"docker-compose.dev.yml".to_string()));
        assert_eq!((pr_branch("v0.2"), pr_branch(""), pr_branch(" work ")), ("feedev/infra-v0.2".to_string(), "feedev/infra-work".to_string(), "feedev/infra-work".to_string()));

        // 서버와 같은 규칙(feedev_core::design::infra_pr_path)으로 고른다: 하위 폴더의 Dockerfile·compose 는 올라가지 않고, 개발환경 묶음의 infra/ 파일은 올라간다
        let odd = bundle_with(vec![spec_file("services/api/Dockerfile", ""), spec_file("deploy/docker-compose.yml", ""), spec_file("Dockerfile.dev", ""), spec_file("Dockerfile", "")], &["infra/local-aws/init-aws.sh"]);
        let odd_dev = devenv_with(&[".devcontainer/docker-compose.yml", "infra/devenv/postgres-init.sql", "docker-compose.dev.yml"]);
        let listed = pr_files(&odd, Some(&odd_dev));
        assert_eq!(listed, ["Dockerfile", "infra/local-aws/init-aws.sh", "infra/devenv/postgres-init.sql", "docker-compose.dev.yml"]);
        let all: Vec<&str> = odd.files.iter().chain(&odd.local_aws.files).chain(&odd_dev.files).map(|f| f.path.as_str()).collect();
        let server_rule: Vec<&str> = all.into_iter().filter(|p| feedev_core::design::infra_pr_path(p)).collect();
        assert_eq!(listed, server_rule, "확인 창 목록은 서버가 올리는 파일과 같다");
    }

    #[test]
    fn the_pr_button_says_why_it_is_off() {
        // 서버가 막을 때와 같은 문구다(메뉴 이름은 왼쪽 메뉴를 따른다)
        let repos_menu = crate::app::menu_label("repos");
        assert_eq!(no_code_repo_message(), format!("인프라를 올릴 개발 코드 저장소가 없습니다. [{repos_menu}]에서 쓰임을 개발 코드로 연결하십시오"));
        if repos_menu == "저장소" {
            assert_eq!(no_code_repo_message(), "인프라를 올릴 개발 코드 저장소가 없습니다. [저장소]에서 쓰임을 개발 코드로 연결하십시오");
        }
        assert!(pr_block_reason(false, Some(true), true, false).unwrap().contains("설계 작업 권한"));
        assert_eq!(pr_block_reason(true, Some(false), true, false), Some(no_code_repo_message()));
        assert!(pr_block_reason(true, Some(true), false, false).unwrap().starts_with("먼저 [IaC 생성 및 보안 감사]"));
        assert!(pr_block_reason(true, Some(true), true, true).unwrap().contains("다시 만든 뒤 올리십시오"));
        assert_eq!(pr_block_reason(true, Some(true), true, false), None);
        // 저장소를 볼 권한이 없어 모르면 막지 않는다(서버가 없으면 409로 알린다)
        assert_eq!(pr_block_reason(true, None, true, false), None);
        // 단추 아래 글: 저장소가 없어 막혔으면 연결할 수 있는 사람인지에 맞춰 적고, 권한이 없어 막힌 까닭은 덮지 않는다
        let no_repo = pr_block_reason(true, Some(false), true, false).unwrap();
        assert_eq!(pr_block_text(&no_repo, true, Some(false), true), (no_code_repo_message(), true));
        assert_eq!(pr_block_text(&no_repo, true, Some(false), false), (no_repo_guidance(false), true));
        let no_work = pr_block_reason(false, Some(false), true, false).unwrap();
        assert_eq!(pr_block_text(&no_work, false, Some(false), false), (no_work.clone(), false), "설계 작업 권한이 먼저다");
        let stale = pr_block_reason(true, Some(true), true, true).unwrap();
        assert_eq!(pr_block_text(&stale, true, Some(true), false), (stale.clone(), false));

        let ready = InfraReadiness { code_repo_ready: true, ..Default::default() };
        let none: Vec<ProjectRepo> = vec![];
        assert_eq!(code_repo_known(Some(none.as_slice()), Some(&ready)), Some(false), "목록을 알면 목록으로 본다");
        assert_eq!(code_repo_known(None, Some(&ready)), Some(true));
        assert_eq!(code_repo_known(None, None), None);
    }

    #[test]
    fn the_target_is_a_code_repository() {
        let repos = code_repos_of(vec![repo("r-design", "design", "acme/order-design"), repo("r-code", "code", "acme/order-api"), repo("r-asis", "as-is", "acme/legacy"), repo("r-code2", "code", "acme/order-web")]);
        assert_eq!(repos.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r-code", "r-code2"]);
        assert_eq!(pick_repo(&repos, None).as_deref(), Some("r-code"));
        assert_eq!(pick_repo(&repos, Some("r-code2")).as_deref(), Some("r-code2"));
        assert_eq!(pick_repo(&repos, Some("r-gone")).as_deref(), Some("r-code"), "고른 저장소가 빠졌으면 첫 저장소");
        assert_eq!(pick_repo(&[], Some("r-code")), None);
        assert_eq!(repo_line(&repos[0]), "acme/order-api · 기준 가지 main (github.com)");
        // 서버가 받아 오지 못한 저장소는 올리기 전에 알린다(같은 연결로 올리므로)
        assert_eq!(repo_warning(&repos[0]), None);
        let mut broken = repos[0].clone();
        broken.state = "error".into();
        broken.error = "토큰이 만료되었습니다".into();
        let w = repo_warning(&broken).unwrap();
        assert!(w.contains("(토큰이 만료되었습니다)") && w.contains(&format!("[{}]", crate::app::menu_label("repos"))), "{w}");
        broken.error = String::new();
        assert!(repo_warning(&broken).unwrap().starts_with("대상 저장소를 서버가 받아 오지 못한 상태입니다. "));
    }

    #[test]
    fn the_confirm_box_lists_what_goes_up_and_warns_first() {
        let mut b = bundle_with(vec![spec_file("infra/terraform/main.tf", ""), spec_file("Dockerfile", "")], &["infra/local-aws/provision.sh"]);
        b.audit.findings.push(InfraAuditFinding { severity: "P0".into(), rule: "IAC-SEC-01".into(), target: "main-db".into(), message: "공개 DB".into() });
        b.ops_coverage.push(OpsCoverage { kind: "예약 작업".into(), name: "nightlyExport".into(), status: "빠짐".into(), ..Default::default() });
        let dev = devenv_with(&["docker-compose.dev.yml"]);
        let p = pr_confirm_of(&b, "v0.2", Some(&dev));
        assert_eq!((p.version.as_str(), p.tree_hash.as_str(), p.branch.as_str()), ("v0.2", "1d3284f8aa00", "feedev/infra-v0.2"));
        assert_eq!(p.files, ["infra/terraform/main.tf", "Dockerfile", "infra/local-aws/provision.sh", "docker-compose.dev.yml"]);
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
        assert!(p.warnings[0].contains("보안 차단(P0) 1건") && p.warnings[1].contains("1건"), "{:?}", p.warnings);
        // 막지는 않는다: 깨끗한 묶음이면 알릴 것이 없다
        let clean = pr_confirm_of(&bundle_with(vec![spec_file("Dockerfile", "")], &[]), "v0.3", Some(&dev));
        assert!(clean.warnings.is_empty() && clean.branch == "feedev/infra-v0.3", "{:?}", clean.warnings);
        // 작업본을 기준으로 올리면 버전을 고르라고 권한다. 개발환경 묶음을 못 받았으면 그 사실도 알린다
        let work = pr_confirm_of(&bundle_with(vec![], &[]), "work", None);
        assert_eq!(work.branch, "feedev/infra-work");
        assert!(work.warnings[0].starts_with("기준이 작업본") && work.warnings[1].contains("개발환경"), "{:?}", work.warnings);
    }

    #[test]
    fn the_pr_flow_goes_from_the_confirm_box_to_the_result_and_retries_the_same_request() {
        let mut flow = PrFlow::default();
        // 막는 까닭이 있으면 확인 창을 준비하지 않고 까닭만 보인다(다시 만들기 단추 없이)
        assert!(!flow.begin_ask(Some(no_code_repo_message())));
        assert_eq!((flow.error.clone(), flow.busy), (Some((no_code_repo_message(), PrRefusal::Blocked)), None));

        let confirm = pr_confirm_of(&bundle_with(vec![spec_file("infra/terraform/main.tf", "")], &[]), "v0.2", Some(&devenv_with(&["docker-compose.dev.yml"])));
        assert!(flow.begin_ask(None));
        assert_eq!((flow.busy, flow.error.is_none(), flow.confirm.is_none()), (Some("확인 창을 준비하는 중…"), true, true));
        // 준비하는 사이 파일을 다시 만들었으면 창을 띄우지 않는다
        flow.asked(confirm.clone(), false, false);
        assert_eq!((flow.busy, flow.confirm.is_none(), flow.error.clone()), (None, true, Some((CHANGED_WHILE_ASKING.to_string(), PrRefusal::Blocked))));
        // 받아 보니 개발 코드 저장소가 없다
        flow.begin_ask(None);
        flow.asked(confirm.clone(), true, true);
        assert_eq!(flow.error, Some((no_code_repo_message(), PrRefusal::NoCodeRepo)));
        // 확인 창: 보인 기준·내용 해시와 고른 저장소로 보낸다
        flow.begin_ask(None);
        flow.asked(confirm.clone(), false, true);
        assert_eq!(flow.confirm.as_ref(), Some(&confirm));
        flow.repo = Some("r-code".into());
        let body = flow.confirm_request().expect("확인 창이 있으면 보낼 요청");
        assert_eq!(body, SubmitInfraPr { version: "v0.2".into(), repo_id: "r-code".into(), tree_hash: "1d3284f8aa00".into() });
        assert!(flow.confirm.is_none() && flow.confirm_request().is_none(), "한 번 누르면 창이 닫힌다");

        // 가지만 올라갔다: 결과는 오류 색, [PR만 다시 만들기]는 같은 요청을 다시 보낸다
        flow.begin_send(&body);
        assert_eq!(flow.busy, Some("올리는 중…"));
        let partial = InfraSubmission { change_url: String::new(), change_number: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), ..opened("v0.2", "1d3284f8aa00") };
        assert_eq!(flow.sent(Ok(partial)), Some(true));
        assert_eq!((flow.busy, flow.request.as_ref()), (None, Some(&body)));
        flow.begin_send(&flow.request.clone().unwrap());
        assert_eq!(flow.sent(Ok(opened("v0.2", "1d3284f8aa00"))), Some(false));
        assert_eq!(flow.result.as_ref().map(pr_outcome), Some(PrOutcome::Opened));

        // 서버가 막았다: 파일이 그 사이 바뀌었으면 [IaC 다시 만들기]를 함께 둔다. 저장소가 없어서면 두지 않는다
        flow.begin_send(&body);
        assert_eq!(flow.sent(Err("화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오".into())), None);
        assert_eq!(flow.error, Some(("화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오".to_string(), PrRefusal::Changed)));
        flow.begin_send(&body);
        flow.sent(Err(no_code_repo_message()));
        assert_eq!(flow.error.as_ref().map(|e| e.1), Some(PrRefusal::NoCodeRepo));
        // 응답을 놓쳤다(서버에 붙지 못함): 다시 만들기 단추가 아니라 같은 요청을 다시 보낼 수 있게 요청을 붙들어 둔다
        flow.begin_send(&body);
        assert_eq!(flow.sent(Err("서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오".into())), None);
        assert_eq!((flow.error.as_ref().map(|e| e.1), flow.request.as_ref()), (Some(PrRefusal::Other), Some(&body)));
        // 다시 만들거나 기준을 바꾸면 앞 묶음의 확인 창·까닭은 버리고, 올린 결과는 남긴다
        flow.begin_ask(None);
        flow.asked(confirm, false, true);
        flow.bundle_changed();
        assert!(flow.confirm.is_none() && flow.error.is_none() && flow.result.is_some());
    }

    #[test]
    fn pr_results_show_the_pr_or_say_only_the_branch_went_up() {
        let ok = opened("v0.2", "1d3284f8aa00");
        assert_eq!(pr_outcome(&ok), PrOutcome::Opened);
        let (line, next, bad) = pr_result_text(&ok);
        assert_eq!(line, "인프라 PR을 올렸습니다(PR #12) · 가지 feedev/infra-v0.2 · 커밋 abc1234");
        assert!(next.starts_with("다음: 개발 코드 저장소에서 PR을 검토하고 병합하십시오") && !bad, "{next}");

        // 가지만 올라감: 서버의 까닭을 겹쳐 쓰지 않고, PR만 다시 만드는 길을 알린다
        let partial = InfraSubmission { change_url: String::new(), change_number: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 호스트 응답 502".into(), ..ok.clone() };
        assert_eq!(pr_outcome(&partial), PrOutcome::BranchOnly);
        let (line, next, bad) = pr_result_text(&partial);
        assert_eq!(line, "가지는 올렸지만 PR을 만들지 못했습니다: 호스트 응답 502 · 가지 feedev/infra-v0.2 · 커밋 abc1234");
        assert!(bad && next.contains("[PR만 다시 만들기]") && next.contains(&format!("[{}]", crate::app::menu_label("repos"))), "{next}");
        let quiet = InfraSubmission { error: String::new(), ..partial };
        assert!(pr_result_text(&quiet).0.starts_with("가지는 올렸지만 PR을 만들지 못했습니다 · 가지 feedev/infra-v0.2"));
    }

    #[test]
    fn the_same_content_is_noticed_and_history_lines_read_well() {
        let newer = opened("v0.2", "1d3284f8aa00");
        let older = InfraSubmission { version: "work".into(), tree_hash: "ab12cd34ef".into(), branch: "feedev/infra-work".into(), change_url: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), submitted_by: String::new(), ..opened("work", "") };
        let subs = vec![newer.clone(), older.clone()];
        assert_eq!(already_submitted(&subs, "v0.2", "1d3284f8aa00", "", Some("acme/order-api")), Some(&newer));
        assert_eq!(already_submitted(&subs, "v0.2", "1d3284f8aa00", "", None), Some(&newer));
        assert_eq!(already_submitted(&subs, "v0.2", "1d3284f8aa00", "", Some("acme/other")), None, "다른 저장소에 올린 것은 같은 내용이 아니다");
        assert_eq!(already_submitted(&subs, "v0.3", "1d3284f8aa00", "", None), None);
        assert_eq!(already_submitted(&subs, "v0.2", "", "", None), None, "해시를 모르면 견주지 않는다");

        assert_eq!(submission_line(&newer, None), "v0.2(1d3284f8) · acme/order-api · 가지 feedev/infra-v0.2 · 커밋 abc1234 · 김개발");
        assert_eq!(submission_line(&older, None), "작업본(ab12cd34) · acme/order-api · 가지 feedev/infra-work · 커밋 abc1234");
        // 시각은 이 컴퓨터의 시각으로 맨 앞에 둔다
        let timed = InfraSubmission { submitted_at: "2026-11-30T01:12:00+00:00".into(), ..newer };
        let line = submission_line(&timed, None);
        assert!(line.starts_with("2026-11-") && line.contains(" · v0.2(1d3284f8)"), "{line}");
    }

    #[test]
    fn readiness_chips_and_the_next_step_follow_the_rebuild_order() {
        let base = InfraReadiness { version: "v0.2".into(), tree_hash: "1d3284f8aa00".into(), audit_counts: [0, 2, 1], missing_ops: vec![], local_smoke: "passed".into(), code_repo_ready: true, last_pr: Some(opened("v0.2", "1d3284f8aa00")), ..Default::default() };
        let marks = readiness_marks(&base, None);
        assert_eq!(
            marks,
            vec![
                ("보안 감사 P0 0 · P1 2 · P2 1".to_string(), Mark::Warn),
                ("빠진 운영 의존성 0건".to_string(), Mark::Good),
                ("로컬 AWS 확인: 통과".to_string(), Mark::Good),
                ("개발 코드 저장소: 연결됨".to_string(), Mark::Good),
                ("마지막 PR: #12 · v0.2 기준".to_string(), Mark::Good),
            ]
        );
        assert_eq!((local_smoke_label("passed"), local_smoke_label("failed"), local_smoke_label("not_run"), local_smoke_label("")), ("통과", "실패", "아직 안 함", "아직 안 함"));
        assert!(readiness_next_step(&base, false).contains("개발 코드 저장소에서 올린 PR(#12)을 검토하고 병합하십시오"));

        let analysis = crate::app::menu_label("analysis");
        assert!(readiness_next_step(&InfraReadiness::default(), false).contains(&format!("[{analysis}]")), "설계 원본이 없으면 분석부터");
        let step = |f: &dyn Fn(&mut InfraReadiness)| {
            let mut r = base.clone();
            f(&mut r);
            readiness_next_step(&r, false)
        };
        // 급한 것부터: 보안 차단 → 빠진 운영 의존성 → 로컬 AWS 확인 → 개발 코드 저장소 → PR
        assert!(step(&|r| r.audit_counts = [2, 0, 0]).contains("보안 차단(P0) 2건"));
        let missing = step(&|r| r.missing_ops = vec!["메일 발송".into(), "예약 작업".into(), "내보내기 폴더".into(), "환경 변수 5개".into()]);
        assert!(missing.contains("빠진 운영 의존성 4건(메일 발송, 예약 작업, 내보내기 폴더 외 1건)"), "{missing}");
        assert!(step(&|r| r.local_smoke = "not_run".into()).contains("[로컬 AWS 인프라 생성·적용]"));
        assert!(step(&|r| r.local_smoke = "failed".into()).contains("실패"));
        assert!(step(&|r| r.code_repo_ready = false).contains(&format!("[{}]", crate::app::menu_label("repos"))));
        assert!(step(&|r| r.last_pr = None).contains("[개발 코드 저장소에 PR로 올리기]"));
        // 같은 기준(버전·내용 해시)으로 가지만 올라갔으면 PR만 다시 만드는 길을 알린다
        assert!(step(&|r| r.last_pr = Some(InfraSubmission { change_url: String::new(), ..opened("v0.2", "1d3284f8aa00") })).contains("PR만 다시 만듭니다"));
        let partial = readiness_marks(&InfraReadiness { last_pr: Some(InfraSubmission { change_url: String::new(), ..opened("v0.2", "1d3284f8aa00") }), ..base.clone() }, None);
        assert_eq!(partial[4], ("마지막 PR: 가지만 올라감(PR 없음)".to_string(), Mark::Bad));
        let bad = readiness_marks(&InfraReadiness { audit_counts: [1, 0, 0], missing_ops: vec!["메일".into()], local_smoke: "failed".into(), code_repo_ready: false, last_pr: None, ..base }, None);
        assert_eq!(bad.iter().map(|(_, m)| *m).collect::<Vec<_>>(), [Mark::Bad, Mark::Bad, Mark::Bad, Mark::Bad, Mark::Plain]);
    }

    const PLAN_README: &str = "# MariaDB → PostgreSQL 이관 계획

기존 DB를 새 DB로 옮기는 차례입니다.

## 차례
1. 기존 DB 덤프를 받는다(`mysqldump --single-transaction`)
2) **pgloader**로 옮긴다

## 확인 목록
- [ ] 자료형: TINYINT(1) → BOOLEAN
- [x] AUTO_INCREMENT → IDENTITY
* [ ] 대소문자: 따옴표 없는 이름은 소문자가 된다

| 확인 | 항목 | 비고 |
|---|---|---|
| [ ] | 날짜 0000-00-00 | NULL로 바꾼다 |
| | 문자 집합 utf8mb4 | UTF8 |

```sql
-- 코드 블록 안은 항목이 아니다
- 이것도 아니다
```

### 되돌리기 ###
- 새 DB 연결을 끊고 기존 DB로 돌린다
";

    #[test]
    fn the_migration_plan_shows_the_checklist_from_its_readme() {
        let item = |marker: &str, text: &str| PlanItem { marker: marker.into(), text: text.into() };
        let (title, sections) = parse_plan(PLAN_README);
        assert_eq!(title, "MariaDB → PostgreSQL 이관 계획");
        assert_eq!(sections.iter().map(|s| s.heading.as_str()).collect::<Vec<_>>(), ["차례", "확인 목록", "되돌리기"]);
        assert_eq!(sections[0].items, [item("1.", "기존 DB 덤프를 받는다(`mysqldump --single-transaction`)"), item("2.", "pgloader로 옮긴다")]);
        assert_eq!(
            sections[1].items,
            [
                item("☐", "자료형: TINYINT(1) → BOOLEAN"),
                item("☑", "AUTO_INCREMENT → IDENTITY"),
                item("☐", "대소문자: 따옴표 없는 이름은 소문자가 된다"),
                item("☐", "날짜 0000-00-00 · NULL로 바꾼다"),
                item("·", "문자 집합 utf8mb4 · UTF8"),
            ]
        );
        assert_eq!(sections[2].items, [item("·", "새 DB 연결을 끊고 기존 DB로 돌린다")]);

        let b = bundle_with(vec![spec_file("infra/terraform/main.tf", ""), spec_file("infra/migration/README.md", PLAN_README), spec_file("infra/migration/pgloader.load", "LOAD DATABASE")], &[]);
        let plan = migration_plan(&b).expect("이관 계획 파일이 있으면 카드를 보인다");
        assert_eq!(plan.readme, "infra/migration/README.md");
        assert_eq!(plan.files, ["infra/migration/README.md", "infra/migration/pgloader.load"]);
        assert_eq!((plan.title.as_str(), plan.sections.len()), ("MariaDB → PostgreSQL 이관 계획", 3));
        // 이관 계획 파일이 없으면 카드를 보이지 않고, 설명 문서가 없으면 파일만 보인다
        assert!(migration_plan(&bundle_with(vec![spec_file("infra/terraform/main.tf", "")], &[])).is_none());
        let bare = migration_plan(&bundle_with(vec![spec_file("infra/migration/dms-task.json", "{}")], &[])).unwrap();
        assert!(bare.readme.is_empty() && bare.sections.is_empty() && bare.files == ["infra/migration/dms-task.json"]);
        // 도구별 하위 폴더의 README가 먼저 와도 infra/migration/ 바로 아래의 설명 문서를 쓴다
        let nested = migration_plan(&bundle_with(vec![spec_file("infra/migration/pgloader/README.md", "# pgloader 쓰는 법\n- 설치"), spec_file("infra/migration/README.md", PLAN_README)], &[])).unwrap();
        assert_eq!((nested.readme.as_str(), nested.title.as_str()), ("infra/migration/README.md", "MariaDB → PostgreSQL 이관 계획"));
    }

    /// 이 컴퓨터(127.0.0.1)에 잠깐 띄운 가짜 서버. 받은 요청(요청 줄 · 본문)을 차례로 넘기고 정해 둔 응답을 보낸다
    fn fake_server(replies: Vec<(u16, String)>) -> (String, std::sync::mpsc::Receiver<(String, String)>, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            for (code, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut sent = vec![0u8; length];
                reader.read_exact(&mut sent).unwrap();
                tx.send((request.trim().to_string(), String::from_utf8_lossy(&sent).into_owned())).unwrap();
                let _ = write!(stream, "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (url, rx, handle)
    }

    #[test]
    fn infra_pr_calls_reach_the_server_and_refusals_are_shown_as_sent() {
        let sub = json!({ "version": "v0.2", "treeHash": "1d3284f8aa00", "repoName": "acme/order-api", "branch": "feedev/infra-v0.2", "commit": "abc1234", "changeUrl": "https://github.com/acme/order-api/pull/12", "changeNumber": "12", "error": "", "submittedBy": "김개발", "submittedAt": "2026-11-30T01:12:00+00:00" });
        let replies = vec![
            (200, json!({ "token": "t", "user": { "id": "u1", "email": "dev@example.com", "name": "김개발", "systemAdmin": false, "active": true } }).to_string()),
            (200, sub.to_string()),
            // 칸이 빠진 기록(예전 서버)도 읽는다
            (200, json!([sub, { "version": "work", "branch": "feedev/infra-work", "error": "가지는 올렸지만 PR을 만들지 못했습니다: 502" }]).to_string()),
            (200, json!({ "version": "v0.2", "treeHash": "1d3284f8aa00", "auditCounts": [0, 2, 1], "missingOps": ["예약 작업 nightlyExport"], "localSmoke": "passed", "codeRepoReady": true, "lastPr": sub }).to_string()),
            (409, json!({ "error": "화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오" }).to_string()),
        ];
        let (url, rx, server) = fake_server(replies);
        let (api, _) = crate::client::login(&url, "dev@example.com", "시험용").unwrap();
        assert_eq!(rx.recv().unwrap().0, "POST /api/auth/login HTTP/1.1");

        let body = SubmitInfraPr { version: "v0.2".into(), repo_id: "r-code".into(), tree_hash: "1d3284f8aa00".into() };
        let got = api.submit_infra_pr("order", &body).unwrap();
        let (line, sent) = rx.recv().unwrap();
        assert_eq!(line, "POST /api/projects/order/infra/pr HTTP/1.1");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&sent).unwrap(), json!({ "version": "v0.2", "repoId": "r-code", "treeHash": "1d3284f8aa00" }));
        assert_eq!((pr_outcome(&got), got.change_number.as_str(), got.repo_name.as_str()), (PrOutcome::Opened, "12", "acme/order-api"));

        let subs = api.infra_submissions("order").unwrap();
        assert_eq!(rx.recv().unwrap().0, "GET /api/projects/order/infra/submissions HTTP/1.1");
        assert_eq!(subs.len(), 2);
        assert_eq!((pr_outcome(&subs[1]), subs[1].tree_hash.as_str(), subs[1].submitted_at.as_str()), (PrOutcome::BranchOnly, "", ""));

        let ready = api.infra_readiness("order").unwrap();
        assert_eq!(rx.recv().unwrap().0, "GET /api/projects/order/infra/readiness HTTP/1.1");
        assert_eq!((ready.audit_counts, ready.local_smoke.as_str(), ready.code_repo_ready, ready.missing_ops.len()), ([0, 2, 1], "passed", true, 1));
        assert_eq!(ready.last_pr.as_ref(), Some(&got));

        // 서버가 막으면(409) 그 문구를 그대로 보인다
        assert_eq!(api.submit_infra_pr("order", &body).unwrap_err(), "화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오");
        server.join().unwrap();
    }

    #[test]
    fn refusals_get_the_button_and_next_step_that_fit() {
        // 서버의 409 문구(공유 약속)는 앞마디로 알아본다: 메뉴 이름이 바뀌어도 저장소 없음으로 본다
        assert_eq!(pr_refusal("인프라를 올릴 개발 코드 저장소가 없습니다. [저장소]에서 쓰임을 개발 코드로 연결하십시오"), PrRefusal::NoCodeRepo);
        assert_eq!(pr_refusal("인프라를 올릴 개발 코드 저장소가 없습니다. [저장소 연결]에서 쓰임을 개발 코드로 연결하십시오"), PrRefusal::NoCodeRepo);
        assert_eq!(pr_refusal(&no_code_repo_message()), PrRefusal::NoCodeRepo);
        assert_eq!(pr_refusal("화면의 인프라 파일이 그 사이 바뀌었습니다. 다시 만든 뒤 올리십시오"), PrRefusal::Changed);
        assert_eq!(pr_refusal("인프라 PR 올리기 권한이 없습니다"), PrRefusal::NoPermission);
        assert_eq!(pr_refusal("요청을 처리하지 못했습니다(404)"), PrRefusal::OldServer);
        assert_eq!(pr_refusal("요청을 처리하지 못했습니다(405)"), PrRefusal::OldServer);
        // 까닭을 적어 보낸 404(없는 프로젝트)·붙지 못함·Git 호스트 오류는 '그 밖'이다
        for other in ["없는 프로젝트입니다", "서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오", "요청을 처리하지 못했습니다(502)", "가지를 올리지 못했습니다: 호스트 응답 403"] {
            assert_eq!(pr_refusal(other), PrRefusal::Other, "{other}");
        }

        // [IaC 다시 만들기]는 파일이 바뀌었을 때만 둔다. 오류 글에 할 일이 이미 있으면 덧붙이지 않는다
        assert_eq!(pr_refusal_next(PrRefusal::Changed, true), None);
        assert_eq!(pr_refusal_next(PrRefusal::Blocked, false), None);
        assert_eq!(pr_refusal_next(PrRefusal::NoCodeRepo, true), None, "연결할 수 있는 사람에게는 서버 문구와 [저장소로] 단추로 충분하다");
        // 저장소를 볼 수만 있는 개발자는 연결하지 못하므로 누구에게 요청할지 알린다
        let ask = pr_refusal_next(PrRefusal::NoCodeRepo, false).unwrap();
        assert!(ask.contains("프로젝트 관리자") && ask.contains("요청하십시오"), "{ask}");
        assert_eq!(no_repo_guidance(true), no_code_repo_message());
        let guide = no_repo_guidance(false);
        assert!(guide.starts_with("인프라를 올릴 개발 코드 저장소가 없습니다. ") && guide.contains("프로젝트 관리자") && !guide.contains("연결하십시오"), "{guide}");
        assert!(pr_refusal_next(PrRefusal::NoPermission, true).unwrap().contains("설계 작업 권한"));
        // 예전 서버: 이 화면의 내보내기 단추 이름으로 직접 올리는 길을 알린다
        assert!(pr_refusal_next(PrRefusal::OldServer, true).unwrap().contains(&format!("[{EXPORT_ALL_LABEL}]")));
        let other = pr_refusal_next(PrRefusal::Other, true).unwrap();
        assert!(other.contains("올린 기록") && other.contains(&format!("[{RESEND_LABEL}]")), "{other}");

        // 요약·기록을 받지 못했을 때: 예전 서버만 따로 알린다
        assert!(deploy_load_hint("요청을 처리하지 못했습니다(404)").unwrap().contains("예전 서버"));
        assert_eq!(deploy_load_hint("서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오"), None);
        assert_eq!(deploy_load_hint("없는 프로젝트입니다"), None);
    }

    #[test]
    fn the_last_pr_is_flagged_when_the_design_moved_on() {
        let base = InfraReadiness { version: "v0.3".into(), tree_hash: "77aa88bb99cc".into(), local_smoke: "passed".into(), code_repo_ready: true, last_pr: Some(opened("v0.3", "77aa88bb99cc")), ..Default::default() };
        assert!(!last_pr_outdated(&base));
        assert_eq!(readiness_marks(&base, None)[4], ("마지막 PR: #12 · v0.3 기준".to_string(), Mark::Good));
        // 앞 버전으로 올린 PR: 주의 색과 '지금 기준으로 다시 올리기'
        let older = InfraReadiness { last_pr: Some(opened("v0.2", "1d3284f8aa00")), ..base.clone() };
        assert!(last_pr_outdated(&older));
        assert_eq!(readiness_marks(&older, None)[4], ("마지막 PR: #12 · v0.2 기준 · 그 뒤 설계가 바뀜".to_string(), Mark::Warn));
        let step = readiness_next_step(&older, false);
        assert!(step.contains("올린 기준 v0.2(1d3284f8) · 지금 v0.3(77aa88bb)") && step.contains("[개발 코드 저장소에 PR로 올리기]"), "{step}");
        // 작업본으로 올린 뒤 작업본이 바뀜(같은 기준, 다른 해시). 빈 기준은 작업본과 같다
        let work = InfraReadiness { version: "work".into(), tree_hash: "ef56".into(), last_pr: Some(InfraSubmission { version: String::new(), ..opened("work", "ab12") }), ..base.clone() };
        assert!(last_pr_outdated(&work));
        assert!(readiness_next_step(&work, false).contains("올린 기준 작업본(ab12) · 지금 작업본(ef56)"), "{}", readiness_next_step(&work, false));
        let same_work = InfraReadiness { tree_hash: "ab12".into(), ..work.clone() };
        assert!(!last_pr_outdated(&same_work), "빈 기준과 work 는 같은 작업본이다");
        // 해시를 모르면 기준만 견준다. 버전은 만든 뒤 바뀌지 않아 이름이 같으면 해시는 보지 않는다. 설계 원본이 없는 빈 요약은 견주지 않는다
        assert!(!last_pr_outdated(&InfraReadiness { tree_hash: String::new(), ..base.clone() }));
        assert!(!last_pr_outdated(&InfraReadiness { tree_hash: "다른 종류의 해시".into(), ..base.clone() }));
        assert!(!last_pr_outdated(&InfraReadiness { version: String::new(), ..older.clone() }));
        // 앞 기준으로 가지만 올라간 기록도 지금 기준으로 다시 올리라고 한다(앞 가지의 PR만 다시 만들지 않게)
        let partial_old = InfraReadiness { last_pr: Some(InfraSubmission { change_url: String::new(), ..opened("v0.2", "1d3284f8aa00") }), ..base };
        assert!(readiness_next_step(&partial_old, false).contains("올린 기준 v0.2"));
    }

    #[test]
    fn the_same_basis_is_found_however_the_work_copy_is_named_and_empty_parts_are_left_out() {
        let sent = InfraSubmission { version: String::new(), tree_hash: "ab12cd34".into(), ..opened("work", "") };
        let subs = vec![sent.clone()];
        // 서버가 작업본을 빈 기준으로 적어도 같은 기준으로 본다
        assert_eq!(already_submitted(&subs, "work", "ab12cd34", "", None), Some(&sent));
        assert_eq!(already_submitted(&subs, "", " ab12cd34 ", "", None), Some(&sent));
        assert_eq!(already_submitted(&subs, "v0.2", "ab12cd34", "", None), None);
        assert_eq!(pr_branch(""), pr_branch("work"));
        // 가지 이름이 비어 와도 '가지 ' 꼬리를 남기지 않는다
        let bare = InfraSubmission { branch: String::new(), commit: String::new(), ..opened("v0.2", "x") };
        assert_eq!(pr_result_text(&bare).0, "인프라 PR을 올렸습니다(PR #12)");
        let bare_partial = InfraSubmission { change_url: String::new(), error: String::new(), ..bare };
        assert_eq!(pr_result_text(&bare_partial).0, "가지는 올렸지만 PR을 만들지 못했습니다");
    }

    #[test]
    fn only_web_addresses_of_a_pr_are_opened() {
        let with = |url: &str| InfraSubmission { change_url: url.into(), ..opened("v0.2", "x") };
        assert_eq!(pr_web_url(&with(" https://github.com/acme/order-api/pull/12 ")).as_deref(), Some("https://github.com/acme/order-api/pull/12"));
        assert_eq!(pr_web_url(&with("http://gitlab.internal/acme/api/-/merge_requests/3")).as_deref(), Some("http://gitlab.internal/acme/api/-/merge_requests/3"));
        // 서버가 준 글이라도 다른 꼴의 주소(파일·스크립트)나 빈 값은 열지 않는다
        for bad in ["", "file:///etc/passwd", "javascript:alert(1)", "github.com/acme/order-api/pull/12", "https://evil.example/a b"] {
            assert_eq!(pr_web_url(&with(bad)), None, "{bad}");
        }
    }

    #[test]
    fn plan_sections_beyond_the_card_are_named_not_dropped() {
        let section = |h: &str| PlanSection { heading: h.into(), items: vec![PlanItem { marker: "·".into(), text: "할 일".into() }] };
        let mut plan = MigrationPlan { readme: "infra/migration/README.md".into(), sections: (1..=8).map(|n| section(&format!("묶음 {n}"))).collect(), ..Default::default() };
        assert_eq!(hidden_sections_note(&plan, 8), None, "다 보이면 알릴 것이 없다");
        plan.sections.push(section("되돌리기"));
        plan.sections.push(section(""));
        assert_eq!(hidden_sections_note(&plan, 8).as_deref(), Some("외 2묶음(되돌리기)은 설명 문서(infra/migration/README.md)에 있습니다"));
        assert_eq!(hidden_sections_note(&plan, 20), None);
    }

    /// 마지막 PR과 요약이 둘 다 올라갈 인프라 파일의 내용 해시(F-1)를 안다
    fn with_content(mut sub: InfraSubmission, content: &str) -> InfraSubmission {
        sub.content_hash = content.into();
        sub
    }

    #[test]
    fn the_last_pr_is_judged_by_the_infra_files_that_go_up_not_by_the_design_version() {
        // 검토의 재현: v0.1 로 PR #12 를 올렸다. 화면 문구만 고쳐 v0.2 를 만들었으니 인프라 파일은 같다(설계 해시만 다르다)
        let same_files = InfraReadiness {
            version: "v0.2".into(),
            tree_hash: "77aa88bb99cc".into(),
            content_hash: "cafe01".into(),
            local_smoke: "passed".into(),
            code_repo_ready: true,
            last_pr: Some(with_content(opened("v0.1", "1d3284f8aa00"), "cafe01")),
            ..Default::default()
        };
        assert_eq!(last_pr_outdated_why(&same_files), None, "같은 파일이면 다시 올릴 것이 없다");
        assert_eq!(readiness_marks(&same_files, None)[4], ("마지막 PR: #12 · v0.1 기준".to_string(), Mark::Good));
        assert!(readiness_next_step(&same_files, false).contains("올린 PR(#12)을 검토하고 병합하십시오"), "{}", readiness_next_step(&same_files, false));
        // 인프라 파일이 바뀌었으면(내용 해시가 다름) 같은 버전이어도 다시 올린다. 까닭은 '인프라 파일이 바뀜'이다
        let changed = InfraReadiness { content_hash: "beef02".into(), last_pr: Some(with_content(opened("v0.2", "77aa88bb99cc"), "cafe01")), ..same_files.clone() };
        assert_eq!(last_pr_outdated_why(&changed), Some(Outdated::Files));
        assert_eq!(readiness_marks(&changed, None)[4], ("마지막 PR: #12 · v0.2 기준 · 그 뒤 인프라 파일이 바뀜".to_string(), Mark::Warn));
        let step = readiness_next_step(&changed, false);
        assert!(step.contains("올라갈 인프라 파일이 바뀌었습니다") && step.contains("[개발 코드 저장소에 PR로 올리기]"), "{step}");
        // 둘 중 하나라도 내용 해시가 없으면(예전 서버) 지금처럼 버전 이름으로 본다. 까닭은 '설계가 바뀜'이다
        let old_server = InfraReadiness { content_hash: String::new(), ..same_files.clone() };
        assert_eq!(last_pr_outdated_why(&old_server), Some(Outdated::Design));
        assert_eq!(readiness_marks(&old_server, None)[4].0, "마지막 PR: #12 · v0.1 기준 · 그 뒤 설계가 바뀜");
        assert!(readiness_next_step(&old_server, false).contains("설계가 바뀌었습니다"));
        let old_record = InfraReadiness { last_pr: Some(opened("v0.1", "1d3284f8aa00")), ..same_files };
        assert_eq!(last_pr_outdated_why(&old_record), Some(Outdated::Design));
    }

    #[test]
    fn nothing_to_publish_is_read_as_already_reflected_not_as_a_failure() {
        // 예전 서버: 같은 파일을 다시 올리면 409 '…올릴 변경이 없습니다'로 막고 기록을 남기지 않는다
        let refusal = "개발 코드 저장소의 기준 가지(main)에 이미 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다";
        assert_eq!(pr_refusal(refusal), PrRefusal::AlreadyReflected);
        assert_eq!(pr_refusal_next(PrRefusal::AlreadyReflected, true).as_deref(), Some(REFLECTED_NEXT));
        assert!(!REFLECTED_NEXT.contains(RESEND_LABEL) && !REFLECTED_NEXT.contains("토큰"), "다시 보내기·토큰 안내를 하지 않는다");
        let mut flow = PrFlow::default();
        let body = SubmitInfraPr { version: "v0.2".into(), repo_id: "r-code".into(), tree_hash: "77aa88bb99cc".into() };
        flow.begin_send(&body);
        // 실패가 아니라 '이미 반영됨' 결과로 받는다: 오류(와 [다시 보내기])를 두지 않는다
        assert_eq!(flow.sent(Err(refusal.into())), Some(false));
        assert!(flow.error.is_none(), "{:?}", flow.error);
        let got = flow.result.clone().unwrap();
        assert_eq!((got.version.as_str(), got.tree_hash.as_str(), pr_outcome(&got)), ("v0.2", "77aa88bb99cc", PrOutcome::Reflected));
        let (line, next, bad) = pr_result_text(&got);
        assert_eq!(line, format!("이미 반영됨: {refusal}"));
        assert!(next == REFLECTED_NEXT && !bad);
        // 그 기준의 요약이 '다시 올리라'(앞 버전의 PR)고 해도 이 화면은 이미 반영된 것으로 끝낸다
        let r = InfraReadiness { version: "v0.2".into(), tree_hash: "77aa88bb99cc".into(), local_smoke: "passed".into(), code_repo_ready: true, last_pr: Some(opened("v0.1", "1d3284f8aa00")), ..Default::default() };
        assert!(last_pr_outdated(&r));
        let shown = with_reflected(&r, Some(&got));
        assert!(!last_pr_outdated(&shown));
        assert_eq!(readiness_marks(&shown, None)[4], ("마지막 PR: 이미 반영됨 · v0.2 기준".to_string(), Mark::Good));
        assert_eq!(readiness_next_step(&shown, false), REFLECTED_NEXT);
        // 다른 기준이거나 그 뒤 설계가 바뀌었으면(작업본의 설계 해시가 다름) 그대로 둔다
        assert_eq!(with_reflected(&InfraReadiness { version: "v0.3".into(), ..r.clone() }, Some(&got)).last_pr, Some(opened("v0.1", "1d3284f8aa00")));
        let work = InfraReadiness { version: "work".into(), tree_hash: "ffff".into(), ..r.clone() };
        let work_done = InfraSubmission { version: "work".into(), tree_hash: "eeee".into(), ..got.clone() };
        assert_eq!(with_reflected(&work, Some(&work_done)).last_pr, work.last_pr);
        assert_eq!(with_reflected(&r, None), r);
        // 새 서버는 같은 내용을 '이미 반영됨' 기록(200)으로 돌려준다: 칩·다음 할 일·기록 줄이 그것을 '끝남'으로 보인다
        let record = InfraSubmission { branch: String::new(), commit: "abc1234".into(), change_url: String::new(), change_number: String::new(), error: "기준 가지(main)에 같은 인프라 파일이 이미 있습니다(이미 반영됨)".into(), ..opened("v0.2", "77aa88bb99cc") };
        assert!(reflected(&record) && pr_outcome(&record) == PrOutcome::Reflected);
        assert_eq!(pr_result_text(&record).0, "기준 가지(main)에 같은 인프라 파일이 이미 있습니다(이미 반영됨)");
        assert_eq!(history_chip(&record), ("이미 반영됨".to_string(), Mark::Good));
        let fresh = InfraReadiness { content_hash: "cafe01".into(), last_pr: Some(with_content(record.clone(), "cafe01")), ..r.clone() };
        assert_eq!(readiness_marks(&fresh, None)[4], ("마지막 PR: 이미 반영됨 · v0.2 기준".to_string(), Mark::Good));
        assert_eq!(readiness_next_step(&fresh, false), REFLECTED_NEXT);
        // 가지만 올라간 기록은 그대로 'PR 없음'이다(PR 주소가 있으면 언제나 PR)
        let partial = InfraSubmission { change_url: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), ..opened("v0.2", "x") };
        assert!(!reflected(&partial) && history_chip(&partial) == ("PR 없음".to_string(), Mark::Bad));
        assert_eq!(history_chip(&opened("v0.2", "x")), ("PR #12".to_string(), Mark::Good));
        assert!(!reflected(&InfraSubmission { error: "이미 반영됨".into(), ..opened("v0.2", "x") }), "PR 주소가 있으면 PR이다");
    }

    #[test]
    fn the_confirm_box_finds_the_same_files_even_from_another_version() {
        // 검토의 재현: v0.1 로 올린 #12(아직 병합 전)와 같은 파일을 v0.2 로 다시 올리려 한다
        let earlier = with_content(opened("v0.1", "1d3284f8aa00"), "cafe01");
        let subs = vec![earlier.clone()];
        assert_eq!(already_submitted(&subs, "v0.2", "77aa88bb99cc", "cafe01", Some("acme/order-api")), Some(&earlier), "버전이 달라도 같은 파일이면 같은 내용이다");
        assert_eq!(already_submitted(&subs, "v0.2", "77aa88bb99cc", "beef02", None), None, "파일이 다르면 같은 내용이 아니다");
        assert_eq!(already_submitted(&subs, "v0.1", "1d3284f8aa00", "beef02", None), None, "내용 해시를 알면 설계 기준이 같아도 그것으로 본다");
        assert_eq!(already_submitted(&subs, "v0.2", "77aa88bb99cc", "cafe01", Some("acme/other")), None);
        // 내용 해시가 없는 기록(예전 서버)은 설계 기준으로 견준다
        let legacy = vec![opened("v0.1", "1d3284f8aa00")];
        assert_eq!(already_submitted(&legacy, "v0.1", "1d3284f8aa00", "cafe01", None), Some(&legacy[0]));
        assert_eq!(already_submitted(&legacy, "v0.2", "77aa88bb99cc", "cafe01", None), None);
        // 안내: 다른 기준이면 앞 PR을 병합하라고, 같은 기준이면 앞 결과를 돌려준다고, 이미 반영됐으면 올릴 변경이 없다고 한다
        let note = same_content_note(&earlier, "v0.2", None);
        assert!(note.starts_with("같은 인프라 파일을 v0.1 기준으로 이미 올렸습니다(v0.1(1d3284f8)") && note.contains("다시 올리지 말고 그 PR을 검토·병합하십시오"), "{note}");
        assert!(same_content_note(&earlier, "v0.1", None).starts_with("같은 내용을 이미 올렸습니다("));
        let done = InfraSubmission { change_url: String::new(), error: "이미 반영됨".into(), ..earlier.clone() };
        assert!(same_content_note(&done, "v0.2", None).contains("올릴 변경이 없습니다"));
        // 확인 창은 같은 기준·같은 설계로 받은 요약의 내용 해시를 쓴다(모르면 빈 글)
        let confirm = pr_confirm_of(&bundle_with(vec![spec_file("Dockerfile", "")], &[]), "v0.2", Some(&devenv_with(&[])));
        let r = InfraReadiness { version: "v0.2".into(), tree_hash: "1d3284f8aa00".into(), content_hash: "cafe01".into(), ..Default::default() };
        assert_eq!(confirm_content_hash(Some(&r), &confirm), "cafe01");
        assert_eq!(confirm_content_hash(Some(&InfraReadiness { tree_hash: "다른 설계".into(), ..r.clone() }), &confirm), "");
        assert_eq!(confirm_content_hash(Some(&InfraReadiness { version: "work".into(), ..r.clone() }), &confirm), "");
        assert_eq!(confirm_content_hash(None, &confirm), "");
    }

    #[test]
    fn the_summary_follows_the_basis_of_this_screen() {
        let mut st = status("folder", true);
        assert_eq!(default_basis(Some(&st)), "work", "작업본이 있으면 작업본");
        st.has_design = false;
        st.versions = vec![serde_json::from_value(json!({ "id": "v0.1" })).unwrap(), serde_json::from_value(json!({ "id": "v0.2" })).unwrap()];
        assert_eq!(default_basis(Some(&st)), "v0.2", "없으면 최근 버전");
        assert_eq!(default_basis(None), "work");
        // 같으면 알릴 것이 없다(빈 기준과 work 는 같은 작업본)
        assert_eq!(basis_gap_note("work", "work", None), None);
        assert_eq!(basis_gap_note("", "work", None), None, "설계 원본이 없는 빈 요약");
        assert_eq!(basis_gap_note("v0.1", "v0.1", None), None);
        // 검토의 재현: 요약은 v0.1(예전 서버의 최근 버전), 화면은 작업본. 다음 할 일을 해도 요약이 바뀌지 않는 까닭과 맞추는 단추를 알린다
        let gap = basis_gap_note("v0.1", "work", None).unwrap();
        assert!(gap.starts_with("배포 준비 요약은 v0.1 기준이고 이 화면은 작업본 기준입니다"), "{gap}");
        assert!(gap.contains(&format!("[{}]에서 새 버전을 만들어야 요약에 반영됩니다", crate::app::menu_label("work"))) && gap.contains("[요약 기준(v0.1)으로 바꾸기]"), "{gap}");
        let other = basis_gap_note("work", "v0.1", None).unwrap();
        assert!(other.contains("[요약 기준(작업본)으로 바꾸기]") && !other.contains("새 버전을 만들어야"), "{other}");
        assert_eq!(basis_switch_label("v0.2", None), "요약 기준(v0.2)으로 바꾸기");
    }

    #[test]
    fn the_summary_is_asked_for_the_basis_of_this_screen() {
        let ready = json!({ "version": "work", "treeHash": "ef56", "contentHash": "cafe01", "auditCounts": [0, 0, 0], "localSmoke": "not_run", "codeRepoReady": true, "lastPr": { "version": "v0.1", "contentHash": "cafe01", "changeUrl": "https://github.com/acme/order-api/pull/7", "changeNumber": "7" } });
        let replies = vec![(200, json!({ "token": "t", "user": { "id": "u1", "email": "dev@example.com", "name": "김개발", "systemAdmin": false, "active": true } }).to_string()), (200, ready.to_string()), (200, ready.to_string())];
        let (url, rx, server) = fake_server(replies);
        let (api, _) = crate::client::login(&url, "dev@example.com", "시험용").unwrap();
        rx.recv().unwrap();
        // 화면의 기준을 `?version=` 으로 넘긴다(작업본은 work, 버전은 그 이름)
        let got = api.infra_readiness_at("order", "work").unwrap();
        assert_eq!(rx.recv().unwrap().0, "GET /api/projects/order/infra/readiness?version=work HTTP/1.1");
        api.infra_readiness_at("order", "v0.2").unwrap();
        assert_eq!(rx.recv().unwrap().0, "GET /api/projects/order/infra/readiness?version=v0.2 HTTP/1.1");
        // 내용 해시(F-1)를 읽고, 같은 파일이면 다시 올리라고 하지 않는다
        assert_eq!((got.content_hash.as_str(), got.last_pr.as_ref().map(|p| p.content_hash.as_str())), ("cafe01", Some("cafe01")));
        assert!(!last_pr_outdated(&got));
        server.join().unwrap();
    }

    #[test]
    fn on_a_team_server_the_local_aws_step_says_it_runs_on_the_server_computer() {
        let r = InfraReadiness { version: "v0.2".into(), tree_hash: "1d3284f8aa00".into(), local_smoke: "not_run".into(), code_repo_ready: true, ..Default::default() };
        let here = readiness_next_step(&r, false);
        assert!(here.contains("이 컴퓨터에서 리소스를 만들고"), "{here}");
        let remote = readiness_next_step(&r, true);
        assert!(remote.contains("서버 컴퓨터의 로컬 AWS 에뮬레이터") && remote.contains("이 컴퓨터의 앱이나 코드는 그 주소") && !remote.contains("이 컴퓨터에서 리소스를"), "{remote}");
        // 다른 단계는 어디서 붙었든 같다
        let failed = InfraReadiness { local_smoke: "failed".into(), ..r.clone() };
        assert_eq!(readiness_next_step(&failed, true), readiness_next_step(&failed, false));
    }

    #[test]
    fn a_failed_job_does_not_leave_its_in_progress_notice() {
        // 로컬 AWS 적용·Docker 시작이 실패하면 '…하는 중' 알림은 지운다. 먼저 쓴 파일 안내만 남긴다
        assert_eq!(notice_after_failure(None), None);
        assert_eq!(notice_after_failure(Some(" ".into())), None);
        assert_eq!(notice_after_failure(Some("로컬 AWS 파일 6개를 썼습니다. ".into())).as_deref(), Some("로컬 AWS 파일 6개를 썼습니다."));
    }

    #[test]
    fn on_a_version_basis_the_fix_goes_through_a_new_version() {
        // 요약의 기준이 이미 만든 버전이면 그 버전을 다시 만들어도 같다: 작업본에서 고치고 새 버전을 만든 뒤 그 버전으로 다시 만들라고 한다
        let work = crate::app::menu_label("work");
        let on_version = InfraReadiness { version: "v0.1".into(), tree_hash: "1d3284f8".into(), audit_counts: [1, 0, 0], local_smoke: "passed".into(), code_repo_ready: true, ..Default::default() };
        let p0 = readiness_next_step(&on_version, false);
        assert!(p0.starts_with("다음: 보안 차단(P0) 1건을 먼저 고치십시오. v0.1 버전은 다시 만들어도 내용이 같습니다"), "{p0}");
        assert!(p0.contains(&format!("[{work}]에서 새 버전을 만들고")) && p0.contains("아래 '설계 기준'을 그 버전으로 바꿔 [IaC 생성 및 보안 감사]로 다시 만드십시오"), "{p0}");
        let missing = readiness_next_step(&InfraReadiness { audit_counts: [0, 0, 0], missing_ops: vec!["메일 발송".into()], ..on_version.clone() }, false);
        assert!(missing.starts_with("다음: 빠진 운영 의존성 1건(메일 발송)을 새 인프라에 대응시키십시오. v0.1 버전은") && missing.contains("리소스를 더하거나 옮길 방법을 정한 뒤"), "{missing}");
        // 작업본이면 고친 뒤 그대로 다시 만든다(지금 글)
        let on_work = InfraReadiness { version: "work".into(), ..on_version.clone() };
        assert_eq!(readiness_next_step(&on_work, false), "다음: 보안 차단(P0) 1건을 먼저 고치십시오. 설계 원본의 인프라 값을 고친 뒤 [IaC 생성 및 보안 감사]로 다시 만드십시오.");
        assert_eq!(fix_then_rebuild("", "인프라 값을 고친"), fix_then_rebuild("work", "인프라 값을 고친"), "빈 기준은 작업본이다");
    }

    #[test]
    fn the_resubmit_step_names_what_went_up_and_how_it_differs() {
        let base = InfraReadiness { version: "v0.2".into(), tree_hash: "77aa88bb99cc".into(), content_hash: "beef0200".into(), local_smoke: "passed".into(), code_repo_ready: true, ..Default::default() };
        // '이미 반영됨' 기록 뒤 파일이 바뀌었다: PR이 없었으므로 'PR을 올린 뒤'라고 하지 않는다
        let reflected_then_changed = InfraReadiness {
            last_pr: Some(with_content(InfraSubmission { change_url: String::new(), change_number: String::new(), error: "이미 반영됨".into(), ..opened("v0.1", "1d3284f8aa00") }, "cafe0100")),
            ..base.clone()
        };
        let step = readiness_next_step(&reflected_then_changed, false);
        assert!(step.starts_with("다음: 마지막 인프라 파일을 올린 뒤 올라갈 인프라 파일이 바뀌었습니다(올린 기준 v0.1(1d3284f8) · 지금 v0.2(77aa88bb))"), "{step}");
        // 같은 기준·같은 설계인데 파일만 바뀌었으면(생성기가 바뀐 서버 등) 기준 대신 파일의 내용 해시를 견주어 보인다
        let same_basis = InfraReadiness { last_pr: Some(with_content(opened("v0.2", "77aa88bb99cc"), "cafe0100")), ..base.clone() };
        let step = readiness_next_step(&same_basis, false);
        assert!(step.starts_with("다음: 마지막 인프라 PR(#12)을 올린 뒤 올라갈 인프라 파일이 바뀌었습니다(올린 파일 cafe0100 · 지금 beef0200)"), "{step}");
        // 같은 파일을 다른 기준으로 올려 가지만 올라갔다: 그 기준과 가지를 밝히고, 이 기준에서 '가지는 그대로 두고 PR만'이라고 약속하지 않는다
        let partial_other = InfraReadiness {
            last_pr: Some(with_content(InfraSubmission { change_url: String::new(), change_number: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), ..opened("v0.1", "1d3284f8aa00") }, "beef0200")),
            ..base.clone()
        };
        assert!(!last_pr_outdated(&partial_other));
        let step = readiness_next_step(&partial_other, false);
        assert!(step.starts_with("다음: 같은 인프라 파일을 v0.1 기준으로 올린 가지(feedev/infra-v0.1)에 PR이 없습니다") && step.contains("[개발 코드 저장소에 PR로 올리기]") && !step.contains("PR만 다시 만듭니다"), "{step}");
        // 같은 기준이면 지금 글(가지는 그대로 두고 PR만 다시 만든다)
        let partial_same = InfraReadiness { last_pr: Some(InfraSubmission { version: "v0.2".into(), ..partial_other.last_pr.clone().unwrap() }), ..base };
        assert!(readiness_next_step(&partial_same, false).contains("같은 기준으로 [개발 코드 저장소에 PR로 올리기]를 다시 하면 가지는 그대로 두고 PR만 다시 만듭니다"));
    }

    #[test]
    fn the_confirm_box_does_not_ask_to_merge_a_pr_that_was_never_made() {
        // 같은 파일을 v0.1 로 가지에만 올렸다(PR 없음). v0.2 로 올리려 할 때 '그 PR을 검토·병합하라'고 하지 않는다
        let partial = with_content(InfraSubmission { change_url: String::new(), change_number: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), ..opened("v0.1", "1d3284f8aa00") }, "cafe01");
        let subs = vec![partial.clone()];
        let prev = already_submitted(&subs, "v0.2", "77aa88bb99cc", "cafe01", None).unwrap();
        let note = same_content_note(prev, "v0.2", None);
        assert!(note.starts_with("같은 인프라 파일을 v0.1 기준으로 가지에만 올렸고 PR은 없습니다(") && note.contains("위 '설계 기준'에서 v0.1 단추를 눌러") && !note.contains("병합"), "{note}");
        // 같은 기준이면 지금 글(다시 올리면 PR만 다시 만든다)
        assert!(same_content_note(prev, "v0.1", None).starts_with("같은 내용을 이미 올렸습니다("));
    }

    #[test]
    fn a_reflected_result_also_ends_a_branch_only_record_of_the_same_basis() {
        // 예전 서버: v0.2 가지만 올라간 뒤 호스트에서 그 가지를 직접 병합했다. 다시 올리면 409 '올릴 변경이 없습니다'(이미 반영됨)
        let partial = InfraSubmission { change_url: String::new(), change_number: String::new(), error: "가지는 올렸지만 PR을 만들지 못했습니다: 502".into(), ..opened("v0.2", "77aa88bb99cc") };
        let r = InfraReadiness { version: "v0.2".into(), tree_hash: "77aa88bb99cc".into(), local_smoke: "passed".into(), code_repo_ready: true, last_pr: Some(partial.clone()), ..Default::default() };
        assert!(!last_pr_outdated(&r) && readiness_next_step(&r, false).contains("PR만 다시 만듭니다"));
        let mut flow = PrFlow::default();
        flow.begin_send(&SubmitInfraPr { version: "v0.2".into(), repo_id: "r-code".into(), tree_hash: "77aa88bb99cc".into() });
        assert_eq!(flow.sent(Err("개발 코드 저장소의 기준 가지(main)에 이미 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다".into())), Some(false));
        let shown = with_reflected(&r, flow.result.as_ref());
        assert_eq!(readiness_marks(&shown, None)[4], ("마지막 PR: 이미 반영됨 · v0.2 기준".to_string(), Mark::Good));
        assert_eq!(readiness_next_step(&shown, false), REFLECTED_NEXT);
        // 앞 기준의 가지만 올라간 기록도 끝낸다. 지금 기준의 열린 PR은 그대로 둔다(그 PR을 검토·병합할 일이 남았다)
        let other = InfraReadiness { last_pr: Some(InfraSubmission { version: "v0.1".into(), ..partial.clone() }), ..r.clone() };
        assert_eq!(with_reflected(&other, flow.result.as_ref()).last_pr, flow.result);
        let open = InfraReadiness { last_pr: Some(opened("v0.2", "77aa88bb99cc")), ..r };
        assert_eq!(with_reflected(&open, flow.result.as_ref()), open);
    }

    #[test]
    fn the_pr_card_says_which_files_go_up() {
        // 서버와 같은 규칙: infra/ 아래 전부, 맨 위 Dockerfile, 맨 위 docker-compose*.yml
        assert!(PR_CARD_NOTE.contains("infra/ 아래 전부") && PR_CARD_NOTE.contains("맨 위 Dockerfile") && PR_CARD_NOTE.contains("맨 위 docker-compose*.yml"), "{PR_CARD_NOTE}");
        assert!(feedev_core::design::infra_pr_path("Dockerfile") && feedev_core::design::infra_pr_path("docker-compose.dev.yml") && !feedev_core::design::infra_pr_path("services/api/Dockerfile"));
    }
}
