//! 로그인 → 프로젝트 고르기 → 프로젝트 안의 메뉴. 메뉴는 서버가 역할에 맞춰 내려 준 것을 그대로 그린다.

mod appearance;
mod resume;
mod resume_panel;

use resume::FolderUse;
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use feedev_core::{
    AddProjectRepo, AnalysisReportRecord, AnalysisSource, CreateGitConnection, CreateProject, DesignStatus, GitHost, InfraReadiness, InfraSubmission, Me, MenuItem, ProjectDetail, ProjectRepo, SetupRequest,
    TestRunRecord, review::ReviewState, sysperm,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    sidebar::{Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};
use serde::{Deserialize, Serialize};

use crate::{
    analysis_page::{AnalysisView, OpenMenu},
    client::{self, Api},
    develop_page::DevelopView,
    git_pages::{GitHostsView, ReposView},
    infra_page::{DevEnvView, InfraView},
    local_server, local_settings,
    pages::{AccountView, FIRST_PASSWORD_NOTICE, FeedbackView, FilesView, MembersView, PasswordChanged, ProjectChanged, ProjectTextField, SettingsView, UsersView, customer_text_problem, design_folder_problem, project_text_field},
    review::{OpenSourceModal, ReviewView},
    settings_pages::{AgentSettingsView, AiReadiness, LlmSettingsView, check_ai_readiness},
    source_modal::{SourceContext, SourceModalEvent, SourceModalView},
    ui::{self, chip, error_banner, field, note},
    work_page::{RunBand, WorkView},
};

/// 왼쪽 '이 컴퓨터' 묶음의 메뉴 이름. 안내문도 이 이름을 그대로 쓴다
pub const LOCAL_LLM_LABEL: &str = "LLM 연결";
pub const LOCAL_AGENTS_LABEL: &str = "코드 에이전트 연결";

/// 프로젝트 메뉴의 실제 이름(서버가 내려 주는 메뉴와 같은 표에서 읽는다). 안내문과 단추가 왼쪽 메뉴와 같은 이름을 쓰게 한다
pub fn menu_label(id: &str) -> String {
    let all: Vec<String> = feedev_core::perm::ALL.iter().map(|p| p.to_string()).collect();
    feedev_core::project_menu(&all).into_iter().find(|m| m.id == id).map(|m| m.label).unwrap_or_else(|| id.to_string())
}

/// 설계 원본이 없을 때 할 일. 화면마다 같은 처방을 보인다(설계 폴더를 정할 수 있는 사람: 이 컴퓨터 서버의 시스템 관리자)
pub fn missing_design_hint(can_set_folder_here: bool) -> String {
    if can_set_folder_here {
        format!("설계 원본이 아직 없습니다. [{}]에서 설계 작업 폴더를 정하십시오.", menu_label("analysis"))
    } else {
        "설계 원본이 아직 없습니다. 관리자에게 설계 폴더 지정이나 설계 저장소 연결을 요청하십시오.".into()
    }
}

/// 개요에서 설계 원본이 없을 때의 할 일과 열 메뉴. 이 컴퓨터 서버의 시스템 관리자는 [분석 · 설계]에서 폴더를 정한다(화면마다 같은 처방).
/// 저장소를 관리할 수 있는 사람(원격 서버에서 마법사로 '폴더 없이 만들기'를 고른 관리자 등)은 [저장소]에서 Git 설계 저장소를 연결하고,
/// 원격 서버의 시스템 관리자는 [프로젝트 설정]에서 서버 컴퓨터의 폴더를 정할 수도 있다. 둘 다 아니면 관리자에게 요청한다
pub fn overview_design_hint(local_admin: bool, can_manage_repos: bool, can_set_server_folder: bool) -> (String, Option<&'static str>) {
    if local_admin {
        return (missing_design_hint(true), Some("analysis"));
    }
    if !can_manage_repos {
        return (missing_design_hint(false), None);
    }
    let repos = menu_label("repos");
    let text = if can_set_server_folder {
        format!("설계 원본이 아직 없습니다. [{repos}]에서 Git 설계 저장소를 쓰임 '설계 원본'으로 연결하거나, [{}]에서 서버 컴퓨터의 설계 작업 폴더를 정하십시오.", menu_label("settings"))
    } else {
        format!("설계 원본이 아직 없습니다. [{repos}]에서 Git 설계 저장소를 쓰임 '설계 원본'으로 연결하십시오.")
    };
    (text, Some("repos"))
}

/// 개요의 설계 원본 칩. Git 설계 저장소를 아직 받지 못했으면 할 일과 메뉴를 적는다(빨간 칩).
/// [저장소] 메뉴가 없는 사람(고객 등)에게는 열 수 없는 메뉴 대신 담당자에게 물으라고 적는다
pub fn design_source_chip(source: &str, ready: bool, can_open_repos: bool) -> (String, bool) {
    match (source, ready) {
        ("git", true) => ("설계 원본: Git 저장소".into(), false),
        ("git", false) if can_open_repos => (format!("설계 원본 준비 안 됨 — [{}]에서 확인", menu_label("repos")), true),
        ("git", false) => ("설계 원본 준비 안 됨 — 담당자에게 확인을 요청하십시오".into(), true),
        ("folder", _) => ("설계 원본: 설계 작업 폴더".into(), false),
        _ => ("설계 원본: 없음".into(), false),
    }
}

/// 개요 1단계 카드의 칩: 부분 분석(맨 앞) · 읽은 양 · 위험 · 기준(폴더@커밋). 기준은 서버가 남긴 원천(예전 기록은 이 컴퓨터가 기억해 둔 값)
pub fn analysis_badges(rep: &AnalysisReportRecord, source: Option<&AnalysisSource>) -> Vec<String> {
    let a = &rep.as_is;
    let mut b = Vec::new();
    // 읽지 못한 파일이 있으면 결과를 믿기 전에 볼 수 있게 맨 앞에 둔다
    if crate::analysis_page::partial_line(a).is_some() {
        let missed = crate::analysis_page::missed_count(a);
        b.push(if missed > 0 { format!("부분 분석 · {missed}개 못 읽음") } else { "부분 분석".into() });
    }
    b.extend([format!("파일 {}개", a.files_scanned), format!("API {}건", a.endpoints.len()), format!("테이블 {}건", a.entities.len()), format!("도메인 {}개", a.domains.len())]);
    let p0 = a.rebuild_risks.iter().filter(|r| r.severity == "P0").count();
    let p1 = a.rebuild_risks.iter().filter(|r| r.severity == "P1").count();
    if p0 + p1 > 0 {
        b.push(format!("위험 P0 {p0} · P1 {p1}"));
    }
    if let Some(src) = source {
        b.push(format!("기준: {}{}", crate::analysis_page::source_label(src), if src.dirty { " · 커밋하지 않은 변경 있음" } else { "" }));
    }
    b
}

/// 개요 카드의 칩 가운데 결과를 믿기 전에 볼 것(빨간 칩): 부분 분석, 커밋하지 않은 변경이 있던 상태의 분석.
/// 2단계의 '버전으로 남기지 않은 변경 있음'처럼 평소 상태를 알리는 칩은 빨갛게 하지 않는다
pub fn badge_alert(badge: &str) -> bool {
    badge.starts_with("부분 분석") || (badge.starts_with("기준: ") && badge.ends_with("커밋하지 않은 변경 있음"))
}

// ---- 왼쪽 메뉴 · 처음 비밀번호 · 설계 작업 붙들기 ----------------------------------------

/// 왼쪽 메뉴 한 줄의 글. 1단계(분석 · 설계)가 보이는 사람에게는 리빌드 단계 메뉴 앞에 단계 번호를 붙인다(예: '1 분석 · 설계').
/// 고객처럼 설계 검토만 보이는 사람에게는 번호를 붙이지 않는다('2 설계 검토' 하나만 보이면 어색하다)
pub fn menu_entry_label(menu: &MenuItem, numbered: bool) -> String {
    let base = match (numbered, feedev_core::rebuild_step(&menu.id)) {
        (true, Some(step)) => format!("{step} {}", menu.label),
        _ => menu.label.clone(),
    };
    if menu.stage == "ready" { base } else { format!("{base} · 준비 중") }
}

/// 서버의 두 화면 권한은 각각 확인한다. 둘 다 열 수 있는 사람에게만 검토 안에 작업 탭을 둔다.
fn design_tabs(menu: &[MenuItem]) -> Option<[&MenuItem; 2]> {
    let ready = |id: &str| menu.iter().find(|m| m.id == id && m.stage == "ready");
    Some([ready("review")?, ready("work")?])
}

/// 작업 탭에서도 왼쪽 메뉴와 개요는 같은 검토 항목을 가리킨다.
fn stage_parent(id: &str, grouped: bool) -> &str {
    if grouped && id == "work" { "review" } else { id }
}

/// 처음 비밀번호로 들어온 사람이 다른 곳을 열려고 할 때 [내 계정]으로 돌려보낼지. 이번 실행에서 바꿨으면 돌려보내지 않는다(서버의 내 정보를 다시 받기 전에도)
pub fn first_password_redirect(must_change: bool, changed_here: bool, target: &str) -> bool {
    must_change && !changed_here && target != "account"
}

/// 늦게 온 응답을 지금 화면에 써도 되는지: 지금 열린 프로젝트가 요청할 때의 프로젝트와 같다(그 사이 나갔거나 다른 프로젝트를 열었으면 버린다)
pub fn same_project(open_now: Option<&str>, asked_for: &str) -> bool {
    open_now == Some(asked_for)
}

/// [만들고 분석 시작]의 응답이 왔을 때 만든 프로젝트로 화면을 옮겨도 되는지: 보낼 때의 마법사가 그대로 열려 있고, 그 사이 다른 프로젝트를 열지 않았다.
/// 아니면 화면은 그대로 두고 목록만 새로 받는다(그 사이 연 다른 프로젝트나 다시 연 마법사를 덮어쓰지 않는다)
pub fn rebuild_reply_can_move(sent_seq: u64, wizard_now: Option<u64>, open_before: Option<&str>, open_now: Option<&str>) -> bool {
    wizard_now == Some(sent_seq) && open_before == open_now
}

/// 탭을 전환할 때 작업 입력을 유지한다. 다른 메뉴에서도 에이전트·밖의 도구가 일하는 중이거나(실행이 이어진다),
/// 다른 메뉴에 가 있는 동안 끝나 아직 결과를 보지 않았으면 붙들어 둔다. 아니면 버린다(다음에 열 때 새로 받는다)
pub fn keep_work_view(next_menu: &str, keeps_running: bool, unseen_result: bool) -> bool {
    matches!(next_menu, "review" | "work") || keeps_running || unseen_result
}

/// 위쪽 띠를 다시 그릴지 가리는 띠의 종류(경과 분이 바뀌는 것은 시계가 다시 그린다)
fn band_kind(band: Option<&RunBand>) -> u8 {
    match band {
        None => 0,
        Some(RunBand::Agent { .. }) => 1,
        Some(RunBand::External { .. }) => 2,
        Some(RunBand::Finished) => BAND_FINISHED,
        Some(RunBand::Preparing { .. }) => 4,
        Some(RunBand::Confirm { .. }) => 5,
    }
}

/// 띠의 종류 가운데 '끝남'(다른 메뉴에 가 있는 동안 끝났으면 결과를 볼 때까지 붙들어 둔다)
const BAND_FINISHED: u8 = 3;

/// 프로젝트를 나가거나 로그아웃하기 전 확인 창의 설명
const LEAVE_DETAIL: &str = "멈추면 그때까지 고친 파일은 남고 실행 기록에는 '멈춤'으로 남습니다. 프로젝트 안의 다른 메뉴로 옮기는 것은 작업을 멈추지 않습니다. 계속 일하게 하려면 [계속 작업]을 누르십시오.";

/// 설계 작업을 붙들어 둔 채 프로젝트를 나가거나 로그아웃할 때 묻는 창의 단추. 첫째가 [멈추고 나가기]다
pub const WORK_LEAVE_ANSWERS: [&str; 2] = ["멈추고 나가기", "계속 작업"];

/// 구현과 설계 작업이 함께 돌 때 한 번에 묻는 창의 설명
pub const LEAVE_BOTH_DETAIL: &str = "[멈추고 나가기]는 구현(에이전트와 검증 명령을 끊고 태스크는 '막힘', 그때까지 바뀐 파일은 작업 가지에 커밋)과 설계 작업(그때까지 고친 파일은 남음)을 함께 멈춥니다. 실행 기록에는 둘 다 '멈춤'으로 남습니다. 끝까지 돌리려면 [계속 작업]을 누르십시오.";

/// 프로젝트를 나가거나 로그아웃하기 전에 무엇을 물을지
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveAsk {
    /// 도는 것이 없다: 묻지 않고 바로 간다
    Nothing,
    /// [구현 · 추적]의 구현만 돌거나 멈추는 중이다: 그 화면의 물음([멈추고 이동] · [계속 구현])으로 묻거나 멈출 때까지 기다린 뒤, 설계 작업을 한 번 더 본다
    Develop,
    /// 붙들어 둔 설계 작업만 돈다(구현은 돌지 않거나 이미 멈추는 중): 설계 작업의 물음([멈추고 나가기] · [계속 작업])
    Work(String),
    /// 둘 다 돈다: 두 작업을 함께 적은 확인 한 번
    Both(String),
}

/// 프로젝트를 나가거나 로그아웃하기 전의 물음을 정한다. `develop_warning` 은 [구현 · 추적]에서 도는 구현의 물음, `develop_stopping` 은 [멈추기]를 눌러
/// 멈추는 중인지, `work_warning` 은 붙들어 둔 설계 작업의 물음이다. 구현 쪽이 묻지 않아도 설계 작업은 따로 본다(구현 화면에서 나가도 설계 작업을 말없이 멈추지 않는다)
pub fn leave_question(develop_warning: Option<&str>, develop_stopping: bool, work_warning: Option<&str>) -> LeaveAsk {
    match (develop_warning, work_warning) {
        (Some(develop), Some(work)) => LeaveAsk::Both(format!("구현과 설계 작업이 함께 돌고 있습니다. 프로젝트를 나가거나 로그아웃하면 둘 다 멈춥니다.\n· 구현: {develop}\n· 설계 작업: {work}")),
        (None, Some(work)) => LeaveAsk::Work(work.to_string()),
        (Some(_), None) => LeaveAsk::Develop,
        (None, None) if develop_stopping => LeaveAsk::Develop,
        (None, None) => LeaveAsk::Nothing,
    }
}

// ---- 개요 4단계: 인프라 · 배포 준비 -------------------------------------------------

/// 개요 4단계 카드에 보일 것: 현황 · 다음 할 일 · 마지막 PR(단추 글, 주소)
#[derive(Debug, Clone, PartialEq)]
pub struct InfraCardText {
    pub badges: Vec<(String, bool)>,
    pub next: String,
    pub pr: Option<(String, String)>,
}

/// 버전 이름(작업본은 '작업본')
fn version_name(id: &str) -> String {
    if id == "work" { "작업본".into() } else { id.to_string() }
}

/// 마지막 인프라 PR 뒤 다시 올려야 하는 까닭
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InfraStale {
    /// 올린 인프라 파일과 지금 기준으로 만들 인프라 파일의 내용이 다르다(둘 다 내용 해시를 안다)
    Files,
    /// 예전 서버라 내용 해시를 모른다: 올린 기준(설계 버전)과 요약의 기준이 다르다
    Design,
}

impl InfraStale {
    fn chip(self) -> &'static str {
        match self {
            Self::Files => "그 뒤 인프라 파일이 바뀜",
            Self::Design => "그 뒤 설계가 바뀜",
        }
    }
}

/// 마지막 인프라 PR을 다시 올려야 하는지(F-1). 둘 다 인프라 파일의 내용 해시를 알면 그것만 견준다: 같으면 설계 버전이 달라도(예: 화면 문구만 고친 v0.2) 올린 그대로다.
/// 하나라도 비면(예전 서버) 인프라 화면과 같이 버전 이름으로 견주고, 작업본끼리만 설계 해시로 견준다
pub fn infra_pr_stale(r: &InfraReadiness, pr: &InfraSubmission) -> Option<InfraStale> {
    let (now, sent) = (r.content_hash.trim(), pr.content_hash.trim());
    if !now.is_empty() && !sent.is_empty() {
        return (now != sent).then_some(InfraStale::Files);
    }
    let basis = |v: &str| if v.trim().is_empty() { "work".to_string() } else { v.trim().to_string() };
    if r.version.trim().is_empty() {
        return None;
    }
    if basis(&pr.version) != basis(&r.version) {
        return Some(InfraStale::Design);
    }
    let (now, sent) = (r.tree_hash.trim(), pr.tree_hash.trim());
    (basis(&r.version) == "work" && !now.is_empty() && !sent.is_empty() && now != sent).then_some(InfraStale::Design)
}

/// 같은 인프라 파일이 이미 개발 코드 저장소의 기준 가지에 들어 있어 올릴 것이 없었던 기록('이미 반영됨'). PR이 없어도 실패가 아니다
pub fn infra_already_applied(pr: &InfraSubmission) -> bool {
    let note = pr.error.as_str();
    pr.change_url.trim().is_empty() && (note.contains("이미 반영") || note.contains("올릴 변경이 없습니다") || note.contains("이미 같은 인프라 파일"))
}

/// 마지막 인프라 PR의 상태: 칩 글과, 다시 올려야 하는지(못 올림 · 가지만 올라감 · 올린 뒤 인프라 파일이나 설계가 바뀜)
fn infra_pr_state(pr: &InfraSubmission, r: &InfraReadiness) -> (String, bool) {
    let number = if pr.change_number.is_empty() { String::new() } else { format!(" #{}", pr.change_number) };
    let base = if pr.version.is_empty() { String::new() } else { format!(" · {}", version_name(&pr.version)) };
    let stale = infra_pr_stale(r, pr);
    // 내용이 같아 다시 올리지 않아도 되는데 기준 버전 이름만 다르면 그렇다고 적는다(요약의 기준 칩과 어긋나 보이지 않게)
    let same_files = match (stale, pr.version.trim(), r.version.trim()) {
        (None, sent, now) if !sent.is_empty() && !now.is_empty() && sent != now && !r.content_hash.trim().is_empty() => format!("({} 인프라 파일과 같음)", version_name(now)),
        _ => String::new(),
    };
    if infra_already_applied(pr) {
        return match stale {
            Some(why) => (format!("인프라 파일{base} · 기준 가지에 반영됨 · {}", why.chip()), true),
            None => (format!("인프라 파일{base} · 기준 가지에 이미 반영됨{same_files}"), false),
        };
    }
    if pr.change_url.is_empty() && pr.branch.trim().is_empty() {
        ("인프라 PR 못 올림".into(), true)
    } else if pr.change_url.is_empty() {
        (format!("인프라 PR 못 만듦(가지 {}만 올라감)", pr.branch), true)
    } else if let Some(why) = stale {
        (format!("인프라 PR{number}{base} · {}", why.chip()), true)
    } else {
        (format!("인프라 PR{number}{base} · 올림{same_files}"), false)
    }
}

/// 서버가 알린 인프라 · 배포 준비 요약(`InfraReadiness`)을 카드 글로 바꾼다. `infra` · `repos` 는 메뉴 이름이다
pub fn infra_card_text(r: &InfraReadiness, infra: &str, repos: &str) -> InfraCardText {
    if r.version.is_empty() {
        return InfraCardText { badges: Vec::new(), next: "1~2단계에서 설계 버전을 먼저 만들어 주세요.".into(), pr: None };
    }
    let [p0, p1, p2] = r.audit_counts;
    let mut badges = vec![(format!("기준 {}", version_name(&r.version)), false), (format!("감사 P0 {p0} · P1 {p1} · P2 {p2}"), p0 > 0)];
    badges.push(if r.missing_ops.is_empty() { ("빠진 운영 의존성 없음".into(), false) } else { (format!("빠진 운영 의존성 {}건", r.missing_ops.len()), true) });
    badges.push(match r.local_smoke.as_str() {
        "passed" => ("로컬 AWS 확인: 통과".into(), false),
        "failed" => ("로컬 AWS 확인: 실패".into(), true),
        _ => ("로컬 AWS 확인: 아직 안 함".into(), false),
    });
    badges.push(if r.code_repo_ready { ("개발 코드 저장소: 연결됨".into(), false) } else { ("개발 코드 저장소: 없음".into(), true) });
    let pr_state = r.last_pr.as_ref().map(|pr| infra_pr_state(pr, r));
    badges.push(pr_state.clone().unwrap_or_else(|| ("인프라 PR: 아직 없음".into(), false)));
    let next = if p0 > 0 {
        format!("[{infra}]에서 P0 감사 결과 {p0}건을 먼저 고치십시오")
    } else if !r.missing_ops.is_empty() {
        let shown: Vec<&str> = r.missing_ops.iter().take(3).map(String::as_str).collect();
        let more = if r.missing_ops.len() > shown.len() { format!(" 외 {}건", r.missing_ops.len() - shown.len()) } else { String::new() };
        format!("[{infra}]에서 빠진 운영 의존성({}{more})을 새 인프라에 대응하십시오", shown.join(", "))
    } else if r.local_smoke == "failed" {
        format!("[{infra}]에서 로컬 AWS 확인이 실패한 까닭을 보고 다시 확인하십시오")
    } else if r.local_smoke != "passed" {
        format!("[{infra}]에서 로컬 AWS로 새 리소스를 확인하십시오")
    } else if !r.code_repo_ready {
        format!("[{repos}]에서 개발 코드 저장소를 연결하십시오(인프라 PR을 올릴 곳입니다)")
    } else {
        match &r.last_pr {
            None => format!("[{infra}]에서 인프라 파일을 개발 코드 저장소에 PR로 올리십시오"),
            Some(pr) => {
                let stale = infra_pr_stale(r, pr);
                let applied = infra_already_applied(pr);
                if applied && stale.is_none() {
                    // 같은 내용을 다시 올렸더니 기준 가지에 이미 있었다: 실패가 아니므로 다시 보내라거나 토큰을 보라고 하지 않는다
                    format!("인프라 파일이 이미 개발 코드 저장소의 기준 가지에 들어 있습니다(올릴 변경이 없음). 배포 준비를 마쳤습니다. 설계를 바꾸면 [{infra}]에서 다시 만들어 확인하십시오")
                } else if pr.change_url.is_empty() && !applied {
                    let why = if pr.error.trim().is_empty() { "까닭을 받지 못했습니다".to_string() } else { pr.error.trim().to_string() };
                    if pr.branch.trim().is_empty() {
                        format!("인프라 파일을 개발 코드 저장소에 올리지 못했습니다({why}). [{infra}]에서 다시 올리십시오")
                    } else {
                        format!("가지는 올렸지만 PR을 만들지 못했습니다({why}). [{infra}]에서 다시 올리십시오")
                    }
                } else if stale == Some(InfraStale::Files) {
                    format!("마지막으로 올린 뒤 인프라 파일이 바뀌었습니다. [{infra}]에서 다시 올리십시오")
                } else if stale == Some(InfraStale::Design) {
                    let basis = |v: &str| version_name(if v.trim().is_empty() { "work" } else { v.trim() });
                    format!("마지막으로 올린 뒤 설계가 바뀌었습니다(올린 기준 {} · 지금 {}). [{infra}]에서 지금 기준의 인프라 파일을 다시 만들어 올리십시오", basis(&pr.version), basis(&r.version))
                } else {
                    "올린 인프라 PR을 리뷰하고 병합하십시오. 병합하면 배포 준비가 끝납니다".into()
                }
            }
        }
    };
    let pr = r.last_pr.as_ref().filter(|pr| pr.change_url.starts_with("https://") || pr.change_url.starts_with("http://")).map(|pr| {
        let label = if pr.change_number.is_empty() { "PR 열기".to_string() } else { format!("PR #{} 열기", pr.change_number) };
        (label, pr.change_url.clone())
    });
    InfraCardText { badges, next, pr }
}

// ---- 새 리빌드 프로젝트 마법사 --------------------------------------------------------

/// 마법사의 단계: 1 이름 → 2 기존 코드 → 3 설계 작업 폴더 → 4 만들고 분석 시작
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    Name,
    Legacy,
    Design,
    Start,
}

impl WizardStep {
    pub const ALL: [WizardStep; 4] = [WizardStep::Name, WizardStep::Legacy, WizardStep::Design, WizardStep::Start];

    pub fn number(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0) + 1
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Name => "이름",
            Self::Legacy => "기존 코드",
            Self::Design => "설계 작업 폴더",
            Self::Start => "만들고 분석 시작",
        }
    }
    pub fn next(self) -> Option<Self> {
        Self::ALL.get(self.number()).copied()
    }
    pub fn prev(self) -> Option<Self> {
        self.number().checked_sub(2).and_then(|ix| Self::ALL.get(ix).copied())
    }
}

/// 기존 코드를 어디서 가져오는지. Git 저장소의 쓰임은 늘 AS-IS 코드다
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LegacyKind {
    /// 이 컴퓨터의 폴더(분석은 이 컴퓨터에서 읽는다. 원격 서버에도 결과만 보낸다)
    #[default]
    Folder,
    Git,
}

/// 설계 작업 폴더를 어떻게 정하는지
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesignChoice {
    /// 이 컴퓨터 서버: 앱이 앱 폴더 안에 새 빈 폴더를 만든다. 원격 서버: 폴더 없이 만들고 설계 원본은 [저장소]에서 Git 설계 저장소로 연결한다
    #[default]
    Auto,
    /// 이 컴퓨터 서버: 고른 빈 폴더(기존 코드 폴더는 막는다). 원격 서버: 서버 컴퓨터의 폴더 경로
    Folder,
}

/// 마법사에 적은 값(입력 칸에서 읽은 것). 토큰이 들어 있어 `Debug` 로 찍지 않는다(시험 실패 글이나 개발용 로그에 토큰이 남지 않게)
#[derive(Clone, Default, PartialEq)]
pub struct WizardValues {
    pub name: String,
    pub slug: String,
    pub legacy: LegacyKind,
    pub folder: String,
    /// 고른 Git 호스트(번호, 종류)
    pub git_host: Option<(String, String)>,
    /// 고른 Git 호스트의 저장소 주소 앞부분(예: https://github.com). 저장소 칸에 전체 주소를 붙여 넣어도 받는다
    pub git_base_url: String,
    pub git_token: String,
    pub git_email: String,
    pub git_path: String,
    pub git_branch: String,
    pub design: DesignChoice,
    pub design_folder: String,
}

/// 기존 코드 폴더로 적은 곳의 문제(이 컴퓨터의 폴더다)
fn legacy_folder_problem(path: &str, local: bool) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return Some("기존 코드 폴더를 [폴더 고르기]로 고르거나 전체 경로를 적으십시오.".into());
    }
    let dir = Path::new(path);
    if !dir.is_absolute() {
        return Some("기존 코드 폴더는 전체 경로로 적으십시오(예: /Users/나/legacy/order-admin).".into());
    }
    if !dir.is_dir() {
        return Some("그 폴더가 없습니다. [폴더 고르기]로 이 컴퓨터의 기존 코드 폴더를 고르십시오.".into());
    }
    if resume::saved_design(dir).is_some() {
        return Some(if local {
            "저장된 설계가 있습니다. 2단계에서 폴더를 다시 확인하고 이어서 작업하세요."
        } else {
            "팀 서버에서는 이 컴퓨터의 설계 폴더를 직접 열 수 없습니다. 프로젝트 목록에서 기존 프로젝트를 열거나 이 컴퓨터의 서버에 로그인하세요."
        }.into());
    }
    if dir.join("design").is_dir() && dir.join("versions").is_dir() {
        return Some("이 FEEDEV 설계 작업 폴더에는 저장된 작업본이나 버전이 없습니다. 기존 코드 폴더를 고르거나 [빈 프로젝트 만들기]에서 이 폴더를 연결하세요.".into());
    }
    None
}

/// 저장소 칸에 적은 것을 서버가 받는 꼴(소유자/이름)로 다듬는다: 고른 호스트의 주소로 시작하면 그 앞부분을 떼고, 앞뒤 빗금과 끝의 .git 을 뗀다
fn repo_path_normalized(path: &str, base_url: &str) -> String {
    let mut path = path.trim();
    let base = base_url.trim().trim_end_matches('/');
    if !base.is_empty()
        && let Some(rest) = path.strip_prefix(base)
    {
        path = rest;
    }
    path.trim_matches('/').trim_end_matches(".git").trim_end_matches('/').to_string()
}

/// Git 저장소 경로가 서버 규칙에 맞지 않으면 그 까닭(서버 `githost::clean_repo_path` 와 같은 규칙: '소유자/이름', GitLab은 '묶음/하위 묶음/이름'까지).
/// 프로젝트를 만든 뒤 저장소 넣기에서 막히지 않게 [다음]에서 미리 본다
fn repo_path_problem(path: &str, base_url: &str, provider: &str) -> Option<&'static str> {
    let path = repo_path_normalized(path, base_url);
    if path.contains("://") || path.starts_with("git@") {
        return Some("고른 Git 호스트에 있는 저장소만 넣을 수 있습니다. 저장소는 소유자/이름 꼴로 적으십시오. 예: acme/order-admin");
    }
    let segments: Vec<&str> = path.split('/').collect();
    let max = if provider == "gitlab" { 20 } else { 2 };
    let ok_segment = |s: &&str| !s.is_empty() && s.len() <= 100 && !s.starts_with(['-', '.']) && !s.ends_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    (segments.len() < 2 || segments.len() > max || !segments.iter().all(ok_segment)).then_some("저장소는 소유자/이름 꼴로 적으십시오. 예: acme/order-admin")
}

/// 가지 이름이 서버 규칙(`gitcmd::valid_branch`)에 맞는지. 비우면 저장소의 기본 가지를 쓴다
fn branch_ok(name: &str) -> bool {
    let name = name.trim();
    name.is_empty()
        || (name.len() <= 200
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
            && !name.starts_with(['-', '/', '.'])
            && !name.ends_with(['/', '.'])
            && !name.ends_with(".lock")
            && !name.contains("..")
            && !name.contains("//")
            && !name.contains("/."))
}

/// 주소 칸을 사람이 고쳤는지: 이름에서 만든 후보와 다른 값이 적혀 있다. 비우거나 후보와 같으면 이름을 고칠 때 주소도 따라 바뀐다
pub fn slug_touched(slug: &str, name: &str) -> bool {
    let now = slug.trim();
    !now.is_empty() && now != slug_from_name(name)
}

/// 그 단계에서 [다음](마지막 단계는 [만들고 분석 시작])을 막는 까닭. `local` 은 이 컴퓨터의 서버에 붙어 있는지(설계 폴더를 이 컴퓨터에서 미리 볼 수 있다).
/// 마지막 단계는 앞 단계를 모두 다시 본다
pub fn wizard_problem(step: WizardStep, v: &WizardValues, local: bool) -> Option<String> {
    match step {
        WizardStep::Name => {
            if v.name.trim().is_empty() {
                return Some("이름을 적으십시오".into());
            }
            customer_text_problem(v.name.trim(), "프로젝트 이름").or_else(|| slug_problem(v.slug.trim()).map(str::to_string))
        }
        WizardStep::Legacy => match v.legacy {
            LegacyKind::Folder => legacy_folder_problem(&v.folder, local),
            LegacyKind::Git => {
                let Some((_, provider)) = &v.git_host else { return Some("Git 호스트를 고르십시오. 목록이 비어 있으면 시스템 관리자가 [Git 호스트]에서 먼저 넣어야 합니다.".into()) };
                if v.git_token.trim().is_empty() {
                    return Some("저장소를 받아 올 토큰을 적으십시오(읽기 권한이면 됩니다).".into());
                }
                if provider == "bitbucket" && v.git_email.trim().is_empty() {
                    return Some("Bitbucket 토큰은 Atlassian 계정 이메일과 함께 씁니다. 이메일을 적으십시오.".into());
                }
                if let Some(problem) = repo_path_problem(&v.git_path, &v.git_base_url, provider) {
                    return Some(problem.into());
                }
                (!branch_ok(&v.git_branch)).then(|| "가지 이름이 맞지 않습니다. 영문·숫자와 . _ - / 만 씁니다(비우면 저장소의 기본 가지).".to_string())
            }
        },
        WizardStep::Design => match (v.design, local) {
            (DesignChoice::Auto, _) => None,
            (DesignChoice::Folder, true) => {
                let path = v.design_folder.trim();
                if path.is_empty() {
                    return Some("설계 작업 폴더를 고르거나, '앱이 새 빈 폴더를 만듦'을 고르십시오.".into());
                }
                if let Some(problem) = design_folder_problem(path) {
                    return Some(problem);
                }
                (v.legacy == LegacyKind::Folder && !v.folder.trim().is_empty() && crate::analysis_page::folders_overlap(Path::new(path), Path::new(v.folder.trim())))
                    .then(|| "설계 작업 폴더가 기존 코드 폴더와 같거나 한쪽이 다른 쪽 안에 있습니다. 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오.".to_string())
            }
            (DesignChoice::Folder, false) => {
                let path = v.design_folder.trim();
                (path.is_empty() || !(path.starts_with('/') || path.chars().nth(1) == Some(':')))
                    .then(|| "서버 컴퓨터의 설계 작업 폴더를 전체 경로로 적으십시오. 모르면 '폴더 없이 만들기'를 고르고 [저장소]에서 Git 설계 저장소를 연결하십시오.".to_string())
            }
        },
        WizardStep::Start => [WizardStep::Name, WizardStep::Legacy, WizardStep::Design].into_iter().find_map(|s| wizard_problem(s, v, local)),
    }
}

/// 서버가 만들기를 막은 까닭이 어느 단계의 값 때문인지(그 단계로 돌아가 고치게 한다): 이름 · 주소, 설계 작업 폴더. 모르면 마지막 단계에 머문다
pub fn wizard_step_for_error(err: &str) -> WizardStep {
    if project_text_field(err).is_some() || err.contains("프로젝트 주소") {
        WizardStep::Name
    } else if err.contains("기존 코드 저장소로 보입니다") || err.contains("설계 작업 폴더") || err.contains("폴더가 없") {
        WizardStep::Design
    } else {
        WizardStep::Start
    }
}

/// 만들 때 서버에 보낼 설계 작업 폴더. 비우면 이 컴퓨터 서버는 앱 폴더 안에 새 폴더를 만들고, 원격 서버는 폴더 없이 만든다
pub fn wizard_root_path(v: &WizardValues) -> String {
    match v.design {
        DesignChoice::Auto => String::new(),
        DesignChoice::Folder => v.design_folder.trim().to_string(),
    }
}

/// [만들고 분석 시작]을 막는 첫 단계와 그 까닭(앞 단계부터 본다). 마법사는 그 단계로 옮겨 칸을 고치게 한다
/// (예: 서버가 막은 뒤 지운 토큰은 2단계 기존 코드의 토큰 칸에서 다시 적는다)
pub fn wizard_first_problem(v: &WizardValues, local: bool) -> Option<(WizardStep, String)> {
    [WizardStep::Name, WizardStep::Legacy, WizardStep::Design].into_iter().find_map(|step| wizard_problem(step, v, local).map(|problem| (step, problem)))
}

/// 서버가 만들기를 막았을 때 마법사에 보일 글. Git 저장소로 받으면 적어 둔 토큰을 지우므로 다시 보내기 전에 어디서 다시 적는지 덧붙인다
pub fn wizard_retry_problem(err: &str, legacy: LegacyKind) -> String {
    match legacy {
        LegacyKind::Git => format!("{err} 적어 둔 토큰은 지웠습니다. 다시 보내기 전에 2단계 {}에서 토큰을 다시 적으십시오.", WizardStep::Legacy.title()),
        LegacyKind::Folder => err.to_string(),
    }
}

/// 3단계에서 직접 고른 설계 작업 폴더를 검사한 열쇠: 이 값이 같으면 앞서 뒤에서 본 결과를 그대로 쓴다(기존 코드 폴더와 겹치는지도 보므로 그 폴더도 넣는다)
pub fn design_check_key(v: &WizardValues) -> (String, String) {
    (v.design_folder.trim().to_string(), if v.legacy == LegacyKind::Folder { v.folder.trim().to_string() } else { String::new() })
}

/// 3단계 폴더 칸 아래에 보일 경고: 뒤에서 본 결과가 지금 칸의 값으로 본 것일 때만 보인다(그리는 동안에는 폴더를 읽지 않는다)
pub fn cached_design_warning<'a>(checked: Option<&'a ((String, String), Option<String>)>, now: &(String, String)) -> Option<&'a str> {
    checked.filter(|(key, _)| key == now && !now.0.is_empty()).and_then(|(_, warning)| warning.as_deref())
}

/// 마법사가 넣은 AS-IS 저장소를 기다리는 한 번: 받았으면 `Some(Ok)`, 받지 못했으면 `Some(Err(까닭))`, 아직 받는 중이면 `None`
fn repo_wait_step(repo: Option<&ProjectRepo>) -> Option<Result<(), String>> {
    match repo {
        Some(r) if r.state == "ready" => Some(Ok(())),
        Some(r) if r.state == "error" => {
            let why = if r.error.trim().is_empty() { "까닭을 받지 못했습니다".to_string() } else { r.error.trim().to_string() };
            Some(Err(format!("AS-IS 저장소 {}를 받아 오지 못했습니다({why}). [{}]에서 토큰과 경로를 확인해 [동기화]한 뒤 [{}]에서 분석하십시오.", r.path, menu_label("repos"), menu_label("analysis"))))
        }
        Some(_) => None,
        None => Some(Err(format!("넣은 AS-IS 저장소가 목록에 없습니다. [{}]에서 확인하십시오.", menu_label("repos")))),
    }
}

/// 마법사가 넣은 AS-IS 저장소를 서버가 받아 올 때까지 기다린다(2초마다, 10분까지). 뒤쪽 실행기에서 부른다
fn wait_for_repo(api: &Api, slug: &str, id: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        let git = api.project_git(slug)?;
        if let Some(done) = repo_wait_step(git.repos.iter().find(|r| r.id == id)) {
            return done;
        }
        if Instant::now() > deadline {
            return Err(format!("AS-IS 저장소를 10분 안에 받아 오지 못했습니다. [{}]에서 상태를 확인한 뒤 [{}]에서 분석하십시오.", menu_label("repos"), menu_label("analysis")));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ---- 앱이 시작할 때 PATH 넓히기 ---------------------------------------------------------

/// Finder로 연 앱은 PATH가 짧아 Homebrew·Docker Desktop 등의 도구(mvn · gradle · docker 등)를 찾지 못한다.
/// 도구가 흔히 설치되는 폴더(`agents::search_dirs`)를 PATH 뒤에 더한 값. 이미 PATH에 있거나 없는 폴더는 건너뛴다. 더할 것이 없으면 없다
pub fn widened_path(current: Option<&OsStr>, extra: &[PathBuf]) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = current.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    let before = dirs.len();
    for dir in extra {
        if dir.is_dir() && !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    (dirs.len() > before).then(|| std::env::join_paths(dirs).ok()).flatten()
}

/// `agents::search_dirs` 에 없지만 도구가 흔히 설치되는 폴더: Docker Desktop(사용자 설치 ~/.docker/bin, 앱 안의 CLI 폴더)과 SDKMAN(Java · Maven · Gradle)
fn extra_tool_dirs(home: &Path) -> Vec<PathBuf> {
    let mut found = vec![home.join(".docker/bin"), PathBuf::from("/Applications/Docker.app/Contents/Resources/bin")];
    found.extend(["java", "maven", "gradle"].map(|tool| home.join(".sdkman/candidates").join(tool).join("current/bin")));
    found
}

/// 앱이 시작할 때 한 번 부른다(main 의 맨 앞, 다른 줄기를 띄우기 전). 그 뒤로 인프라 · 개발환경 점검도 넓힌 PATH에서 도구를 찾는다. 밖으로 보내는 것은 없다
pub fn widen_path_for_tools() {
    let mut tool_dirs = crate::agents::search_dirs();
    tool_dirs.extend(extra_tool_dirs(&dirs::home_dir().unwrap_or_default()));
    if let Some(path) = widened_path(std::env::var_os("PATH").as_deref(), &tool_dirs) {
        // SAFETY: 앱이 시작하자마자 다른 줄기를 띄우기 전에 한 번만 부른다(다른 줄기가 환경 변수를 읽는 중일 수 없다)
        unsafe { std::env::set_var("PATH", path) };
    }
}

// ---- 입력 미리 검사(서버와 같은 규칙) -------------------------------------------------

fn valid_email(email: &str) -> bool {
    let email = email.trim();
    email.len() <= 200 && !email.contains(char::is_whitespace) && email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.'))
}

/// 처음 설정에서 보내기 전에 고칠 것
fn setup_problem(name: &str, email: &str, password: &str, confirm: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("이름을 적으십시오");
    }
    if !valid_email(email) {
        return Some("이메일 형식이 맞지 않습니다. 예: name@example.com");
    }
    if password.chars().count() < 10 {
        return Some("비밀번호는 10자 이상이어야 합니다");
    }
    if password != confirm {
        return Some("두 번 적은 비밀번호가 서로 다릅니다");
    }
    None
}

/// 프로젝트 주소가 서버 규칙(영문 소문자로 시작, 소문자·숫자·붙임표, 40자까지)에 맞지 않으면 그 까닭
fn slug_problem(slug: &str) -> Option<&'static str> {
    if slug.is_empty() {
        return Some("주소를 적으십시오");
    }
    if !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Some("주소에는 영문 소문자·숫자·붙임표(-)만 씁니다");
    }
    if !slug.as_bytes()[0].is_ascii_lowercase() {
        return Some("주소는 영문 소문자로 시작해야 합니다");
    }
    if slug.len() > 40 {
        return Some("주소는 40자까지입니다");
    }
    None
}

/// 이름에서 주소 후보를 만든다: 영문·숫자만 소문자로 살리고 나머지는 붙임표 하나로. 영문 글자가 없으면 빈 글
fn slug_from_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut slug: String = out.trim_start_matches(|c: char| !c.is_ascii_lowercase()).chars().take(40).collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

// ---- 이 컴퓨터에 기억해 두는 것(서버 주소와 이메일. 비밀번호와 토큰은 두지 않는다) ---------------

#[derive(Serialize, Deserialize, Default)]
struct Remembered {
    server: String,
    email: String,
}

fn remembered_path() -> Option<PathBuf> {
    Some(local_server::app_dir().join("login.json"))
}
fn load_remembered() -> Remembered {
    remembered_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn save_remembered(value: &Remembered) {
    if let Some(path) = remembered_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(value).unwrap_or_default());
    }
}

// ---- 맨 바깥 ---------------------------------------------------------------

enum Screen {
    Login(Entity<LoginView>),
    Main(Entity<MainView>),
}

pub struct AppView {
    screen: Screen,
    _subscription: Subscription,
    theme: local_settings::ThemePreference,
    _appearance: Subscription,
    #[cfg(target_os = "macos")]
    reveal: Option<Task<()>>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = local_settings::load();
        let theme = settings.ui.theme;
        local_settings::apply_appearance(&settings, Some(window.appearance()), cx);
        let _appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme == local_settings::ThemePreference::System {
                this.apply_theme(window, cx);
            }
        });
        let (screen, _subscription) = Self::login_screen(window, cx);
        Self {
            screen, _subscription, theme, _appearance,
            #[cfg(target_os = "macos")]
            reveal: None,
        }
    }

    fn login_screen(window: &mut Window, cx: &mut Context<Self>) -> (Screen, Subscription) {
        let login = cx.new(|cx| LoginView::new(window, cx));
        let sub = cx.subscribe_in(&login, window, |this, _, event: &LoggedIn, window, cx| {
            let (api, me) = (event.api.clone(), event.me.clone());
            let main = cx.new(|cx| MainView::new(api, me, window, cx));
            this._subscription = cx.subscribe_in(&main, window, |this, _, _: &LoggedOut, window, cx| {
                let (screen, sub) = Self::login_screen(window, cx);
                this.screen = screen;
                this._subscription = sub;
                cx.notify();
            });
            this.screen = Screen::Main(main);
            cx.notify();
        });
        (Screen::Login(login), sub)
    }
}

impl Render for AppView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.screen {
            Screen::Login(view) => view.clone().into_any_element(),
            Screen::Main(view) => view.clone().into_any_element(),
        };
        v_flex().size_full().bg(cx.theme().background).text_color(cx.theme().foreground)
            .child(self.theme_title_bar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

// ---- 로그인 ---------------------------------------------------------------

pub struct LoggedIn {
    api: Api,
    me: Me,
}

/// 이 컴퓨터의 서버가 어떤 상태인지
enum Local {
    /// 쓰지 않는다(다른 서버 주소를 적었거나, 앱에 서버가 들어 있지 않다)
    Off,
    /// 처음 열었고 떠 있는 서버도 없다: 이 컴퓨터에서 시작할지 팀 서버에 로그인할지 고른다(아직 서버를 띄우지 않았고 DB도 만들지 않았다)
    Choose,
    Starting,
    Ready { started: bool },
    Failed(String),
}

pub struct LoginView {
    server: Entity<InputState>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    // 처음 설정(첫 관리자 계정 만들기)에만 쓰는 칸
    name: Entity<InputState>,
    confirm: Entity<InputState>,
    local: Local,
    /// 서버에 계정이 하나도 없다
    needs_setup: bool,
    /// 처음 설정을 할 수 있는 표. 이 앱이 띄운 서버일 때만 있다
    setup_token: Option<String>,
    /// 처음 설정 대신 다른 서버(팀 서버)에 로그인하기로 했다
    skip_setup: bool,
    /// 마지막으로 확인한 서버 주소. 칸의 주소가 이것과 다를 때만 다시 확인한다
    checked_server: String,
    /// 앱 묶음에 서버가 들어 있다(이 컴퓨터에서 시작할 수 있다)
    bundled: bool,
    busy: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LoggedIn> for LoginView {}

impl LoginView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = load_remembered();
        // 처음 여는 것이면(기억한 서버가 없으면) 이 컴퓨터에 서버를 띄우기 전에 어디서 시작할지 묻는다.
        // 개발 중 확인용 환경 변수로 띄웠으면 묻지 않는다
        let dev_driven = cfg!(debug_assertions) && ["FEEDEV_DEV_SERVER", "FEEDEV_DEV_PASSWORD"].iter().any(|key| std::env::var_os(key).is_some());
        let first_run = saved.server.is_empty() && !dev_driven;
        let server = cx.new(|cx| InputState::new(window, cx).placeholder("https://feedev.example.com").default_value(if saved.server.is_empty() { local_server::url() } else { saved.server }));
        let email = cx.new(|cx| InputState::new(window, cx).placeholder("이메일").default_value(saved.email));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("비밀번호(10자 이상)").masked(true));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("이름"));
        let confirm = cx.new(|cx| InputState::new(window, cx).placeholder("비밀번호를 한 번 더").masked(true));
        let submit_on_enter = |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(window, cx);
            }
        };
        // 서버 주소를 고치면 Enter를 누르거나 칸을 떠날 때 다시 확인한다
        let recheck_on_leave = |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.recheck_server(window, cx);
            }
        };
        let _subscriptions = vec![
            cx.subscribe_in(&server, window, recheck_on_leave),
            cx.subscribe_in(&email, window, submit_on_enter),
            cx.subscribe_in(&password, window, submit_on_enter),
            cx.subscribe_in(&confirm, window, submit_on_enter),
        ];
        // 개발 중에 화면을 손으로 거치지 않고 확인할 때만 쓴다. 배포용 빌드에는 들어가지 않는다
        #[cfg(debug_assertions)]
        for (input, key) in [(&server, "FEEDEV_DEV_SERVER"), (&email, "FEEDEV_DEV_EMAIL"), (&password, "FEEDEV_DEV_PASSWORD"), (&confirm, "FEEDEV_DEV_PASSWORD"), (&name, "FEEDEV_DEV_SETUP_NAME")] {
            if let Ok(v) = std::env::var(key) {
                input.update(cx, |state, cx| state.set_value(v, window, cx));
            }
        }
        let mut this = Self {
            server,
            email,
            password,
            name,
            confirm,
            local: Local::Off,
            needs_setup: false,
            setup_token: None,
            skip_setup: false,
            checked_server: String::new(),
            bundled: local_server::has_bundle(),
            busy: false,
            error: None,
            _subscriptions,
        };
        if first_run { this.find_local(window, cx) } else { this.prepare_local(window, cx) }
        this
    }

    /// 처음 열 때: 이 컴퓨터에 떠 있는 서버만 찾는다. 없으면 어디서 시작할지 고르게 한다(서버를 띄우거나 DB를 만들지 않는다)
    fn find_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local = Local::Starting;
        self.checked_server = local_server::url();
        ui::run_in(window, cx, local_server::running, |this, res, _, _| match res {
            Ok(Some(ready)) => {
                this.needs_setup = ready.status.needs_setup;
                this.setup_token = ready.setup_token;
                this.local = Local::Ready { started: false };
            }
            Ok(None) => this.local = if this.bundled { Local::Choose } else { Local::Off },
            Err(err) => this.local = Local::Failed(err),
        });
    }

    /// [이 컴퓨터에서 시작]: 이 컴퓨터의 서버를 띄운다. FEEDEV가 쓸 DB가 없으면 이때 만든다
    fn start_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = local_server::url();
        self.server.update(cx, |state, cx| state.set_value(url, window, cx));
        self.skip_setup = false;
        self.needs_setup = false;
        self.setup_token = None;
        self.prepare_local(window, cx);
        cx.notify();
    }

    /// [팀 서버에 로그인]: 처음 설정을 닫고, 서버 주소를 적는 로그인 화면으로 바꾼다
    fn team_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.skip_setup = true;
        self.local = Local::Off;
        self.error = None;
        self.checked_server.clear();
        self.server.update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// 서버 주소 칸에서 Enter를 누르거나 칸을 떠났을 때, 주소가 바뀌었으면 그 서버를 다시 확인한다
    fn recheck_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.server.read(cx).value().trim().to_string();
        if now == self.checked_server || matches!(self.local, Local::Starting) {
            return;
        }
        self.needs_setup = false;
        self.setup_token = None;
        self.skip_setup = false;
        self.error = None;
        self.prepare_local(window, cx);
        cx.notify();
    }

    /// 서버 주소가 이 컴퓨터를 가리키면, 서버가 떠 있는지 보고 없으면 앱에 든 서버를 띄운다.
    fn prepare_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let server = self.server.read(cx).value().to_string();
        self.checked_server = server.trim().to_string();
        if client::clean_server(&server).ok().as_deref() != Some(local_server::url().as_str()) {
            self.local = Local::Off;
            return self.dev_submit(window, cx);
        }
        self.local = Local::Starting;
        self.error = None;
        ui::run_in(window, cx, local_server::ensure, |this, res, window, cx| {
            match res {
                Ok(Some(ready)) => {
                    this.needs_setup = ready.status.needs_setup;
                    this.setup_token = ready.setup_token;
                    this.local = Local::Ready { started: ready.started };
                }
                Ok(None) => this.local = Local::Off,
                Err(err) => this.local = Local::Failed(err),
            }
            this.dev_submit(window, cx);
        });
    }

    /// 개발 중 확인용: 비밀번호를 환경 변수로 줬으면 서버가 준비된 뒤 바로 제출한다. 배포용 빌드에서는 아무 일도 하지 않는다
    fn dev_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if std::env::var_os("FEEDEV_DEV_PASSWORD").is_some() && !matches!(self.local, Local::Starting | Local::Failed(_)) {
            eprintln!("[dev] 로그인 화면: 처음 설정 {} · 표 {}", self.needs_setup, self.setup_token.is_some());
            cx.defer_in(window, |this, window, cx| this.submit(window, cx));
        }
        let _ = (window, cx);
    }

    fn in_setup(&self) -> bool {
        self.needs_setup && self.setup_token.is_some() && !self.skip_setup
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || matches!(self.local, Local::Starting | Local::Choose) {
            return;
        }
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let (server, email, password) = (value(&self.server), value(&self.email), value(&self.password));
        // 처음 설정: 첫 관리자 계정을 만들고 그대로 들어간다. 서버에 보내기 전에 형식을 먼저 본다
        let setup = match (self.in_setup(), &self.setup_token) {
            (true, Some(token)) => {
                if let Some(problem) = setup_problem(&value(&self.name), &email, &password, &value(&self.confirm)) {
                    self.error = Some(problem.into());
                    return cx.notify();
                }
                Some(SetupRequest { token: token.clone(), email: email.trim().to_string(), name: value(&self.name).trim().to_string(), password: password.clone() })
            }
            _ => {
                if email.trim().is_empty() || password.is_empty() {
                    self.error = Some("이메일과 비밀번호를 적으십시오".into());
                    return cx.notify();
                }
                None
            }
        };
        let setting_up = setup.is_some();
        self.busy = true;
        self.error = None;
        cx.notify();
        ui::run_in(
            window,
            cx,
            move || {
                let (api, _) = match setup {
                    Some(body) => client::setup(&server, &body)?,
                    None => client::login(&server, &email, &password)?,
                };
                let me = api.me()?;
                save_remembered(&Remembered { server: api.server.to_string(), email: me.user.email.clone() });
                Ok((api, me))
            },
            move |this, res, window, cx| {
                this.busy = false;
                // 들어갔거나 로그인이 실패했으면 적어 둔 비밀번호를 지운다.
                // 처음 설정이 서버에서 막힌 것(형식 오류 등)이면 고쳐서 다시 보내게 남겨 둔다
                if res.is_ok() || !setting_up {
                    for input in [&this.password, &this.confirm] {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                }
                match res {
                    Ok((api, me)) => cx.emit(LoggedIn { api, me }),
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 로그인 실패: {err}");
                        this.error = Some(err)
                    }
                }
            },
        );
    }
}

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let starting = matches!(self.local, Local::Starting);
        let mut form = v_flex().w(px(400.)).gap_4().child(div().text_2xl().font_bold().child("FEEDEV"));
        // 처음 열었을 때: 이 컴퓨터에 서버와 DB를 만들기 전에 어디서 시작할지 고른다
        if matches!(self.local, Local::Choose) {
            form = form
                .child(
                    v_flex()
                        .gap_1()
                        .child(Button::new("start-here").primary().icon(IconName::HardDrive).label("이 컴퓨터에서 시작").on_click(cx.listener(|this, _, window, cx| this.start_here(window, cx))))
                        .child(note("로컬 서버를 시작하고 PostgreSQL DB와 관리자 계정을 만듭니다.", cx)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(Button::new("team-login").icon(IconName::Network).label("팀 서버에 로그인").on_click(cx.listener(|this, _, window, cx| this.team_login(window, cx))))
                        .child(note("팀에서 받은 서버 주소와 계정으로 접속합니다.", cx)),
                );
            return v_flex().size_full().items_center().justify_center().child(form);
        }
        if self.in_setup() {
            form = form
                .child(note("프로젝트와 사용자 계정을 관리할 첫 관리자 계정을 만드세요.", cx))
                .child(field("이름", Input::new(&self.name), cx))
                .child(field("이메일", Input::new(&self.email), cx))
                .child(field("비밀번호", Input::new(&self.password), cx))
                .child(field("비밀번호 확인", Input::new(&self.confirm), cx));
        } else {
            form = form
                .child(field("서버 주소", Input::new(&self.server), cx))
                .child(field("이메일", Input::new(&self.email), cx))
                .child(field("비밀번호", Input::new(&self.password), cx));
        }
        match &self.local {
            Local::Starting => form = form.child(note("이 컴퓨터의 서버를 준비하는 중입니다. 처음에는 조금 걸립니다.", cx)),
            Local::Ready { started: true } if !self.in_setup() => form = form.child(note("이 컴퓨터의 서버를 띄웠습니다. 앱을 닫으면 함께 꺼집니다.", cx)),
            Local::Failed(err) => {
                form = form.child(error_banner(err, cx)).child(ui::row().child(Button::new("retry-local").small().label("다시 시도").on_click(cx.listener(|this, _, window, cx| {
                    this.prepare_local(window, cx);
                    cx.notify();
                }))));
            }
            _ => {}
        }
        if self.needs_setup && self.setup_token.is_none() && !starting {
            form = form.child(note("이 서버에는 아직 계정이 없습니다. 서버에서 관리자 계정을 먼저 만들어야 합니다(feedev-server user-add --system-admin).", cx));
        }
        let label = match (self.busy, self.in_setup()) {
            (true, _) => "확인하는 중",
            (false, true) => "계정 만들고 시작",
            (false, false) => "로그인",
        };
        let in_setup = self.in_setup();
        // 지금 적힌 주소가 이 컴퓨터의 서버가 아니고 앱에 서버가 들어 있으면, 이 컴퓨터에서 시작하는 길도 둔다
        let other_server = client::clean_server(&self.server.read(cx).value()).ok().as_deref() != Some(local_server::url().as_str());
        form.children(self.error.as_ref().map(|e| error_banner(e, cx)))
            .child(Button::new("login").primary().label(label).loading(self.busy).disabled(self.busy || starting).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
            .when(in_setup, |form| {
                // 팀 서버에 붙으려는 사람이 쓰지 않을 이 컴퓨터의 관리자 계정부터 만들지 않게 한다
                form.child(
                    ui::row()
                        .child(Button::new("to-team").small().ghost().icon(IconName::Network).label("팀 서버에 로그인").on_click(cx.listener(|this, _, window, cx| this.team_login(window, cx)))),
                )
            })
            .when(!in_setup && self.bundled && other_server && !starting, |form| {
                form.child(ui::row().child(Button::new("to-local").small().ghost().icon(IconName::HardDrive).label("이 컴퓨터에서 시작").tooltip("로컬 서버 시작").on_click(cx.listener(|this, _, window, cx| this.start_here(window, cx)))))
            })
            .map(|form| v_flex().size_full().items_center().justify_center().child(form))
    }
}

// ---- 로그인한 뒤 ------------------------------------------------------------

pub struct LoggedOut;

enum Page {
    Projects,
    Users(Entity<UsersView>),
    Account(Entity<AccountView>),
    /// 이 컴퓨터의 연결 설정(서버와 무관하다)
    LocalLlm(Entity<LlmSettingsView>),
    LocalAgents(Entity<AgentSettingsView>),
    GitHosts(Entity<GitHostsView>),
    Repos(Entity<ReposView>),
    Overview,
    Review(Entity<ReviewView>),
    Feedback(Entity<FeedbackView>),
    /// 검토에서 작업으로 전환할 때만 이전 검토 화면을 잠시 보관한다. 다른 메뉴로 떠나면 함께 닫힌다.
    Work { view: Entity<WorkView>, review: Option<Entity<ReviewView>> },
    Files(Entity<FilesView>),
    Analysis(Entity<AnalysisView>),
    Develop(Entity<DevelopView>),
    Infra(Entity<InfraView>),
    DevEnv(Entity<DevEnvView>),
    Members(Entity<MembersView>),
    Settings(Entity<SettingsView>),
    /// 다음 단계에서 만들 기능
    Planned(MenuItem),
}

/// [고급] 빈 프로젝트 직접 만들기 폼(주소 · 이름 · 설계 작업 폴더 · 설명)
struct NewProject {
    /// [폴더·설명 추가]를 펼쳤는지(설계 작업 폴더 · 설명 칸)
    show_options: bool,
    slug: Entity<InputState>,
    name: Entity<InputState>,
    root: Entity<InputState>,
    description: Entity<InputState>,
    /// 주소를 사람이 고쳤다(그동안은 이름에서 주소 후보를 만들지 않는다)
    slug_touched: bool,
    /// 적거나 고른 설계 작업 폴더의 문제(기존 코드 폴더 등). 있으면 [만들기]를 막는다
    root_warning: Option<String>,
    /// 서버가 이름·설명 때문에 받지 않았을 때 그 칸 아래에 보일 문구(칸을 고치면 지운다)
    name_error: Option<String>,
    description_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// 새 리빌드 프로젝트 마법사(기본 흐름): 이름 → 기존 코드 → 설계 작업 폴더 → [만들고 분석 시작]
struct RebuildWizard {
    step: WizardStep,
    name: Entity<InputState>,
    slug: Entity<InputState>,
    /// 주소를 사람이 고쳤다(그동안은 이름에서 주소 후보를 만들지 않는다)
    slug_touched: bool,
    legacy: LegacyKind,
    /// 이 컴퓨터의 기존 코드 폴더. [폴더 고르기]로 채우거나 직접 적는다(자동화 · 접근성용)
    folder: Entity<InputState>,
    /// 2단계에서 선택한 폴더와 일치하는 프로젝트 또는 저장된 설계. 현재 경로의 결과만 표시한다.
    folder_checked: Option<(String, client::Res<FolderUse>)>,
    folder_checking: bool,
    /// 쓸 수 있는 Git 호스트(시스템 관리자가 정한 것)와 고른 것
    hosts: Vec<GitHost>,
    host: usize,
    git_token: Entity<InputState>,
    git_email: Entity<InputState>,
    git_path: Entity<InputState>,
    git_branch: Entity<InputState>,
    design: DesignChoice,
    design_folder: Entity<InputState>,
    /// [다음] · [만들고 분석 시작]을 막은 까닭(그 단계 아래에 보인다)
    problem: Option<String>,
    /// 이 마법사의 번호(열 때마다 새로 받는다). 늦게 온 [만들고 분석 시작]의 응답이 다시 연 마법사를 고치지 않게 견준다
    seq: u64,
    /// 3단계에서 직접 고른 설계 작업 폴더를 뒤에서 본 결과(본 값의 열쇠, 경고). 그리기는 이 값만 읽는다
    design_checked: Option<((String, String), Option<String>)>,
    /// 설계 작업 폴더를 뒤에서 보는 중(한 번에 하나만 본다. 끝나면 그 사이 바뀐 값으로 한 번 더 본다)
    design_checking: bool,
    _subscriptions: Vec<Subscription>,
}

impl RebuildWizard {
    fn values(&self, cx: &App) -> WizardValues {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        WizardValues {
            name: value(&self.name),
            slug: value(&self.slug),
            legacy: self.legacy,
            folder: value(&self.folder),
            git_host: self.hosts.get(self.host).map(|h| (h.id.clone(), h.provider.clone())),
            git_base_url: self.hosts.get(self.host).map(|h| h.base_url.clone()).unwrap_or_default(),
            git_token: value(&self.git_token),
            git_email: value(&self.git_email),
            git_path: value(&self.git_path),
            git_branch: value(&self.git_branch),
            design: self.design,
            design_folder: value(&self.design_folder),
        }
    }
}

/// 설계 작업 화면을 앱 수준에서 붙들어 둔 것. 에이전트가 일하는 동안 다른 메뉴로 옮겨도 버리지 않아 실행이 이어진다
struct HeldWork {
    slug: String,
    view: Entity<WorkView>,
    /// 마지막으로 그린 띠의 종류(바뀌었을 때만 다시 그린다)
    band: u8,
    /// 다른 메뉴에 가 있는 동안 실행이 끝나 아직 결과를 보지 않았다(볼 때까지 붙들어 둔다)
    unseen: bool,
    _subs: Vec<Subscription>,
}

/// 마법사로 만든 프로젝트의 첫 분석(개요에서 진행 상황을 보인다)
struct FirstAnalysis {
    slug: String,
    /// 무엇을 분석하는지(폴더 이름 또는 저장소 경로)
    what: String,
    started: Instant,
    phase: FirstPhase,
}

enum FirstPhase {
    Running,
    /// 분석 요약
    Done(String),
    /// 마치지 못한 까닭과, 고치러 갈 메뉴(저장소를 넣거나 받지 못했으면 [저장소], 분석이 실패했으면 [분석 · 설계])
    Failed { why: String, go: &'static str },
}

/// 개요에 첫 분석 카드를 둘지: 분석을 마쳤어도 그 뒤 초안이 생겼으면(다음 할 일이 바뀜) 감춘다. 1단계 카드가 그다음 할 일을 보인다.
/// `has_draft` 는 작업본이 분석 초안에서 나왔는지다([설계 작업]에서 만든 예시 한 벌이면 '다음: 초안 만들기'가 그대로 남는다)
fn first_run_shown(phase: &FirstPhase, has_draft: bool) -> bool {
    !(matches!(phase, FirstPhase::Done(_)) && has_draft)
}

/// 작업본(design/model.json)이 분석 초안에서 나왔는지: 서버가 초안을 쓸 때 `meta.internal.draft` 에 출처(분석 기록 번호 등)를 남긴다.
/// [설계 작업]의 [설계 원본 만들기](예시 한 벌)나 손으로 만든 설계에는 없다
pub fn drafted_from_analysis(model: &serde_json::Value) -> bool {
    model.pointer("/meta/internal/draft").is_some_and(|d| d.is_object() && !d.as_object().is_some_and(|o| o.is_empty()))
}

/// 개요의 '다음 할 일' 단계를 정하는 현황
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageFacts {
    /// 폴더에서 설계만 불러온 프로젝트에는 서버의 분석 이력이 없을 수 있다.
    pub has_analysis: bool,
    pub has_design: bool,
    /// 설계 원본이 설계 작업 폴더다(첫 버전을 [분석 · 설계]에서 만든다)
    pub folder_source: bool,
    pub versions: usize,
    /// 작업본에 버전으로 남기지 않은 변경이 있다
    pub work_changed: bool,
    /// 가장 최근 버전으로 확정해 공유했는데 아직 처리 결과가 없는 세션 수(설계 작업에서 반영할 것)
    pub feedback_waiting: usize,
    pub tasks_total: usize,
    pub tasks_done: usize,
}

/// 개요에서 바로 열 화면. 같은 2단계라도 미반영 피드백·작업본 변경이 있으면 설계 작업 탭을 연다.
pub fn overview_next_menu(f: &StageFacts) -> &'static str {
    if f.versions == 0 {
        return if !f.has_design || (f.folder_source && f.has_analysis) { "analysis" } else { "work" };
    }
    if f.tasks_total > f.tasks_done {
        return "develop";
    }
    if f.feedback_waiting > 0 || f.work_changed {
        return "work";
    }
    if f.tasks_total > 0 {
        return "infra";
    }
    "review"
}

/// 작업본에 버전으로 남기지 않은 변경이 있는지. 설계 작업 폴더에서만 안다(Git 설계 저장소는 서버가 작업본과 버전을 견주지 않아 `same_as` 가 늘 비므로, 그것을 변경으로 보지 않는다)
pub fn work_copy_changed(ds: &DesignStatus) -> bool {
    ds.source == "folder" && ds.has_design && !ds.versions.is_empty() && ds.same_as.is_none()
}

/// 검토와 작업을 묶어 보여 줄 때 두 탭은 같은 단계의 현황과 안내를 공유한다.
fn stage_is_next(menu: &str, next: Option<&str>, grouped: bool) -> bool {
    next.is_some_and(|id| stage_parent(id, grouped) == stage_parent(menu, grouped))
}

/// 개요의 자동 시험 현황. 시험 대상마다 가장 최근 기록만 본다(실패한 뒤 고쳐 통과했으면 실패로 세지 않는다).
/// 3단계 카드의 '자동 시험 통과'와 '확인 필요'의 '시험 실패'가 이 한 값에서 나와 서로 어긋나지 않는다
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TestTally {
    /// 시험한 대상 수
    pub targets: usize,
    /// 그 가운데 가장 최근 기록이 통과인 수
    pub passing: usize,
}

impl TestTally {
    /// 가장 최근 기록이 실패인 대상 수(지금도 실패 중인 것)
    pub fn failing(&self) -> usize {
        self.targets.saturating_sub(self.passing)
    }

    /// 3단계 카드의 칩
    pub fn pass_chip(&self) -> String {
        format!("자동 시험 통과 {}/{}", self.passing, self.targets)
    }

    /// '확인 필요'의 칩. 지금 실패 중인 것이 없으면 없다
    pub fn failing_chip(&self) -> Option<String> {
        let failed = self.failing();
        (failed > 0).then(|| format!("시험 실패 {failed}건"))
    }
}

/// 서버가 준 최근 시험 기록을 대상마다 가장 최근 것 하나로 줄여 센다. 목록 차례와 상관없이 기록 시각으로 고른다.
/// 시험 대상은 태스크다. 태스크에 잇지 않은 기록([검증 명령만 실행])은 그때의 코드 폴더를 본 것이라, 뒤에 어느 기록이든 생기면
/// (명령을 고쳐 다시 돌렸거나 태스크를 검증했으면) 그 기록이 대신한다. 그래서 가장 최근 기록일 때만 따로 세고, 그것도 실패이거나
/// 태스크에 이은 기록이 하나도 없을 때만 센다(통과한 검증이 이름 없는 대상이 되어 카드의 대상 수만 늘렸다 줄였다 하지 않게)
pub fn latest_test_tally(runs: &[TestRunRecord]) -> TestTally {
    fn task_of(run: &TestRunRecord) -> Option<&str> {
        run.task_id.as_deref().map(str::trim).filter(|t| !t.is_empty())
    }
    let has_task_runs = runs.iter().any(|r| task_of(r).is_some());
    let mut newest_first: Vec<&TestRunRecord> = runs.iter().collect();
    // 시각을 읽지 못한 기록은 가장 오래된 것으로 본다(같은 시각이면 받은 차례를 지킨다)
    newest_first.sort_by_key(|r| std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(&r.created_at).ok()));
    let mut seen_tasks: HashSet<&str> = HashSet::new();
    let mut tally = TestTally::default();
    for (ix, run) in newest_first.into_iter().enumerate() {
        let latest_for_target = match task_of(run) {
            Some(task) => seen_tasks.insert(task),
            None => ix == 0 && (!run.passed || !has_task_runs),
        };
        if latest_for_target {
            tally.targets += 1;
            tally.passing += usize::from(run.passed);
        }
    }
    tally
}

/// 개요를 열 때 서버에서 다시 받은 프로젝트 정보로 설계 원본 · 준비 상태만 맞춘다. [저장소]를 떠난 뒤에 설계 저장소 받아 오기가 끝났어도
/// 개요의 안내와 칩이 새 상태를 쓰게 한다. 다른 프로젝트의 정보면 건드리지 않는다. 바뀌었으면 true
pub fn refresh_design_fields(project: &mut ProjectDetail, fresh: &ProjectDetail) -> bool {
    if project.summary.slug != fresh.summary.slug || (project.design_source == fresh.design_source && project.design_ready == fresh.design_ready) {
        return false;
    }
    project.design_source = fresh.design_source.clone();
    project.design_ready = fresh.design_ready;
    true
}

/// 개요 2단계(설계 작업) 카드의 글과 칩. Git 설계 저장소는 서버가 작업본과 버전을 견주지 않으므로 '버전으로 남기지 않은 변경'이라고 하지 않고, 내 작업 공간에서 병합 요청으로 올리는 길을 적는다
pub fn work_stage_text(ds: &DesignStatus, label: &dyn Fn(&str) -> String) -> (String, Vec<(String, bool)>) {
    let state_txt = if !ds.has_design && !ds.versions.is_empty() {
        format!("저장된 버전을 [{}]에서 확인하세요.", label("review"))
    } else if !ds.has_design {
        format!("[{}]에서 초안을 만들거나 [{}]에서 설계 원본을 만드세요.", label("analysis"), label("work"))
    } else if ds.source == "git" {
        // Git 설계 저장소는 서버가 작업본과 버전을 견주지 않는다(같은지 모르므로 '남기지 않은 변경'이라고 하지 않는다)
        format!("내 작업 공간에서 피드백을 반영해 병합 요청을 올리세요. 병합 후 동기화하면 [{}]에 새 버전이 표시됩니다.", label("review"))
    } else if ds.same_as.is_some() {
        "작업본이 최신 고정 버전과 같습니다. 피드백을 반영하고 독립 리뷰를 받은 뒤 새 버전을 만드십시오.".into()
    } else {
        "작업본을 검사한 뒤 새 버전을 만드세요.".into()
    };
    let mut b = Vec::new();
    if let Some(same) = &ds.same_as {
        b.push((format!("작업본 = {same}"), false));
    } else if ds.has_design && ds.source == "folder" {
        b.push(("버전으로 남기지 않은 변경 있음".into(), false));
    }
    (state_txt, b)
}

/// 설계 원본이 없을 때 이 사람이 할 일과 열 메뉴(이 사람의 메뉴에 있는 것만). 개요 · 분석 · 확정된 피드백이 같은 처방을 쓴다.
/// 이 컴퓨터 서버의 시스템 관리자는 [분석 · 설계]에서 폴더를 정하고, 원격 서버의 관리자는 [저장소](시스템 관리자는 [프로젝트 설정]도)로 간다
pub fn design_source_hint(local: bool, system_admin: bool, project: &ProjectDetail) -> (String, Vec<&'static str>) {
    let has_menu = |id: &str| project.menu.iter().any(|m| m.id == id && m.stage == "ready");
    let local_admin = local && system_admin;
    let can_manage_repos = feedev_core::has(&project.permissions, feedev_core::perm::REPO_MANAGE) && has_menu("repos");
    let can_set_server_folder = system_admin && has_menu("settings");
    let (text, go) = overview_design_hint(local_admin, can_manage_repos, can_set_server_folder);
    let mut menus: Vec<&'static str> = go.into_iter().filter(|m| has_menu(m)).collect();
    if !local_admin && can_manage_repos && can_set_server_folder {
        menus.push("settings");
    }
    (text, menus)
}

#[derive(Default)]
struct OverviewStats {
    loaded_for: String,
    design: Option<DesignStatus>,
    latest_analysis: Option<AnalysisReportRecord>,
    /// 가장 최근 분석의 원천(서버 값, 예전 기록은 이 컴퓨터가 기억해 둔 값)
    latest_source: Option<AnalysisSource>,
    review: Option<ReviewState>,
    tasks_total: usize,
    tasks_done: usize,
    tasks_review: usize,
    /// 시험 대상마다 가장 최근 기록으로 센 자동 시험 현황
    tests: TestTally,
    asis_repos: usize,
    code_repos: usize,
    as_is_folder: Option<PathBuf>,
    code_folder: Option<PathBuf>,
    /// 첫 버전 전의 작업본이 분석 초안에서 나왔는지(design/model.json 의 초안 출처). [설계 작업]에서 만든 예시 한 벌이면 거짓, 모르면 없음
    draft_origin: Option<bool>,
    /// 개요를 열 때 다시 받은 프로젝트 정보(설계 원본 · 준비 상태를 맞추는 데만 쓴다)
    project: Option<ProjectDetail>,
}

fn tool_summary(ai: &AiReadiness) -> String {
    let mut missing = Vec::new();
    if ai.agents.is_empty() {
        missing.push("코드 에이전트");
    }
    if ai.git.is_none() {
        missing.push("Git");
    }
    if ai.chrome.is_none() {
        missing.push("Chrome");
    }
    let tools = if missing.is_empty() { "코드 에이전트 · Git · Chrome 준비됨".into() } else { format!("{} 설치 경로 확인 필요", missing.join(", ")) };
    let llm = match &ai.llm {
        Some((_, true)) => "외부 LLM 연결",
        Some((_, false)) => "로컬·내부망 LLM 연결",
        None => "LLM 미연결 (선택)",
    };
    format!("{tools} · {llm}")
}

/// 개요의 단계 카드 하나
struct StageCard {
    menu: &'static str,
    button_id: &'static str,
    summary: String,
    /// 상태와, 결과를 믿기 전에 볼 것인지(빨간 글씨)
    badges: Vec<(String, bool)>,
    /// 여는 단추의 글을 바꿀 때(예: '초안 만들기')
    button: Option<String>,
    /// 카드 아래에 덧붙이는 것(다음 할 일 줄, PR 단추)
    extra: Option<Div>,
}

pub struct MainView {
    /// 왼쪽 아래 [이름 · 설정] 패널(구성원 · 프로젝트 설정 · 계정 관리 · Git 호스트 · 이 컴퓨터의 연결 · 내 계정 · 로그아웃)이 펼쳐져 있는지
    settings_open: bool,
    /// 개요에서 [단계별 현황 보기]로 1~4단계 카드를 모두 펼쳤는지(접혀 있으면 다음 할 일 카드만)
    overview_details: bool,
    /// 도구 버전과 설치 경로, 연결 설정은 필요할 때만 펼친다.
    tools_open: bool,
    api: Api,
    me: Me,
    project: Option<ProjectDetail>,
    overview: OverviewStats,
    /// 이 컴퓨터의 AI 준비 상태(코드 에이전트·LLM 연결·git·크롬). 프로젝트와 상관없다
    ai: Option<AiReadiness>,
    ai_checking: bool,
    /// 지금 열린 메뉴의 번호
    active: String,
    page: Page,
    _page_sub: Option<Subscription>,
    /// 화면이 보내는 두 번째 사건(예: 분석 화면에서 설계 작업 폴더를 바꿈)
    _page_sub2: Option<Subscription>,
    error: Option<String>,
    busy: bool,
    /// 새 리빌드 프로젝트 마법사(기본 흐름)
    wizard: Option<RebuildWizard>,
    /// [고급] 빈 프로젝트 직접 만들기 폼
    new_project: Option<NewProject>,
    /// 설계 작업 화면. 에이전트가 일하는 동안에는 다른 메뉴로 옮겨도 붙들어 둔다(프로젝트를 나가거나 로그아웃할 때만 버린다)
    work: Option<HeldWork>,
    /// 마법사로 만든 프로젝트의 첫 분석
    first_run: Option<FirstAnalysis>,
    /// 개요 4단계의 인프라 · 배포 준비 요약(프로젝트 주소, 받은 결과). 받기 전에는 '확인하는 중…'
    infra: Option<(String, Result<InfraReadiness, String>)>,
    /// 이번 앱 실행에서 처음 비밀번호를 바꿨다(서버의 내 정보를 다시 받기 전에도 다른 메뉴를 연다)
    password_changed: bool,
    /// 마지막으로 연 마법사의 번호(열 때마다 하나씩 늘린다)
    wizard_seq: u64,
    /// 오류가 아닌 알림(예: 기다리는 사이 다른 화면을 열어 새 프로젝트를 열지 않고 목록에만 넣었음). 메뉴를 옮기면 지운다
    notice: Option<String>,
    /// 2번 메뉴([설계 검토] · [설계 작업])에서 오른쪽으로부터 열리는 설계 소스 코드 사이드 모달
    source_modal: Option<(Entity<SourceModalView>, Subscription)>,
    /// 위쪽 띠의 경과 시간과 첫 분석의 진행을 다시 그리는 시계
    _tick: Task<()>,
}

impl EventEmitter<LoggedOut> for MainView {}

impl MainView {
    fn new(api: Api, me: Me, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 개발 중 확인용: FEEDEV_DEV_OPEN=<프로젝트>:<메뉴> 로 그 화면을 바로 연다. 배포용 빌드에는 들어가지 않는다
        #[cfg(debug_assertions)]
        if let Ok(open) = std::env::var("FEEDEV_DEV_OPEN") {
            let (slug, menu) = open.split_once(':').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((open.clone(), "overview".into()));
            // 프로젝트 이름을 비우면(`:git-hosts`) 프로젝트 밖의 메뉴를 연다
            if slug.is_empty() {
                let menu = menu.clone();
                cx.defer_in(window, move |this, window, cx| {
                    this.open_menu(&menu, window, cx);
                    eprintln!("[dev] 열림: {}", this.active);
                });
            }
            let api2 = api.clone();
            ui::run_in(window, cx, move || if slug.is_empty() { Err("프로젝트 밖의 메뉴".to_string()) } else { api2.project(&slug) }, move |this, res, window, cx| match res {
                Ok(project) => {
                    this.project = Some(project);
                    this.open_menu(&menu, window, cx);
                    eprintln!("[dev] 열림: {} / 메뉴 {:?}", this.active, this.project.as_ref().map(|p| p.menu.iter().map(|m| m.id.clone()).collect::<Vec<_>>()));
                }
                Err(err) if err == "프로젝트 밖의 메뉴" => {}
                Err(err) => eprintln!("[dev] 프로젝트를 열지 못함: {err}"),
            });
        }
        // 위쪽 띠의 경과 시간과 첫 분석의 진행은 30초마다 다시 그린다(그 밖에는 그리지 않는다)
        let _tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(30)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.needs_tick() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let first_password = me.must_change_password;
        let mut this = Self {
            settings_open: false,
            overview_details: false,
            tools_open: false,
            api,
            me,
            project: None,
            overview: OverviewStats::default(),
            ai: None,
            ai_checking: false,
            active: "projects".into(),
            page: Page::Projects,
            _page_sub: None,
            _page_sub2: None,
            error: None,
            busy: false,
            wizard: None,
            new_project: None,
            work: None,
            first_run: None,
            infra: None,
            password_changed: false,
            wizard_seq: 0,
            notice: None,
            source_modal: None,
            _tick,
        };
        // 처음 비밀번호로 들어왔으면 로그인 직후 [내 계정]으로 보낸다
        if first_password {
            this.open_account(window, cx);
        }
        this
    }

    /// 시계가 다시 그려야 하는지: 설계 작업 띠가 보이거나(경과 시간), 개요에서 첫 분석이 도는 중
    fn needs_tick(&self) -> bool {
        let band = self.active != "work" && self.work.as_ref().is_some_and(|w| w.band != 0);
        let analyzing = self.active == "overview" && self.first_run.as_ref().is_some_and(|r| matches!(r.phase, FirstPhase::Running));
        band || analyzing
    }

    /// 이 컴퓨터의 AI 준비 상태를 뒤에서 다시 본다. 보는 동안에는 앞서 본 것을 그대로 보인다
    fn load_ai(&mut self, cx: &mut Context<Self>) {
        if self.ai_checking {
            return;
        }
        self.ai_checking = true;
        ui::run(cx, || Ok::<_, String>(check_ai_readiness()), |this, res, _| {
            this.ai_checking = false;
            if let Ok(ai) = res {
                this.ai = Some(ai);
            }
        });
    }

    /// 열린 프로젝트의 정보(이름·설계 원본·메뉴·권한)를 서버에서 다시 받는다. 설정이나 내 역할이 바뀐 뒤에 부른다
    fn reload_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slug) = self.project.as_ref().map(|p| p.summary.slug.clone()) else { return };
        let api = self.api.clone();
        let asked = slug.clone();
        ui::run_in(window, cx, move || Ok((api.project(&slug), api.me()?)), move |this, res, window, cx| match res {
            // 받는 사이 프로젝트를 나갔거나 다른 프로젝트를 열었으면 버린다(방금 나간 프로젝트로 되돌려 보내지 않는다)
            _ if !same_project(this.project.as_ref().map(|p| p.summary.slug.as_str()), &asked) => {}
            Ok((Ok(project), me)) => {
                let still_open = project.menu.iter().any(|m| m.id == this.active) || this.active.starts_with("local-") || this.active == "account";
                this.project = Some(project);
                this.me = me;
                // 바뀐 권한으로 지금 화면을 더는 못 쓰면 개요로 간다
                if !still_open {
                    this.open_menu("overview", window, cx);
                }
            }
            Ok((Err(err), me)) => {
                // 이 프로젝트에서 빠졌다
                this.me = me;
                this.close_project(cx);
                this.error = Some(format!("이 프로젝트를 더 열 수 없습니다: {err}"));
            }
            Err(err) => this.error = Some(err),
        });
    }

    fn load_overview(&mut self, slug: String, cx: &mut Context<Self>) {
        let api = self.api.clone();
        // 인프라 · 배포 준비(4단계)는 따로 받는다(그 메뉴가 있는 사람만, 늦어도 나머지 카드를 붙잡지 않게)
        if self.project.as_ref().is_some_and(|p| p.menu.iter().any(|m| m.id == "infra" && m.stage == "ready")) {
            self.load_infra(slug.clone(), cx);
        }
        // 작업본이 분석 초안인지는 설계 원본을 볼 수 있는 사람(1단계가 보이는 사람)에게만 묻는다
        let internal = self.project.as_ref().is_some_and(|p| p.menu.iter().any(|m| m.id == "analysis"));
        ui::run(
            cx,
            move || {
                let design = api.design_status(&slug).ok();
                // 첫 버전 전의 설계 작업 폴더에서만 본다: [설계 작업]에서 만든 예시 한 벌을 리빌드 초안으로 여기지 않게(Git 설계 저장소는 저장소의 내용을 그대로 쓴다)
                let draft_origin = design
                    .as_ref()
                    .filter(|d| internal && d.source == "folder" && d.has_design && d.versions.is_empty())
                    .and_then(|_| api.internal_model_json(&slug, "work").ok())
                    .map(|model| drafted_from_analysis(&model));
                // [저장소]를 떠난 뒤 설계 저장소 받아 오기가 끝났을 수 있으므로 설계 원본 · 준비 상태를 다시 받는다
                let project = api.project(&slug).ok();
                let latest_analysis = api.list_analysis(&slug).ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) });
                let latest_source = latest_analysis.as_ref().and_then(|rep| crate::analysis_page::report_source(rep, &crate::analysis_page::remembered_sources()).cloned());
                let review = api.review_state(&slug).ok();
                let tasks = api.list_tasks(&slug).unwrap_or_default();
                let test_runs = api.list_test_runs(&slug).unwrap_or_default();
                let git = api.project_git(&slug).ok();
                let cfg = local_settings::load();
                Ok(OverviewStats {
                    loaded_for: slug.clone(),
                    design,
                    latest_analysis,
                    latest_source,
                    review,
                    tasks_total: tasks.len(),
                    tasks_done: tasks.iter().filter(|t| t.status == "done").count(),
                    tasks_review: tasks.iter().filter(|t| t.status == "review").count(),
                    // 고쳐 통과한 지난 실패는 세지 않는다(태스크마다 가장 최근 기록)
                    tests: latest_test_tally(&test_runs),
                    asis_repos: git.as_ref().map(|g| g.repos.iter().filter(|r| r.role == "as-is").count()).unwrap_or(0),
                    code_repos: git.as_ref().map(|g| g.repos.iter().filter(|r| r.role == "code").count()).unwrap_or(0),
                    as_is_folder: cfg.as_is_workspace_for(&api.server, &slug),
                    code_folder: cfg.code_workspace_for(&api.server, &slug),
                    draft_origin,
                    project,
                })
            },
            |this, res, _| {
                if let Ok(stats) = res {
                    // 받는 사이 다른 프로젝트를 열었으면 그 프로젝트의 정보는 건드리지 않는다(refresh_design_fields 가 주소를 견준다)
                    if let (Some(p), Some(fresh)) = (this.project.as_mut(), stats.project.as_ref()) {
                        refresh_design_fields(p, fresh);
                    }
                    this.overview = stats;
                }
            },
        );
    }

    /// 개요 4단계의 인프라 · 배포 준비 요약을 받는다. 다른 프로젝트의 것을 보이고 있었으면 받는 동안 '확인하는 중…'을 보인다
    fn load_infra(&mut self, slug: String, cx: &mut Context<Self>) {
        if self.infra.as_ref().is_some_and(|(s, _)| *s != slug) {
            self.infra = None;
        }
        let api = self.api.clone();
        ui::run(
            cx,
            move || {
                let readiness = api.infra_readiness(&slug);
                Ok::<_, String>((slug, readiness))
            },
            |this, res, _| {
                let Ok((slug, readiness)) = res else { return };
                // 받는 사이 다른 프로젝트를 열었으면 버린다
                if this.project.as_ref().is_some_and(|p| p.summary.slug == slug) {
                    this.infra = Some((slug, readiness));
                }
            },
        );
    }

    fn reload_me(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(cx, move || api.me(), |this, res, _| match res {
            Ok(me) => this.me = me,
            Err(err) => this.error = Some(err),
        });
    }

    /// 처음 비밀번호로 들어왔으면 비밀번호를 바꿀 때까지 [내 계정]만 연다. 다른 곳을 열려고 하면 다시 그 안내로 온다(열지 않았으면 true)
    fn password_gate(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !first_password_redirect(self.me.must_change_password, self.password_changed, target) {
            return false;
        }
        if !matches!(self.page, Page::Account(_)) {
            self.open_account(window, cx);
        }
        self.error = Some(format!("{FIRST_PASSWORD_NOTICE}. 바꾸기 전에는 다른 메뉴를 열 수 없습니다."));
        cx.notify();
        true
    }

    fn open_project(&mut self, slug: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.password_gate("project", window, cx) {
            return;
        }
        // 새 프로젝트를 만드는 동안에는 다른 프로젝트를 열지 않는다(늦게 온 응답이 연 프로젝트를 덮어쓰지 않게)
        if self.busy {
            return;
        }
        let api = self.api.clone();
        self.error = None;
        self.notice = None;
        ui::run_in(window, cx, move || api.project(&slug), |this, res, window, cx| match res {
            Ok(project) => {
                this.project = Some(project);
                this.open_menu("overview", window, cx);
            }
            Err(err) => this.error = Some(err),
        });
    }

    /// 프로젝트를 닫는다. 붙들어 둔 설계 작업 화면도 버린다(실행 중이었으면 화면이 멈추고 실행 기록에 '멈춤'을 남긴다)
    fn close_project(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.overview_details = false;
        self.tools_open = false;
        self.source_modal = None;
        self.project = None;
        self.work = None;
        self.infra = None;
        self.page = Page::Projects;
        self.active = "projects".into();
        self.reload_me(cx);
        cx.notify();
    }

    /// 설계 작업에서 에이전트(또는 밖의 도구)가 일하는 중이거나 [구현 · 추적]에서 구현이 돌면 프로젝트를 나가거나 로그아웃하기 전에 묻는다. 물었으면 true(아직 나가지 않는다).
    /// [멈추고 나가기]를 고르면 에이전트를 멈추고(실행 기록은 '멈춤'으로 남는다) `go` 로 간다. 프로젝트 안의 메뉴 이동은 묻지 않는다(실행이 이어진다).
    /// 구현만 돌면 구현 화면의 물음으로 묻고, 멈춘 뒤 붙들어 둔 설계 작업을 한 번 더 본다. 둘 다 돌면 두 작업을 함께 적은 확인 한 번으로 묻는다
    fn ask_before_leaving_work(&mut self, window: &mut Window, cx: &mut Context<Self>, go: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> bool {
        let develop = match &self.page {
            Page::Develop(view) => Some(view.clone()),
            _ => None,
        };
        let (develop_warning, develop_stopping) = develop.as_ref().map(|v| (v.read(cx).leave_warning(), v.read(cx).leave_wait().is_some())).unwrap_or((None, false));
        let work = self.held_work_warning(cx);
        match leave_question(develop_warning.as_deref(), develop_stopping, work.as_ref().map(|(_, m)| m.as_str())) {
            LeaveAsk::Nothing => false,
            LeaveAsk::Develop => {
                let Some(develop) = develop else { return false };
                // 구현을 멈춘 뒤(멈춘 결과를 서버에 남길 때까지 기다린 뒤) 그 사이 설계 작업이 돌고 있으면 그것도 묻는다
                crate::develop_page::ask_before_leaving(develop, window, cx, move |this: &mut Self, window, cx| match this.held_work_warning(cx) {
                    Some((view, message)) => this.prompt_leaving_work(view, None, &message, LEAVE_DETAIL, window, cx, go),
                    None => go(this, window, cx),
                })
            }
            LeaveAsk::Work(message) => {
                let Some((view, _)) = work else { return false };
                // 구현이 이미 멈추는 중이면 설계 작업을 멈춘 뒤 그 결과를 남길 때까지 기다렸다가 간다
                self.prompt_leaving_work(view, develop, &message, LEAVE_DETAIL, window, cx, go);
                true
            }
            LeaveAsk::Both(message) => {
                let Some((view, _)) = work else { return false };
                self.prompt_leaving_work(view, develop, &message, LEAVE_BOTH_DETAIL, window, cx, go);
                true
            }
        }
    }

    /// 붙들어 둔 설계 작업 화면과, 프로젝트를 나가기 전에 물을 말(맡은 실행이 없으면 없다)
    fn held_work_warning(&self, cx: &App) -> Option<(Entity<WorkView>, String)> {
        let view = self.work.as_ref()?.view.clone();
        let message = view.read(cx).leave_warning()?;
        Some((view, message))
    }

    /// 지금 연 프로젝트가 아닌 프로젝트의 설계 작업이 붙들려 돌고 있으면 그 화면과 물을 말. 이 프로젝트의 설계 작업 화면으로 바꾸면 그 작업이 멈추므로 먼저 묻는다
    fn held_work_of_other_project(&self, cx: &App) -> Option<(Entity<WorkView>, String)> {
        let slug = &self.project.as_ref()?.summary.slug;
        let held = self.work.as_ref().filter(|w| w.slug != *slug)?;
        let view = held.view.read(cx);
        if !view.keeps_running() {
            return None;
        }
        let message = view.leave_warning().unwrap_or_else(|| "맡기려고 준비하거나 보내기 전 확인을 기다리는 설계 작업이 있습니다.".into());
        Some((held.view.clone(), message))
    }

    /// 설계 작업(과 함께 도는 구현)을 멈추고 나갈지 묻는다. [멈추고 나가기]면 설계 작업을 멈추고, 구현이 돌거나 멈추는 중이면 그것도 멈춘 뒤
    /// 멈춘 결과(태스크 '막힘' · 실행 기록 '멈춤')를 서버에 남길 때까지 구현 화면이 기다렸다가 `go` 로 간다. 구현이 없으면 바로 간다
    #[allow(clippy::too_many_arguments)]
    fn prompt_leaving_work(&mut self, work: Entity<WorkView>, develop: Option<Entity<DevelopView>>, message: &str, detail: &'static str, window: &mut Window, cx: &mut Context<Self>, go: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        let answer = window.prompt(PromptLevel::Warning, message, Some(detail), &WORK_LEAVE_ANSWERS, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                work.update(cx, |v, cx| v.stop_for_leaving(cx));
                let Some(develop) = develop else { return go(this, window, cx) };
                if develop.read(cx).leave_warning().is_some() {
                    develop.update(cx, |v, cx| v.stop_for_leaving(cx));
                }
                // 멈추는 중이면 구현 화면이 결과를 남길 때까지 기다린 뒤 간다(로그아웃하면 그 뒤로는 남기지 못한다)
                let pending = develop.read(cx).leave_wait().is_some() || develop.read(cx).leave_warning().is_some();
                if pending {
                    crate::develop_page::ask_before_leaving(develop, window, cx, go);
                } else {
                    go(this, window, cx);
                }
            });
        })
        .detach();
    }

    /// [구현 · 추적]에서 AI 구현이 돌고 있으면 다른 화면으로 옮기기 전에 묻는다. 물었으면 true(아직 옮기지 않는다).
    /// 고른 곳으로는 대답 뒤 `go` 가 옮긴다. 설계 작업은 앱이 붙들어 두므로 메뉴를 옮겨도 묻지 않는다
    fn ask_before_leaving_develop(&mut self, window: &mut Window, cx: &mut Context<Self>, go: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> bool {
        let Page::Develop(view) = &self.page else { return false };
        crate::develop_page::ask_before_leaving(view.clone(), window, cx, go)
    }

    /// 검토와 작업 탭 사이에서는 입력을 유지하고, 다른 메뉴로 나가면 실행 중이거나 확인할 결과가 있을 때만 남긴다.
    fn release_work(&mut self, next: &str, cx: &mut Context<Self>) {
        let keep = self.work.as_ref().is_some_and(|w| keep_work_view(next, w.view.read(cx).keeps_running(), w.unseen));
        if !keep {
            self.work = None;
        }
    }

    /// 설계 작업 화면을 연다. 붙들어 둔 것이 있으면(실행 중) 그것을 다시 쓰고, 없으면 새로 만들어 붙들어 둔다
    fn work_view(&mut self, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Entity<WorkView> {
        let slug = project.summary.slug.clone();
        if let Some(held) = self.work.as_mut().filter(|w| w.slug == slug) {
            held.unseen = false;
            let view = held.view.clone();
            view.update(cx, |v, cx| v.resume(window, cx));
            return view;
        }
        let (api, system_admin) = (self.api.clone(), self.me.user.system_admin);
        let view = cx.new(|cx| WorkView::new(api, project, system_admin, window, cx));
        let _subs = vec![
            cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| this.open_menu(ev.0, window, cx)),
            cx.subscribe_in(&view, window, |this, _, ev: &OpenSourceModal, window, cx| {
                this.open_source_modal(Some(ev.0.clone()), window, cx);
            }),
            // 실행이 시작되거나 끝나면 위쪽 띠를 다시 그린다(로그 한 줄마다 그리지는 않는다)
            cx.observe(&view, |this, view, cx| {
                let busy = view.read(cx).is_agent_working();
                if let Some((modal, _)) = &this.source_modal {
                    modal.update(cx, |m, cx| m.set_agent_busy(busy, cx));
                }
                let kind = band_kind(view.read(cx).run_band().as_ref());
                let away = this.active != "work";
                if let Some(held) = this.work.as_mut()
                    && held.band != kind
                {
                    // 다른 메뉴에 가 있는 동안 끝났으면 결과를 볼 때까지 붙들어 둔다
                    held.unseen |= away && kind == BAND_FINISHED;
                    held.band = kind;
                    cx.notify();
                }
            }),
        ];
        self.work = Some(HeldWork { slug, view: view.clone(), band: 0, unseen: false, _subs });
        view
    }

    /// 이 컴퓨터의 연결 설정을 연다. 프로젝트 안팎 어디서나 열 수 있고, 서버가 준 메뉴와 무관하다. 설계 작업이 돌고 있어도 묻지 않는다(실행이 이어진다)
    fn open_local(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        if self.password_gate(id, window, cx) {
            return;
        }
        let next = id.to_string();
        if self.ask_before_leaving_develop(window, cx, move |this, window, cx| this.open_local(&next, window, cx)) {
            return;
        }
        self.error = None;
        self.dismiss_source_modal_now(cx);
        self.release_work(id, cx);
        self.page = match id {
            "local-agents" => Page::LocalAgents(cx.new(|cx| AgentSettingsView::new(window, cx))),
            _ => Page::LocalLlm(cx.new(|cx| LlmSettingsView::new(window, cx))),
        };
        self.active = id.to_string();
        cx.notify();
    }

    /// 메뉴를 연다. 화면을 만들기 전에 그 메뉴가 이 사람의 메뉴에 있는지 다시 본다(서버도 요청마다 권한을 본다)
    fn open_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        if id.starts_with("local-") {
            return self.open_local(id, window, cx);
        }
        if self.password_gate(id, window, cx) {
            return;
        }
        // 선택한 검토 메뉴를 다시 눌러도 쓰던 코멘트와 선택한 버전을 잃지 않는다.
        if id == "review" && matches!(self.page, Page::Review(_)) {
            return cx.notify();
        }
        if id != "develop" {
            let next = id.to_string();
            if self.ask_before_leaving_develop(window, cx, move |this, window, cx| this.open_menu(&next, window, cx)) {
                return;
            }
        }
        // 다른 프로젝트의 설계 작업이 붙들려 돌고 있으면 이 프로젝트의 설계 작업 화면으로 바꾸기 전에 묻는다(말없이 버리면 그 에이전트가 멈춘다)
        if id == "work"
            && let Some((view, message)) = self.held_work_of_other_project(cx)
        {
            let message = format!("다른 프로젝트의 설계 작업이 아직 돌고 있습니다. {message}");
            let answer = window.prompt(PromptLevel::Warning, &message, Some("이 프로젝트의 설계 작업을 열면 그 작업은 멈추고 실행 기록에 '멈춤'으로 남습니다. 끝날 때까지 두려면 [그대로 두기]를 누르고 위쪽 띠에서 지켜보십시오."), &["멈추고 열기", "그대로 두기"], cx);
            cx.spawn_in(window, async move |this, cx| {
                if answer.await.ok() == Some(0) {
                    let _ = this.update_in(cx, |this, window, cx| {
                        view.update(cx, |v, cx| v.stop_for_leaving(cx));
                        // 버리면 그 화면이 실행 기록을 '멈춤'으로 마친다
                        this.work = None;
                        this.open_menu("work", window, cx);
                    });
                }
            })
            .detach();
            return;
        }
        self.error = None;
        self.notice = None;
        self.dismiss_source_modal_now(cx);
        self._page_sub = None;
        self._page_sub2 = None;
        let api = self.api.clone();
        if let Some(project) = self.project.clone() {
            let Some(item) = project.menu.iter().find(|m| m.id == id).cloned() else { return };
            self.release_work(id, cx);
            let slug = project.summary.slug.clone();
            let system_admin = self.me.user.system_admin;
            self.page = if item.stage != "ready" {
                Page::Planned(item)
            } else {
                match id {
                    "review" => {
                        let view = match &self.page {
                            Page::Work { review: Some(view), .. } if design_tabs(&project.menu).is_some() => {
                                view.update(cx, |v, cx| v.resume_tab(cx));
                                view.clone()
                            }
                            _ => cx.new(|cx| ReviewView::new(api, project, system_admin, window, cx)),
                        };
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| this.open_menu(ev.0, window, cx)));
                        self._page_sub2 = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenSourceModal, window, cx| {
                            this.open_source_modal(Some(ev.0.clone()), window, cx);
                        }));
                        Page::Review(view)
                    }
                    "feedback" => {
                        // 설계 원본이 없으면 오류 대신 할 일과 갈 메뉴를 보인다(개요와 같은 처방)
                        let view = cx.new(|cx| FeedbackView::new(api, project, system_admin, cx));
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| this.open_menu(ev.0, window, cx)));
                        Page::Feedback(view)
                    }
                    "work" => {
                        let review = match &self.page {
                            Page::Review(view) => {
                                view.update(cx, |v, cx| v.suspend_tab(cx));
                                Some(view.clone())
                            }
                            Page::Work { review, .. } => review.clone(),
                            _ => None,
                        };
                        Page::Work { view: self.work_view(project, window, cx), review }
                    }
                    "files" => Page::Files(cx.new(|cx| FilesView::new(api, project, cx))),
                    "repos" => {
                        let view = cx.new(|cx| ReposView::new(api, project, window, cx));
                        // 설계 원본 저장소를 넣거나 빼거나 받아 오면 개요 안내와 [확정된 피드백]이 새 상태를 쓰게 프로젝트 정보를 다시 받는다
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, _: &ProjectChanged, window, cx| this.reload_project(window, cx)));
                        Page::Repos(view)
                    }
                    "analysis" => {
                        let view = cx.new(|cx| AnalysisView::new(api, project, system_admin, cx));
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| {
                            this.open_menu(ev.0, window, cx);
                        }));
                        // 이 화면에서 설계 작업 폴더를 정하면 왼쪽 메뉴의 설계 원본과 개요도 바로 바꾼다
                        self._page_sub2 = Some(cx.subscribe_in(&view, window, |this, _, _: &ProjectChanged, window, cx| this.reload_project(window, cx)));
                        Page::Analysis(view)
                    }
                    "develop" => {
                        let view = cx.new(|cx| DevelopView::new(api, project, window, cx));
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| {
                            this.open_menu(ev.0, window, cx);
                        }));
                        Page::Develop(view)
                    }
                    "infra" => {
                        let view = cx.new(|cx| InfraView::new(api, project, system_admin, window, cx));
                        // 설계 원본이 없을 때 [분석 · 설계]로 바로 간다
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| this.open_menu(ev.0, window, cx)));
                        Page::Infra(view)
                    }
                    "devenv" => {
                        let view = cx.new(|cx| DevEnvView::new(api, project, system_admin, window, cx));
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, ev: &OpenMenu, window, cx| this.open_menu(ev.0, window, cx)));
                        Page::DevEnv(view)
                    }
                    "members" => {
                        let me_id = self.me.user.id.clone();
                        let view = cx.new(|cx| MembersView::new(api, project, me_id, system_admin, window, cx));
                        // 내 역할을 바꿨거나 나를 뺐으면 권한과 메뉴를 다시 받는다
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, _: &ProjectChanged, window, cx| this.reload_project(window, cx)));
                        Page::Members(view)
                    }
                    "settings" => {
                        let view = cx.new(|cx| SettingsView::new(api, project, system_admin, window, cx));
                        // 저장하면 다시 열지 않아도 이름과 설계 원본이 바로 바뀌게 한다
                        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, _: &ProjectChanged, window, cx| this.reload_project(window, cx)));
                        Page::Settings(view)
                    }
                    _ => {
                        self.load_overview(slug, cx);
                        self.load_ai(cx);
                        Page::Overview
                    }
                }
            };
        } else {
            if !self.me.menu.iter().any(|m| m.id == id) {
                return;
            }
            // 마법사를 열어 둔 채 [Git 호스트]에서 호스트를 넣고 돌아왔으면 고를 호스트를 다시 받는다
            if id == "projects" && self.wizard.is_some() {
                self.load_wizard_hosts(cx);
            }
            self.page = match id {
                "users" => Page::Users(cx.new(|cx| UsersView::new(api, self.me.user.id.clone(), window, cx))),
                "git-hosts" => Page::GitHosts(cx.new(|cx| GitHostsView::new(api, window, cx))),
                _ => Page::Projects,
            };
        }
        self.active = id.to_string();
        cx.notify();
    }

    /// 내 계정(비밀번호 바꾸기). 프로젝트 안팎 어디서나 연다. 처음 비밀번호로 들어왔으면 그 안내를 맨 위에 보인다
    fn open_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        if self.ask_before_leaving_develop(window, cx, |this, window, cx| this.open_account(window, cx)) {
            return;
        }
        let (api, me) = (self.api.clone(), self.me.user.clone());
        let first = self.me.must_change_password && !self.password_changed;
        self.error = None;
        self.dismiss_source_modal_now(cx);
        self.release_work("account", cx);
        self._page_sub = None;
        self._page_sub2 = None;
        let view = cx.new(|cx| AccountView::new(api, me, first, window, cx));
        // 비밀번호를 바꿨으면 다른 메뉴를 열게 하고, 내 정보를 다시 받는다
        self._page_sub = Some(cx.subscribe_in(&view, window, |this, _, _: &PasswordChanged, _, cx| {
            this.password_changed = true;
            this.error = None;
            this.reload_me(cx);
            cx.notify();
        }));
        self.page = Page::Account(view);
        self.active = "account".into();
        cx.notify();
    }

    fn logout(&mut self, cx: &mut Context<Self>) {
        // 붙들어 둔 설계 작업의 실행 기록을 먼저 '멈춤'으로 마친 뒤 서버에서 로그아웃한다(로그인이 먼저 닫히면 기록을 마치지 못해 '진행 중'으로 남는다)
        let leave = self.work.take().and_then(|held| held.view.update(cx, |view, _| view.take_leave_job()));
        let api = self.api.clone();
        cx.background_executor()
            .spawn(async move {
                if let Some(job) = leave {
                    job();
                }
                api.logout()
            })
            .detach();
        cx.emit(LoggedOut);
    }

    // ---- 새 프로젝트: 리빌드 마법사(기본) · 빈 프로젝트 직접 만들기(고급)

    /// [새 리빌드 프로젝트]: 마법사를 열거나(열려 있으면 닫는다)
    fn toggle_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wizard.take().is_some() || self.new_project.take().is_some() {
            return cx.notify();
        }
        self.open_wizard(window, cx);
    }

    fn open_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_project = None;
        self.error = None;
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let name = input("프로젝트 이름. 예: 주문 관리 리빌드(Order Admin)", window, cx);
        let slug = input("영문 소문자·숫자·붙임표. 이름에 영문이 있으면 알아서 채웁니다", window, cx);
        let folder = input(if self.api.is_local() { "기존 코드 또는 FEEDEV 설계 폴더의 전체 경로" } else { "기존 코드 폴더의 전체 경로" }, window, cx);
        let git_token = cx.new(|cx| InputState::new(window, cx).placeholder("저장소를 읽을 수 있는 토큰").masked(true));
        let git_email = input("Bitbucket 토큰일 때만: Atlassian 계정 이메일", window, cx);
        let git_path = input("소유자/이름. 예: acme/order-admin", window, cx);
        let git_branch = input("가지(비우면 기본 가지)", window, cx);
        let design_folder = input(if self.api.is_local() { "설계 작업 폴더(기존 코드와 다른 빈 폴더)의 전체 경로" } else { "서버 컴퓨터의 설계 작업 폴더 전체 경로" }, window, cx);
        let changed = |this: &mut Self, _: &Entity<InputState>, event: &InputEvent, _: &mut Window, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                if let Some(w) = &mut this.wizard {
                    w.problem = None;
                }
                this.check_resume_folder(cx);
                // 3단계의 설계 작업 폴더(와 겹침을 볼 기존 코드 폴더)가 바뀌었으면 뒤에서 다시 본다(그리는 동안에는 폴더를 읽지 않는다)
                this.check_wizard_design(cx);
                cx.notify();
            }
        };
        let _subscriptions = vec![
            cx.subscribe_in(&name, window, |this: &mut Self, input, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let candidate = slug_from_name(&input.read(cx).value());
                if let Some(w) = &mut this.wizard {
                    w.problem = None;
                    if !w.slug_touched {
                        w.slug.update(cx, |state, cx| state.set_value(candidate, window, cx));
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&slug, window, |this: &mut Self, input, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                // 이름에서 채운 값과 다르면 사람이 고친 것이다. 비우면 다시 이름에서 후보를 만든다
                let now = input.read(cx).value().to_string();
                if let Some(w) = &mut this.wizard {
                    w.slug_touched = slug_touched(&now, &w.name.read(cx).value());
                    w.problem = None;
                }
                cx.notify();
            }),
            cx.subscribe_in(&folder, window, changed),
            cx.subscribe_in(&git_path, window, changed),
            cx.subscribe_in(&git_token, window, changed),
            cx.subscribe_in(&design_folder, window, changed),
        ];
        self.wizard = Some(RebuildWizard {
            step: WizardStep::Name,
            name,
            slug,
            slug_touched: false,
            legacy: LegacyKind::Folder,
            folder,
            folder_checked: None,
            folder_checking: false,
            hosts: Vec::new(),
            host: 0,
            git_token,
            git_email,
            git_path,
            git_branch,
            design: DesignChoice::Auto,
            design_folder,
            problem: None,
            seq: {
                self.wizard_seq += 1;
                self.wizard_seq
            },
            design_checked: None,
            design_checking: false,
            _subscriptions,
        });
        self.load_wizard_hosts(cx);
        cx.notify();
    }

    /// 3단계에서 직접 고른 설계 작업 폴더(이 컴퓨터 서버)를 뒤에서 본다: 기존 코드 폴더인지(C-D), 기존 코드 폴더와 겹치는지.
    /// 잠든 네트워크 공유나 아주 큰 폴더도 화면을 붙잡지 않게 그리기 밖에서 한 번에 하나만 보고, 끝나면 그 사이 바뀐 값으로 한 번 더 본다
    fn check_wizard_design(&mut self, cx: &mut Context<Self>) {
        let local = self.api.is_local();
        let Some(w) = &mut self.wizard else { return };
        let v = w.values(cx);
        let key = design_check_key(&v);
        if !local || v.design != DesignChoice::Folder || key.0.is_empty() || w.design_checking || w.design_checked.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        w.design_checking = true;
        let seq = w.seq;
        ui::run(
            cx,
            move || Ok(wizard_problem(WizardStep::Design, &v, true)),
            move |this, res: client::Res<Option<String>>, cx| {
                // 그 사이 마법사를 닫았다가 다시 열었으면 그 마법사의 값이 아니다
                if let Some(w) = this.wizard.as_mut().filter(|w| w.seq == seq) {
                    w.design_checking = false;
                    w.design_checked = Some((key, res.ok().flatten()));
                }
                this.check_wizard_design(cx);
            },
        );
    }

    /// 마법사에서 Git 저장소로 기존 코드를 받을 때 고를 호스트. [Git 호스트]에서 넣고 돌아오면 다시 받는다(앞서 고른 호스트가 있으면 그대로 고른다)
    fn load_wizard_hosts(&mut self, cx: &mut Context<Self>) {
        let api = self.api.clone();
        ui::run(cx, move || api.git_hosts(), |this, res, _| {
            if let (Some(w), Ok(hosts)) = (this.wizard.as_mut(), res) {
                let picked = w.hosts.get(w.host).map(|h| h.id.clone());
                w.host = picked.and_then(|id| hosts.iter().position(|h| h.id == id)).unwrap_or(0);
                w.hosts = hosts;
            }
        });
    }

    /// 마법사의 [다음]: 이 단계에 고칠 것이 있으면 그 까닭을 보이고 머문다
    fn wizard_next(&mut self, cx: &mut Context<Self>) {
        let local = self.api.is_local();
        let Some(w) = &mut self.wizard else { return };
        if self.busy || (local && w.needs_folder_check(cx) && !matches!(w.folder_result(cx), Some(Ok(FolderUse::Code)))) {
            return;
        }
        let values = w.values(cx);
        w.problem = wizard_problem(w.step, &values, local);
        if w.problem.is_none()
            && let Some(next) = w.step.next()
        {
            w.step = next;
        }
        self.check_resume_folder(cx);
        cx.notify();
    }

    fn wizard_back(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.wizard {
            w.problem = None;
            if let Some(prev) = w.step.prev() {
                w.step = prev;
            }
        }
        self.check_resume_folder(cx);
        cx.notify();
    }

    /// 마법사의 폴더 고르기: 기존 코드 폴더(`design` 거짓) 또는 설계 작업 폴더
    fn pick_wizard_folder(&mut self, design: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(seq) = self.wizard.as_ref().map(|w| w.seq) else { return };
        let prompt = if design { "설계 작업 폴더로" } else if self.api.is_local() { "이 폴더 선택" } else { "기존 코드(AS-IS) 폴더로" };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                if let Some(w) = this.wizard.as_mut().filter(|w| w.seq == seq) {
                    let input = if design { &w.design_folder } else { &w.folder };
                    input.update(cx, |state, cx| state.set_value(path.to_string_lossy().into_owned(), window, cx));
                    w.problem = None;
                    w.folder_checked = None;
                }
                // 값을 넣는 것은 입력 사건을 내지 않으므로 여기서 다시 본다
                this.check_resume_folder(cx);
                this.check_wizard_design(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// [만들고 분석 시작]: 프로젝트를 만들고(Git이면 AS-IS 저장소도 넣고) 개요를 연 뒤, 분석 화면과 같은 함수로 첫 분석을 돌린다
    fn start_rebuild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let local = self.api.is_local();
        let Some(w) = &mut self.wizard else { return };
        let v = w.values(cx);
        // 앞 단계의 칸이 비었거나 틀렸으면 그 단계로 옮겨 고치게 한다(예: 서버가 막은 뒤 지운 토큰은 2단계의 토큰 칸에서 다시 적는다)
        if let Some((step, problem)) = wizard_first_problem(&v, local) {
            w.step = step;
            w.problem = Some(problem);
            w.folder_checked = None;
            self.check_resume_folder(cx);
            return cx.notify();
        }
        // 응답이 왔을 때 견줄 것: 보낼 때의 마법사와 열려 있던 프로젝트
        let sent_seq = w.seq;
        let open_before = self.project.as_ref().map(|p| p.summary.slug.clone());
        let project_name = v.name.clone();
        let legacy_kind = v.legacy;
        let body = CreateProject { slug: v.slug.clone(), name: v.name.clone(), root_path: wizard_root_path(&v), description: String::new() };
        let git = match (v.legacy, &v.git_host) {
            (LegacyKind::Git, Some((host_id, provider))) => {
                let path = repo_path_normalized(&v.git_path, &v.git_base_url);
                Some((
                    CreateGitConnection { host_id: host_id.clone(), label: format!("{path} (AS-IS)").chars().take(60).collect(), username: if provider == "bitbucket" { v.git_email.clone() } else { String::new() }, token: v.git_token.clone() },
                    AddProjectRepo { connection_id: String::new(), path, role: "as-is".into(), branch: v.git_branch.clone(), subdir: String::new() },
                ))
            }
            _ => None,
        };
        let local_folder = (v.legacy == LegacyKind::Folder).then(|| PathBuf::from(&v.folder));
        let what = match &local_folder {
            Some(dir) => dir.file_name().and_then(|n| n.to_str()).unwrap_or("기존 코드 폴더").to_string(),
            None => repo_path_normalized(&v.git_path, &v.git_base_url),
        };
        let api = self.api.clone();
        self.busy = true;
        self.error = None;
        ui::run_in(
            window,
            cx,
            move || {
                let made = api.create_project(&body)?;
                // Git 저장소면 연결(토큰)과 AS-IS 저장소를 넣는다(받아 오기는 서버가 뒤에서 한다). 넣지 못해도 만든 프로젝트는 연다
                let repo = git.map(|(conn, mut repo)| -> Result<String, String> {
                    let created = api.create_git_connection(&made.slug, &conn)?;
                    repo.connection_id = created.get("id").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
                    Ok(api.add_repo(&made.slug, &repo)?.id)
                });
                // 만든 뒤에는 내 정보를 받지 못해도 만든 프로젝트를 연다(목록은 프로젝트를 나갈 때 다시 받는다)
                Ok((made.slug.clone(), api.me().ok(), api.project(&made.slug), repo))
            },
            move |this, res, window, cx| {
                this.busy = false;
                let open_now = this.project.as_ref().map(|p| p.summary.slug.clone());
                let same_wizard = this.wizard.as_ref().is_some_and(|w| w.seq == sent_seq);
                let can_move = rebuild_reply_can_move(sent_seq, this.wizard.as_ref().map(|w| w.seq), open_before.as_deref(), open_now.as_deref());
                // 적어 둔 토큰은 성공하든 실패하든 지운다(보낸 그 마법사의 칸)
                if let Some(w) = this.wizard.as_ref().filter(|w| w.seq == sent_seq) {
                    w.git_token.update(cx, |state, cx| state.set_value("", window, cx));
                }
                let (slug, me, opened, repo) = match res {
                    Ok(made) => made,
                    // 이름의 내부 표기 · 주소 중복 · 기존 코드 폴더 같은 까닭은 그 단계로 돌아가 고쳐 다시 보내게 한다
                    Err(err) => {
                        let problem = wizard_retry_problem(&err, legacy_kind);
                        match this.wizard.as_mut().filter(|w| w.seq == sent_seq) {
                            Some(w) => {
                                w.step = wizard_step_for_error(&err);
                                w.problem = Some(problem.clone());
                            }
                            // 그 마법사를 닫았으면 오류가 어디에도 보이지 않으므로 앱 위쪽에 보인다
                            None => this.error = Some(format!("새 리빌드 프로젝트({project_name})를 만들지 못했습니다: {problem}")),
                        }
                        // 그 사이 다른 프로젝트를 열었으면 마법사가 보이지 않으므로 지금 화면에도 알린다
                        if same_wizard && !can_move {
                            this.error = Some(format!("새 리빌드 프로젝트({project_name})를 만들지 못했습니다: {problem} 프로젝트 목록의 마법사에서 고쳐 다시 보내십시오."));
                        }
                        return;
                    }
                };
                if let Some(me) = me {
                    this.me = me;
                }
                if same_wizard {
                    this.wizard = None;
                }
                // 이 컴퓨터의 기존 코드 폴더는 [분석 · 설계]의 AS-IS 폴더로 남긴다(다음 분석 · 설계 작업 맥락이 같은 폴더를 쓴다)
                if let Some(dir) = &local_folder {
                    let mut cfg = local_settings::load();
                    cfg.set_as_is_workspace(&this.api.server, &slug, Some(dir.to_string_lossy().into_owned()));
                    if let Err(err) = local_settings::save(&cfg) {
                        this.error = Some(format!("기존 코드 폴더를 이 컴퓨터 설정에 남기지 못했습니다: {err}. [{}]에서 다시 고르십시오", menu_label("analysis")));
                    }
                }
                match opened {
                    Ok(project) => {
                        // 기다리는 사이 다른 프로젝트를 열었거나 마법사를 닫았으면 그 화면을 덮어쓰지 않는다. 목록만 새로 받고 알린다(첫 분석은 뒤에서 그대로 시작한다)
                        if can_move {
                            this.project = Some(project);
                        } else {
                            this.reload_me(cx);
                            this.notice = Some(format!(
                                "새 리빌드 프로젝트({project_name})를 만들었습니다. 기다리는 사이 다른 화면을 열어 지금 화면은 그대로 둡니다. 첫 분석은 뒤에서 시작했으니 프로젝트 목록에서 그 프로젝트를 열면 진행 상황이 보입니다."
                            ));
                        }
                        match repo {
                            Some(Err(err)) => {
                                this.first_run = Some(FirstAnalysis {
                                    slug: slug.clone(),
                                    what,
                                    started: Instant::now(),
                                    phase: FirstPhase::Failed {
                                        why: format!("프로젝트는 만들었지만 AS-IS 저장소를 넣지 못했습니다: {err}. [{}]에서 쓰임을 AS-IS 코드로 연결한 뒤 [{}]에서 분석하십시오", menu_label("repos"), menu_label("analysis")),
                                        go: "repos",
                                    },
                                });
                            }
                            Some(Ok(repo_id)) => this.start_first_analysis(slug, what, None, Some(repo_id), cx),
                            None => this.start_first_analysis(slug, what, local_folder, None, cx),
                        }
                        if can_move {
                            this.open_menu("overview", window, cx);
                        }
                    }
                    Err(err) => this.error = Some(format!("프로젝트를 만들었지만 열지 못했습니다: {err}")),
                }
            },
        );
    }

    /// 마법사로 만든 프로젝트의 첫 분석을 뒤에서 돌린다(분석 화면의 [분석 실행]과 같은 함수). 개요가 진행 상황을 보이고, 끝나면 '다음: 초안 만들기'를 강조한다
    fn start_first_analysis(&mut self, slug: String, what: String, folder: Option<PathBuf>, repo: Option<String>, cx: &mut Context<Self>) {
        let api = self.api.clone();
        // [분석 · 설계]가 이 분석을 알게 표에 적는다(그동안 [분석 실행]을 끄고 '첫 분석이 도는 중…'을 보인다). 분석이 끝나거나 실패하면 표에서 지운다
        let mark = crate::analysis_page::AnalysisRunMark::start(&api.server, &slug, &what, true);
        self.first_run = Some(FirstAnalysis { slug: slug.clone(), what, started: Instant::now(), phase: FirstPhase::Running });
        let for_slug = slug.clone();
        ui::run(
            cx,
            move || {
                let _running = mark;
                // 저장소를 받지 못했으면 [저장소]로, 분석이 실패했으면 [분석 · 설계]로 보낸다
                let repo_ids = match repo {
                    Some(id) => match wait_for_repo(&api, &for_slug, &id) {
                        Ok(()) => vec![id],
                        Err(why) => return Ok(Err((why, "repos"))),
                    },
                    None => Vec::new(),
                };
                Ok(crate::analysis_page::analyze_now(&api, &for_slug, Vec::new(), repo_ids, folder).map(|(rep, _)| rep.summary).map_err(|why| (why, "analysis")))
            },
            move |this, res: Result<Result<String, (String, &'static str)>, String>, cx| {
                if let Some(run) = this.first_run.as_mut().filter(|r| r.slug == slug) {
                    run.phase = match res {
                        Ok(Ok(summary)) => FirstPhase::Done(summary),
                        Ok(Err((why, go))) => FirstPhase::Failed { why, go },
                        Err(why) => FirstPhase::Failed { why, go: "analysis" },
                    };
                }
                // 개요의 1단계 카드도 바로 바꾼다. [분석 · 설계]를 열어 두었으면 그 화면의 분석 목록도 다시 받는다(막아 둔 [분석 실행]도 푼다)
                if this.project.as_ref().is_some_and(|p| p.summary.slug == slug) {
                    if let Page::Analysis(view) = &this.page {
                        view.update(cx, |v, cx| v.reload(cx));
                    }
                    this.load_overview(slug, cx);
                }
            },
        );
    }

    /// [고급] 빈 프로젝트 직접 만들기: 이 컴퓨터의 서버에 붙어 있을 때 설계 작업 폴더를 창에서 고른다
    fn pick_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("이 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                if let Some(form) = &this.new_project {
                    form.root.update(cx, |state, cx| state.set_value(path.to_string_lossy().into_owned(), window, cx));
                }
                this.check_new_root(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 새 프로젝트 폼의 설계 작업 폴더를 미리 본다(이 컴퓨터의 서버일 때만: 서버 컴퓨터의 폴더를 이 컴퓨터에서 볼 수 있다)
    fn check_new_root(&mut self, cx: &mut Context<Self>) {
        let local = self.api.is_local();
        if let Some(form) = &mut self.new_project {
            let path = form.root.read(cx).value().trim().to_string();
            form.root_warning = if local { design_folder_problem(&path) } else { None };
        }
        cx.notify();
    }

    /// 이름을 고치면, 주소를 사람이 고치지 않은 동안 이름에서 주소 후보를 만들어 넣는다
    fn suggest_slug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &self.new_project
            && !form.slug_touched
        {
            let candidate = slug_from_name(&form.name.read(cx).value());
            form.slug.update(cx, |state, cx| state.set_value(candidate, window, cx));
        }
        cx.notify();
    }

    /// [고급]: 마법사 대신 빈 프로젝트 직접 만들기 폼을 연다
    fn open_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wizard = None;
        self.error = None;
        let local = self.api.is_local();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("프로젝트 이름. 예: 주문 관리 리빌드"));
        let slug = cx.new(|cx| InputState::new(window, cx).placeholder("영문 소문자·숫자·붙임표. 예: order-admin"));
        let root = cx.new(|cx| InputState::new(window, cx).placeholder(if local { "비워 두면 앱 폴더 안에 새 설계 작업 폴더를 만듭니다" } else { "Git 설계 저장소를 쓰려면 비워 두고 [저장소]에서 연결" }));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder("설명(선택)"));
        let _subscriptions = vec![
            cx.subscribe_in(&name, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(form) = &mut this.new_project {
                        form.name_error = None;
                    }
                    this.suggest_slug(window, cx);
                }
            }),
            // 적는 동안 내부 표기를 미리 본다(서버와 같은 검사)
            cx.subscribe_in(&description, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(form) = &mut this.new_project {
                        form.description_error = None;
                    }
                    cx.notify();
                }
            }),
            cx.subscribe_in(&slug, window, |this: &mut Self, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    // 주소 칸을 비우면 다시 이름에서 후보를 만든다
                    let touched = !input.read(cx).value().trim().is_empty();
                    if let Some(form) = &mut this.new_project {
                        form.slug_touched = touched;
                    }
                    cx.notify();
                }
            }),
            cx.subscribe_in(&root, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.check_new_root(cx);
                }
            }),
        ];
        self.new_project = Some(NewProject { show_options: false, slug, name, root, description, slug_touched: false, root_warning: None, name_error: None, description_error: None, _subscriptions });
        cx.notify();
    }

    /// [고급] 폼의 [만들기]: 프로젝트를 만들고 그 프로젝트의 개요를 바로 연다
    fn create_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.new_project else { return };
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let body = CreateProject { slug: value(&form.slug), name: value(&form.name), root_path: value(&form.root), description: value(&form.description) };
        let problem = if body.name.is_empty() {
            Some("이름을 적으십시오".to_string())
        } else {
            customer_text_problem(&body.name, "프로젝트 이름")
                .or_else(|| customer_text_problem(&body.description, "프로젝트 설명"))
                .or_else(|| slug_problem(&body.slug).map(str::to_string))
                .or_else(|| form.root_warning.clone())
        };
        if let Some(problem) = problem {
            self.error = Some(problem);
            return cx.notify();
        }
        let api = self.api.clone();
        self.busy = true;
        self.error = None;
        ui::run_in(
            window,
            cx,
            move || {
                let made = api.create_project(&body)?;
                Ok((api.me()?, api.project(&made.slug)))
            },
            |this, res, window, cx| {
                this.busy = false;
                match res {
                    Ok((me, opened)) => {
                        this.me = me;
                        this.new_project = None;
                        match opened {
                            Ok(project) => {
                                this.project = Some(project);
                                this.open_menu("overview", window, cx);
                            }
                            Err(err) => this.error = Some(format!("프로젝트를 만들었지만 열지 못했습니다: {err}")),
                        }
                    }
                    // 이름·설명의 내부 표기 때문이면 그 칸 아래에 보인다
                    Err(err) => match (project_text_field(&err), this.new_project.as_mut()) {
                        (Some(ProjectTextField::Name), Some(form)) => form.name_error = Some(err),
                        (Some(ProjectTextField::Description), Some(form)) => form.description_error = Some(err),
                        _ => this.error = Some(err),
                    },
                }
            },
        );
    }

    // ---- 그리기

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let menu: &[MenuItem] = self.project.as_ref().map(|p| p.menu.as_slice()).unwrap_or(&self.me.menu);
        let grouped = design_tabs(menu).is_some();
        let active = stage_parent(&self.active, grouped);
        // 리빌드 단계 메뉴에는 단계 번호를 붙인다(1단계가 보이는 사람에게만)
        let numbered = self.project.is_some() && feedev_core::shows_step_numbers(menu);
        let item = |menu: &MenuItem, active: &str, cx: &mut Context<Self>| {
            let id = menu.id.clone();
            SidebarMenuItem::new(menu_entry_label(menu, numbered)).icon(icon_of(&menu.id)).active(menu.id == active).on_click(cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx)))
        };
        // 묶음 제목이 처음 나온 순서대로 묶는다
        let mut sections: Vec<(String, Vec<SidebarMenuItem>)> = Vec::new();
        let is_setting = |m: &MenuItem| matches!(m.id.as_str(), "members" | "users" | "git-hosts" | "settings");
        for m in menu.iter().filter(|m| !is_setting(m) && stage_parent(&m.id, grouped) == m.id) {
            let built = item(m, active, cx);
            match sections.iter_mut().find(|(name, _)| *name == m.section) {
                Some((_, list)) => list.push(built),
                None => sections.push((m.section.clone(), vec![built])),
            }
        }
        let title = self.project.as_ref().map(|p| p.summary.name.clone()).unwrap_or_else(|| "FEEDEV".into());
        let subtitle = self.project.as_ref().map(|p| format!("내 역할: {}", p.summary.role_name)).unwrap_or_else(|| "프로젝트 고르기".into());
        let mut sidebar = Sidebar::new("main-sidebar").w(px(220.)).header(SidebarHeader::new().child(v_flex().flex_1().overflow_hidden().child(div().font_semibold().child(title)).child(div().text_xs().text_color(cx.theme().muted_foreground).child(subtitle))));
        if self.project.is_some() {
            sidebar = sidebar.child(SidebarGroup::new("").child(SidebarMenu::new().children([SidebarMenuItem::new("프로젝트 목록").icon(IconName::ChevronLeft).on_click(cx.listener(|this, _, window, cx| {
                if !this.ask_before_leaving_work(window, cx, |this, _, cx| this.close_project(cx)) {
                    this.close_project(cx);
                }
            }))])));
        }
        for (name, items) in sections {
            sidebar = sidebar.child(SidebarGroup::new(name).child(SidebarMenu::new().children(items)));
        }
        // 이 컴퓨터의 설정: 서버가 준 메뉴가 아니라 앱이 늘 둔다(왼쪽 아래 [이름 · 설정] 패널)
        let local = [("local-llm", LOCAL_LLM_LABEL, IconName::Bot), ("local-agents", LOCAL_AGENTS_LABEL, IconName::SquareTerminal)].map(|(id, label, icon)| {
            Button::new(id).ghost().small().icon(icon).label(label).on_click(cx.listener(move |this, _, window, cx| this.open_local(id, window, cx)))
        });
        sidebar.footer(
            SidebarFooter::new().child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .when(self.settings_open, |panel| panel
                        .children(menu.iter().filter(|m| is_setting(m)).map(|m| {
                            let id = m.id.clone();
                            Button::new(SharedString::from(id.clone())).ghost().small().icon(icon_of(&id)).label(m.label.clone()).on_click(cx.listener(move |this, _, window, cx| this.open_menu(&id, window, cx)))
                        }))
                        .children(local)
                        .child(ui::row()
                            .child(Button::new("account").ghost().small().label("내 계정").on_click(cx.listener(|this, _, window, cx| this.open_account(window, cx))))
                            .child(Button::new("logout").ghost().small().label("로그아웃").on_click(cx.listener(|this, _, window, cx| {
                                if !this.ask_before_leaving_work(window, cx, |this, _, cx| this.logout(cx)) {
                                    this.logout(cx);
                                }
                            })))))
                    .child(Button::new("user-settings").ghost().icon(IconName::Settings).label(format!("{} · 설정", self.me.user.name)).on_click(cx.listener(|this, _, _, cx| {
                        this.settings_open = !this.settings_open;
                        cx.notify();
                    }))),
            ),
        )
    }

    fn dismiss_source_modal_now(&mut self, cx: &mut Context<Self>) {
        if self.source_modal.take().is_some()
            && let Page::Review(rv) = &self.page
        {
            rv.update(cx, |v, cx| v.set_modal_open(false, false, cx));
        }
    }

    /// 2번 메뉴 상단 [소스 코드] 단추: 닫혀 있으면 현재 맥락으로 오른쪽에서 열고, 열려 있으면 오른쪽으로 닫는다.
    fn toggle_source_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((modal, _)) = &self.source_modal
            && !modal.read(cx).is_closing()
        {
            modal.update(cx, |m, cx| m.request_close(cx));
            return;
        }
        self.open_source_modal(None, window, cx);
    }

    /// 2번 메뉴([설계 검토] · [설계 작업])에서 설계 소스 코드 사이드 모달을 연다.
    fn open_source_modal(
        &mut self,
        custom: Option<SourceContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.clone() else { return };
        if !feedev_core::has(&project.permissions, feedev_core::perm::DESIGN_INTERNAL) {
            return;
        }
        if !matches!(self.page, Page::Review(_) | Page::Work { .. }) {
            return;
        }
        if let Some((existing, _)) = &self.source_modal
            && !existing.read(cx).is_closing()
            && custom.is_none()
        {
            return;
        }

        let agent_busy = self
            .work
            .as_ref()
            .is_some_and(|w| w.view.read(cx).is_agent_working());

        let mut target = custom.unwrap_or_else(|| match &self.page {
            Page::Review(rv) => rv.read(cx).source_context(),
            Page::Work { view, .. } => view.read(cx).default_source_context(),
            _ => SourceContext {
                version: "work".into(),
                ..Default::default()
            },
        });
        target.agent_busy |= agent_busy;

        if let Page::Review(rv) = &self.page {
            rv.update(cx, |v, cx| v.set_modal_open(true, false, cx));
        }

        let api = self.api.clone();
        let modal = cx.new(|cx| SourceModalView::new(api, &project, target, window, cx));
        let sub = cx.subscribe_in(&modal, window, |this, _, ev: &SourceModalEvent, window, cx| {
            match ev {
                SourceModalEvent::Saved => {
                    if let Some(held) = &this.work {
                        let w = held.view.clone();
                        w.update(cx, |v, cx| v.reload_after_source_edit(window, cx));
                    }
                }
                SourceModalEvent::SyncReview {
                    screen_id,
                    state_id,
                } => {
                    if let Page::Review(rv) = &this.page {
                        let rv = rv.clone();
                        let sc = screen_id.clone();
                        let st = state_id.clone();
                        rv.update(cx, |v, cx| v.sync_from_source_modal(sc, st, cx));
                    }
                }
                SourceModalEvent::Closed { saved_any } => {
                    let saved = *saved_any;
                    this.source_modal = None;
                    match &this.page {
                        Page::Review(rv) => {
                            let rv = rv.clone();
                            rv.update(cx, |v, cx| v.set_modal_open(false, saved, cx));
                        }
                        Page::Work { view, .. } if saved => {
                            let view = view.clone();
                            view.update(cx, |v, cx| v.reload_after_source_edit(window, cx));
                        }
                        _ => {}
                    }
                    cx.notify();
                }
            }
        });
        self.source_modal = Some((modal, sub));
        cx.notify();
    }

    fn design_tab_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !matches!(self.page, Page::Review(_) | Page::Work { .. }) {
            return None;
        }
        let project = self.project.as_ref()?;
        let tabs = design_tabs(&project.menu)?;
        let can_view_source =
            feedev_core::has(&project.permissions, feedev_core::perm::DESIGN_INTERNAL);
        let modal_open = self
            .source_modal
            .as_ref()
            .is_some_and(|(m, _)| !m.read(cx).is_closing());
        let mut bar = TabBar::new("design-tabs")
            .underline()
            .prefix(div().w_3())
            .selected_index(usize::from(self.active == "work"))
            .children(tabs.map(|m| Tab::new().prefix(Icon::new(icon_of(&m.id)).size_4()).label(m.label.clone())))
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                let target = if *index == 0 { "review" } else { "work" };
                if this.active != target {
                    this.open_menu(target, window, cx);
                }
            }));
        if can_view_source {
            let toggle = Button::new("menu2-toggle-source")
                .small()
                .ghost()
                .selected(modal_open)
                .icon(if modal_open {
                    IconName::PanelRightClose
                } else {
                    IconName::FileText
                })
                .label(if modal_open { "영역 닫기" } else { "영역 코드" })
                .tooltip(if modal_open {
                    "설계 영역 코드 사이드 창 닫기 (Esc)"
                } else {
                    "현재 검토 화면·항목의 연결 코드 영역만 뽑아 탐색·편집합니다"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_source_modal(window, cx);
                }));
            bar = bar.suffix(h_flex().items_center().pr_3().child(toggle));
        }
        Some(div().w_full().flex_shrink_0().child(bar))
    }

    /// 위쪽 띠: 설계 작업 화면을 떠나 있는 동안 그 실행이 어떤지와 [보기] · [멈추기]
    fn work_band(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.active == "work" {
            return None;
        }
        let held = self.work.as_ref()?;
        let band = held.view.read(cx).run_band()?;
        let view = held.view.clone();
        let mut row = h_flex()
            .gap_2()
            .items_center()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().text_sm().font_semibold().child(band.text()))
            .child(div().flex_1())
            .child(Button::new("band-view").xsmall().primary().label("보기").on_click(cx.listener(|this, _, window, cx| this.open_menu("work", window, cx))));
        if band.can_stop() {
            row = row.child(Button::new("band-stop").xsmall().label("멈추기").on_click(cx.listener(move |_, _, _, cx| view.update(cx, |v, cx| v.stop_run(cx)))));
        } else if band == RunBand::Finished {
            // 결과는 [설계 작업]의 실행 이력에도 남는다
            row = row.child(Button::new("band-close").small().ghost().icon(IconName::Close).tooltip("알림 닫기").accessibility_label("알림 닫기").on_click(cx.listener(|this, _, _, cx| {
                this.work = None;
                cx.notify();
            })));
        }
        Some(row)
    }

    fn projects_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_create = feedev_core::has(&self.me.system_permissions, sysperm::PROJECTS);
        let mut page = ui::page("projects", "프로젝트", cx);
        if can_create {
            let open = self.wizard.is_some() || self.new_project.is_some();
            // 만드는 동안에는 닫지 않는다(늦게 온 응답이 다시 연 마법사를 고치지 않게)
            let toggle = Button::new("new-project").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.toggle_wizard(window, cx)));
            page = page.child(ui::row().child(if open { toggle.ghost().label("취소") } else { toggle.primary().icon(IconName::Plus).label("새 리빌드 프로젝트") }));
        }
        if let Some(w) = &self.wizard {
            page = page.child(self.wizard_box(w, cx));
        }
        if let Some(form) = &self.new_project {
            page = page.child(self.advanced_box(form, cx));
        }
        // 폼을 연 동안에는 빈 상태 안내를 감춘다
        if self.me.projects.is_empty() && self.new_project.is_none() && self.wizard.is_none() {
            page = page.child(note(if can_create { "첫 프로젝트를 만들어 시작하십시오." } else { "참여 중인 프로젝트가 없습니다. 관리자에게 초대를 요청하십시오." }, cx));
        }
        // 새 프로젝트를 만드는 동안에는 다른 프로젝트를 열지 않는다(카드를 눌러도 열지 않는다)
        let busy = self.busy;
        let list = self.me.projects.iter().enumerate().map(|(ix, p)| {
            let slug = p.slug.clone();
            div()
                .id(("project", ix))
                .max_w(px(720.))
                .p_4()
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius)
                .when(!busy, |d| d.cursor_pointer().hover(|s| s.bg(cx.theme().accent)))
                .when(busy, |d| d.opacity(0.6))
                .on_click(cx.listener(move |this, _, window, cx| this.open_project(slug.clone(), window, cx)))
                .child(h_flex().gap_2().items_center().child(div().font_semibold().child(p.name.clone())).child(chip(p.role_name.clone(), cx)).children(p.archived.then(|| chip("보관됨", cx))))
                .child(note(if p.description.is_empty() { p.slug.clone() } else { format!("{} · {}", p.slug, p.description) }, cx))
        });
        page.children(list).into_any_element()
    }

    /// 새 리빌드 프로젝트 마법사
    fn wizard_box(&self, w: &RebuildWizard, cx: &mut Context<Self>) -> Div {
        let local = self.api.is_local();
        let danger = cx.theme().danger;
        let check_folder = local && w.needs_folder_check(cx);
        let folder_result = w.folder_result(cx);
        let choice = |id: &'static str, label: &'static str, on: bool| Button::new(id).small().label(label).selected(on).toggled(on).disabled(self.busy);
        let folder_field = |design: bool, cx: &mut Context<Self>| {
            let (id, title, input) = if design {
                ("wz-pick-design", "빈 폴더 또는 기존 FEEDEV 설계 폴더", &w.design_folder)
            } else {
                ("wz-pick-legacy", if local { "기존 코드 또는 FEEDEV 설계 폴더" } else { "기존 코드 폴더 경로" }, &w.folder)
            };
            let pick = Button::new(id).small().icon(IconName::FolderOpen).label("폴더 고르기").disabled(self.busy)
                .on_click(cx.listener(move |this, _, window, cx| this.pick_wizard_folder(design, window, cx)));
            field(title, ui::row().child(div().flex_1().min_w_0().child(Input::new(input).disabled(self.busy))).child(pick), cx)
        };
        let mut b = v_flex()
            .max_w(px(720.))
            .gap_3()
            .p_4()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(ui::row().child(div().font_semibold().child(w.step.title())).child(note(format!("{} / {}", w.step.number(), WizardStep::ALL.len()), cx)));
        match w.step {
            WizardStep::Name => {
                let slug = w.slug.read(cx).value().trim().to_string();
                let slug_note = match slug_problem(&slug) {
                    _ if slug.is_empty() => note("영문 소문자로 시작해 소문자, 숫자, -만 입력하세요. 최대 40자입니다.", cx),
                    Some(problem) => div().text_sm().text_color(danger).child(problem),
                    None => note(format!("프로젝트 링크: {}/p/{slug}/", self.api.server), cx),
                };
                b = b.child(field("프로젝트 이름 (고객 화면과 설계 문서에 공개)", Input::new(&w.name), cx)).child(field("프로젝트 주소", Input::new(&w.slug), cx)).child(slug_note);
            }
            WizardStep::Legacy => {
                b = b
                    .child(note(if local && w.legacy == LegacyKind::Folder { "기존 코드는 읽기 전용으로 분석합니다. 설계 폴더를 고르면 이전 작업을 이어갈 수 있습니다." } else { "기존 코드는 읽기 전용으로 분석합니다." }, cx))
                    .child(
                        ui::row()
                            .child(choice("wz-legacy-folder", "이 컴퓨터 폴더", w.legacy == LegacyKind::Folder).on_click(cx.listener(|this, _, _, cx| this.set_wizard_legacy(LegacyKind::Folder, cx))))
                            .child(choice("wz-legacy-git", "Git 저장소", w.legacy == LegacyKind::Git).on_click(cx.listener(|this, _, _, cx| this.set_wizard_legacy(LegacyKind::Git, cx)))),
                    );
                b = match w.legacy {
                    LegacyKind::Folder => {
                        let b = b.child(folder_field(false, cx));
                        match folder_result {
                            _ if !local => b.child(note("로컬에서 분석하고 결과만 서버로 보냅니다. [분석 · 설계]의 AS-IS 폴더로 저장됩니다.", cx)),
                            _ if !check_folder => b,
                            None => b.child(note("등록된 프로젝트와 저장된 설계를 확인하는 중…", cx)),
                            Some(Ok(FolderUse::Code)) => b.child(note("기존 코드를 분석하면 [분석 · 설계]의 AS-IS 폴더로 저장됩니다.", cx)),
                            Some(Ok(selection)) => b.child(self.resume_panel(selection, w, cx)),
                            Some(Err(err)) => b.child(error_banner(&format!("기존 프로젝트를 확인할 수 없습니다. {err}"), cx))
                                .child(ui::row().child(Button::new("wz-retry-folder").small().label("다시 확인").on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(w) = &mut this.wizard {
                                        w.folder_checked = None;
                                    }
                                    this.check_resume_folder(cx);
                                    cx.notify();
                                })))),
                        }
                    }
                    LegacyKind::Git => {
                        let can_add_hosts = feedev_core::has(&self.me.system_permissions, sysperm::GIT_HOSTS);
                        let hosts = if w.hosts.is_empty() && can_add_hosts {
                            // 적던 마법사는 그대로 남는다. [프로젝트]로 돌아오면 넣은 호스트를 다시 받는다
                            ui::row()
                                .child(note("호스트를 추가하고 [프로젝트]로 돌아오세요. 입력한 내용은 유지됩니다.", cx))
                                .child(Button::new("wz-open-hosts").small().label("Git 호스트 열기").on_click(cx.listener(|this, _, window, cx| this.open_menu("git-hosts", window, cx))))
                        } else if w.hosts.is_empty() {
                            div().child(note("쓸 수 있는 Git 호스트가 없습니다. 시스템 관리자가 [Git 호스트]에서 먼저 넣어야 합니다.", cx))
                        } else {
                            ui::row().flex_wrap().children(w.hosts.iter().enumerate().map(|(ix, h)| {
                                Button::new(("wz-host", ix)).small().label(h.name.clone()).selected(ix == w.host).toggled(ix == w.host).on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(w) = &mut this.wizard {
                                        w.host = ix;
                                        w.problem = None;
                                    }
                                    cx.notify();
                                }))
                            }))
                        };
                        let bitbucket = w.hosts.get(w.host).is_some_and(|h| h.provider == "bitbucket");
                        b.child(field("Git 호스트", hosts, cx))
                            .child(field("토큰", Input::new(&w.git_token), cx))
                            .children(bitbucket.then(|| field("Atlassian 계정 이메일", Input::new(&w.git_email), cx)))
                            .child(field("저장소", Input::new(&w.git_path), cx))
                            .child(field("가지", Input::new(&w.git_branch), cx))
                            .child(note(format!("AS-IS 코드로 연결합니다. 서버에 암호화한 토큰은 다시 볼 수 없습니다. 연결은 [{}]에서 변경하세요.", menu_label("repos")), cx))
                    }
                };
            }
            WizardStep::Design => {
                let (auto_label, folder_label) = if local { ("새 폴더 생성 (권장)", "직접 선택") } else { ("폴더 없이 만들기", "서버 경로 입력") };
                b = b
                    .child(note("기존 코드 폴더와 다른 곳에 새 설계를 저장하세요.", cx))
                    .child(
                        ui::row()
                            .child(choice("wz-design-auto", auto_label, w.design == DesignChoice::Auto).on_click(cx.listener(|this, _, _, cx| this.set_wizard_design(DesignChoice::Auto, cx))))
                            .child(choice("wz-design-folder", folder_label, w.design == DesignChoice::Folder).on_click(cx.listener(|this, _, _, cx| this.set_wizard_design(DesignChoice::Folder, cx)))),
                    );
                b = match (w.design, local) {
                    (DesignChoice::Auto, true) => b.child(note("FEEDEV 앱 폴더 안에 새 폴더를 만듭니다.", cx)),
                    (DesignChoice::Auto, false) => b.child(note(format!("프로젝트를 만든 뒤 [{}]에서 Git 설계 저장소를 연결하세요.", menu_label("repos")), cx)),
                    (DesignChoice::Folder, true) => {
                        // 폴더는 칸을 고칠 때 뒤에서 본다. 그리는 동안에는 본 결과만 읽는다(잠든 네트워크 공유도 화면을 붙잡지 않게)
                        let key = design_check_key(&w.values(cx));
                        let cached = cached_design_warning(w.design_checked.as_ref(), &key);
                        let checking = w.design_checking && cached.is_none() && !key.0.is_empty();
                        // 같은 글이 아래에 [다음]을 막은 까닭으로도 보이면 한 번만 보인다
                        let warning = cached.filter(|p| w.problem.as_deref() != Some(*p)).map(str::to_string);
                        b.child(folder_field(true, cx))
                            .children(warning.map(|p| error_banner(&p, cx)))
                            .children(checking.then(|| note("고른 폴더를 확인하는 중…", cx)))
                    }
                    (DesignChoice::Folder, false) => b.child(field("서버의 설계 작업 폴더 경로", Input::new(&w.design_folder), cx)).child(note("프로젝트를 만들 때 서버에서 경로를 확인합니다.", cx)),
                };
            }
            WizardStep::Start => {
                let v = w.values(cx);
                let legacy = match v.legacy {
                    LegacyKind::Folder => format!("이 컴퓨터 폴더 {}", v.folder),
                    LegacyKind::Git => format!("Git 저장소 {}{} (AS-IS 코드)", repo_path_normalized(&v.git_path, &v.git_base_url), if v.git_branch.is_empty() { String::new() } else { format!(" · {}", v.git_branch) }),
                };
                let design = match (v.design, local) {
                    (DesignChoice::Auto, true) => "앱이 새 빈 폴더를 만듦".to_string(),
                    (DesignChoice::Auto, false) => format!("폴더 없이 만듦([{}]에서 Git 설계 저장소 연결)", menu_label("repos")),
                    (DesignChoice::Folder, _) => v.design_folder.clone(),
                };
                let line = |label: &'static str, value: String, cx: &App| h_flex().gap_2().items_start().child(div().w(px(110.)).flex_shrink_0().text_sm().text_color(cx.theme().muted_foreground).child(label)).child(div().flex_1().min_w_0().text_sm().child(value));
                b = b
                    .child(line("이름 · 주소", format!("{} · {}", v.name, v.slug), cx))
                    .child(line("기존 코드", legacy, cx))
                    .child(line("설계 작업 폴더", design, cx))
                    .child(note("프로젝트를 만들면 기존 코드 분석을 바로 시작합니다.", cx));
            }
        }
        if let Some(problem) = &w.problem {
            b = b.child(error_banner(problem, cx));
        }
        let mut nav = ui::row().children(w.step.prev().map(|_| Button::new("wz-back").small().ghost().label("이전").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.wizard_back(cx)))));
        nav = if w.step == WizardStep::Start {
            nav.child(Button::new("wz-start").small().primary().label("만들고 분석 시작").loading(self.busy).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.start_rebuild(window, cx))))
        } else if check_folder && !matches!(folder_result, Some(Ok(FolderUse::Code))) {
            nav
        } else {
            nav.child(Button::new("wz-next").small().primary().label("다음").on_click(cx.listener(|this, _, _, cx| this.wizard_next(cx))))
        };
        b.child(nav.child(div().flex_1()).child(Button::new("wz-advanced").small().ghost().label("빈 프로젝트 만들기").tooltip("고급 · 기존 코드 없이 폴더와 설명 직접 설정").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.open_advanced(window, cx)))))
    }

    fn set_wizard_legacy(&mut self, legacy: LegacyKind, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.wizard {
            w.legacy = legacy;
            w.problem = None;
        }
        self.check_resume_folder(cx);
        self.check_wizard_design(cx);
        cx.notify();
    }

    fn set_wizard_design(&mut self, design: DesignChoice, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.wizard {
            w.design = design;
            w.problem = None;
        }
        self.check_wizard_design(cx);
        cx.notify();
    }

    /// [고급] 빈 프로젝트 직접 만들기 폼
    fn advanced_box(&self, form: &NewProject, cx: &mut Context<Self>) -> Div {
        let local = self.api.is_local();
        let name = form.name.read(cx).value().trim().to_string();
        let slug = form.slug.read(cx).value().trim().to_string();
        let description = form.description.read(cx).value().trim().to_string();
        // 이름·설명은 고객 화면과 설계 문서에 보인다. 서버와 같은 내부 표기 검사를 적는 동안 미리 하고, 서버가 막은 문구도 그 칸 아래에 둔다
        let name_problem = form.name_error.clone().or_else(|| customer_text_problem(&name, "프로젝트 이름"));
        let description_problem = form.description_error.clone().or_else(|| customer_text_problem(&description, "프로젝트 설명"));
        let danger = cx.theme().danger;
        // 주소는 적는 동안 검사한다
        let slug_note = match slug_problem(&slug) {
            _ if slug.is_empty() => note("영문 소문자로 시작해 소문자, 숫자, -만 입력하세요. 최대 40자입니다.", cx),
            Some(problem) => div().text_sm().text_color(cx.theme().danger).child(problem),
            None => note(format!("프로젝트 링크: {}/p/{slug}/", self.api.server), cx),
        };
        let blocked = name.is_empty() || slug_problem(&slug).is_some() || form.root_warning.is_some() || name_problem.is_some() || description_problem.is_some();
        let mut box_ = v_flex()
            .max_w(px(640.))
            .gap_3()
            .p_4()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(ui::row().child(div().font_semibold().child("빈 프로젝트 만들기")).child(Button::new("to-wizard").small().ghost().icon(IconName::ChevronLeft).label("마법사로 돌아가기").on_click(cx.listener(|this, _, window, cx| this.open_wizard(window, cx)))))
            .child(field("프로젝트 이름 (고객 화면과 설계 문서에 공개)", Input::new(&form.name), cx))
            .children(name_problem.map(|p| div().text_sm().text_color(danger).child(p)))
            .child(field("프로젝트 주소", Input::new(&form.slug), cx))
            .child(slug_note);
        let create_row = ui::row()
            .child(Button::new("create-project").primary().label("만들기").loading(self.busy).disabled(self.busy || blocked).on_click(cx.listener(|this, _, window, cx| this.create_project(window, cx))));
        // 설계 작업 폴더와 설명은 [폴더·설명 추가]를 펼쳐 적는다. 그 칸에 문제가 있으면 접지 않고 보인다
        let forced = form.root_warning.is_some() || description_problem.is_some();
        if !forced {
            box_ = box_.child(ui::row().child(Button::new("project-options").ghost().small().label(if form.show_options { "폴더·설명 접기" } else { "폴더·설명 추가" }).on_click(cx.listener(|this, _, _, cx| {
                if let Some(form) = &mut this.new_project {
                    form.show_options = !form.show_options;
                }
                cx.notify();
            }))));
        }
        if !(form.show_options || forced) {
            // 접어 둔 동안에도 어디에 만드는지 한 줄로 알린다
            let root_value = form.root.read(cx).value().trim().to_string();
            let what = if !root_value.is_empty() {
                format!("설계 작업 폴더: {root_value}")
            } else if local {
                "FEEDEV 앱 폴더 안에 새 설계 작업 폴더를 만듭니다.".to_string()
            } else {
                format!("프로젝트를 만든 뒤 [{}]에서 Git 설계 저장소를 연결하세요.", menu_label("repos"))
            };
            return box_.child(note(what, cx)).child(create_row);
        }
        box_ = box_
            .child(field("설계 작업 폴더 (기존 코드 폴더와 다른 곳)", Input::new(&form.root), cx))
            .children(local.then(|| ui::row().child(Button::new("pick-root").small().icon(IconName::FolderOpen).label("폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_root(window, cx)))).child(note("빈 폴더 또는 기존 FEEDEV 설계 폴더", cx))))
            .child(note(
                if local {
                    format!("비워 두면 앱 폴더 안에 새 폴더를 만듭니다. 기존 코드는 [{}]에서 연결하세요.", menu_label("analysis"))
                } else {
                    format!("서버의 폴더 경로를 입력하거나, 비워 두고 나중에 [{}]에서 Git 설계 저장소를 연결하세요.", menu_label("repos"))
                },
                cx,
            ));
        if let Some(warning) = &form.root_warning {
            box_ = box_.child(error_banner(warning, cx)).children(local.then(|| {
                ui::row().child(Button::new("clear-root").xsmall().label("비우고 새 폴더로 시작").on_click(cx.listener(|this, _, window, cx| {
                    if let Some(form) = &this.new_project {
                        form.root.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    this.check_new_root(cx);
                })))
            }));
        }
        box_.child(field("설명(선택) · 고객 화면과 설계 문서에 보입니다", Input::new(&form.description), cx)).children(description_problem.map(|p| div().text_sm().text_color(danger).child(p))).child(create_row)
    }

    /// 설치 경로와 버전은 펼쳐서 확인한다. 외부 모델 연결과 빠진 도구는 접어도 보인다.
    fn ai_card(&self, cx: &mut Context<Self>) -> Div {
        let status = match &self.ai {
            _ if self.ai_checking => "확인 중…".into(),
            Some(ai) => tool_summary(ai),
            None => "상태를 확인하지 못했습니다".into(),
        };
        let toggle = Button::new("overview-tools")
            .ghost()
            .small()
            .icon(if self.tools_open { IconName::ChevronDown } else { IconName::ChevronRight })
            .label("로컬 도구")
            .toggled(self.tools_open)
            .accessibility_label(if self.tools_open { "로컬 도구 접기" } else { "로컬 도구 펼치기" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.tools_open = !this.tools_open;
                cx.notify();
            }));
        let mut card = v_flex().gap_2().border_t_1().border_color(cx.theme().border).pt_3()
            .child(ui::row().flex_wrap().child(toggle).child(note(status, cx)));
        let Some(ai) = self.ai.as_ref().filter(|_| self.tools_open) else { return card };
        let line = |what: &'static str, detail: String, cx: &App| {
            ui::row().pl_3().gap_3().child(div().w(px(120.)).flex_shrink_0().text_sm().font_semibold().child(what)).child(div().flex_1().min_w_0().text_sm().text_color(cx.theme().muted_foreground).child(detail))
        };
        let open = |id: &'static str, target: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id).small().ghost().icon(IconName::Settings).tooltip(label).accessibility_label(label).on_click(cx.listener(move |this, _, window, cx| this.open_local(target, window, cx)))
        };
        let agents = if ai.agents.is_empty() {
            "Claude Code나 Codex CLI 등을 설치한 뒤 시험 실행하세요.".into()
        } else {
            ai.agents.iter().map(|a| format!("{}{}{}", a.label, if a.version.is_empty() { String::new() } else { format!(" {}", a.version) }, if a.is_default { " (기본)" } else { "" })).collect::<Vec<_>>().join(" · ")
        };
        card = card.child(line("코드 에이전트", agents, cx).child(open("ai-open-agents", "local-agents", LOCAL_AGENTS_LABEL, cx)));
        let llm = match &ai.llm {
            None => "선택 사항 · 독립 리뷰나 다른 모델이 필요할 때 연결하세요.".into(),
            Some((label, external)) => {
                let more = if ai.llm_count > 1 { format!(" 외 {}개", ai.llm_count - 1) } else { String::new() };
                format!("{label}{more} · {}", if *external { "외부 모델로 전송" } else { "로컬·내부망" })
            }
        };
        card.child(line("LLM 연결", llm, cx).child(open("ai-open-llm", "local-llm", LOCAL_LLM_LABEL, cx)))
            .child(line("Git", ai.git.clone().unwrap_or_else(|| "터미널에서 xcode-select --install 명령으로 설치하세요.".into()), cx))
            .child(line("Chrome", ai.chrome.as_ref().map(|path| path.display().to_string()).unwrap_or_else(|| "화면 검증을 위해 Chrome을 설치하거나 CHROME_PATH에 경로를 지정하세요.".into()), cx))
    }

    /// 다음 단계만 주 동작으로 강조한다. 다른 단계는 같은 순서와 이름의 간단한 행으로 보여 준다.
    fn stage_card(&self, card: StageCard, is_next: bool, numbered: bool, cx: &mut Context<Self>) -> Div {
        let Some(project) = &self.project else { return div() };
        let Some(item) = project.menu.iter().find(|m| m.id == card.menu && m.stage == "ready") else { return div() };
        let parent = stage_parent(card.menu, design_tabs(&project.menu).is_some());
        let title = menu_entry_label(project.menu.iter().find(|m| m.id == parent).unwrap_or(item), numbered);
        let menu = card.menu;
        let open = format!("{} 열기", item.label);
        let button = Button::new(card.button_id).tooltip(open.clone()).on_click(cx.listener(move |this, _, window, cx| this.open_menu(menu, window, cx)));
        let button = if is_next {
            button.primary().icon(IconName::ArrowRight).label(card.button.unwrap_or(open))
        } else {
            button.ghost().icon(IconName::ChevronRight).accessibility_label(open)
        };
        let mut body = v_flex().gap_1().flex_1().min_w_0()
            .child(ui::row().child(div().font_semibold().child(title)).children(is_next.then(|| note("다음 할 일", cx))))
            .children((!card.summary.is_empty()).then(|| div().text_sm().child(card.summary)));
        if !card.badges.is_empty() {
            let danger = cx.theme().danger;
            let muted = cx.theme().muted_foreground;
            body = body.child(ui::row().gap_3().flex_wrap().children(card.badges.into_iter().map(|(text, alert)| {
                div().text_sm().text_color(if alert { danger } else { muted }).when(alert, |d| d.font_semibold()).child(text)
            })));
        }
        ui::row().gap_4()
            .when(is_next, |row| row.p_4().rounded(cx.theme().radius).bg(cx.theme().secondary))
            .when(!is_next, |row| row.px_3().py_3().border_b_1().border_color(cx.theme().border))
            .child(body.children(card.extra))
            .child(button)
    }

    /// 마법사로 만든 프로젝트의 첫 분석: 도는 중 · 끝남(다음: 초안 만들기) · 실패
    fn first_run_card(&self, run: &FirstAnalysis, cx: &mut Context<Self>) -> Div {
        let card = v_flex().gap_2().p_4().rounded(cx.theme().radius).bg(cx.theme().secondary);
        let close = Button::new("first-run-close").small().ghost().icon(IconName::Close).tooltip("분석 알림 닫기").accessibility_label("분석 알림 닫기").on_click(cx.listener(|this, _, _, cx| {
            this.first_run = None;
            cx.notify();
        }));
        // 설계 원본이 없는데 이 사람이 [분석 · 설계]에서 폴더를 정할 수 없으면(원격 서버에서 '폴더 없이 만들기'), 초안을 쓰기 전에 설계 원본부터 연결한다
        let source_hint = self
            .project
            .as_ref()
            .filter(|p| p.design_source == "none" && !(self.api.is_local() && self.me.user.system_admin))
            .map(|p| design_source_hint(self.api.is_local(), self.me.user.system_admin, p));
        match &run.phase {
            FirstPhase::Running => card
                .child(div().font_semibold().child(format!("기존 코드 분석 중 · {} · {}분 경과", run.what, run.started.elapsed().as_secs() / 60)))
                .child(note("다른 메뉴로 이동해도 분석은 계속됩니다.", cx)),
            FirstPhase::Done(summary) if source_hint.is_some() => {
                let (hint, menus) = source_hint.unwrap_or_default();
                let mut row = ui::row();
                for (ix, menu) in menus.into_iter().enumerate() {
                    let b = Button::new(("first-run-source", ix)).small().label(menu_label(menu)).on_click(cx.listener(move |this, _, window, cx| this.open_menu(menu, window, cx)));
                    row = row.child(if ix == 0 { b.primary() } else { b });
                }
                card.child(div().font_semibold().child(format!("분석 완료 · {}", run.what)))
                    .child(div().text_sm().child(summary.clone()))
                    .child(div().text_sm().font_semibold().child(hint))
                    .child(row.child(Button::new("first-run-preview").small().ghost().label("초안 미리보기").on_click(cx.listener(|this, _, window, cx| this.open_menu("analysis", window, cx)))).child(close))
            }
            FirstPhase::Done(summary) => card
                .child(div().font_semibold().child(format!("분석 완료 · {}", run.what)))
                .child(div().text_sm().child(summary.clone()))
                .child(ui::row().child(Button::new("first-run-draft").small().primary().icon(IconName::ArrowRight).label("초안 만들기").tooltip("분석 · 설계에서 초안 미리보기").on_click(cx.listener(|this, _, window, cx| this.open_menu("analysis", window, cx)))).child(close)),
            FirstPhase::Failed { why, go } => {
                let go = *go;
                card.child(div().font_semibold().text_color(cx.theme().danger).child("첫 분석을 마치지 못했습니다"))
                    .child(div().text_sm().child(why.clone()))
                    .child(ui::row().child(Button::new("first-run-retry").small().primary().label(menu_label(go)).on_click(cx.listener(move |this, _, window, cx| this.open_menu(go, window, cx)))).child(close))
            }
        }
    }

    fn overview_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.project else { return div().into_any_element() };
        let danger = cx.theme().danger;
        let has_menu = |id: &str| p.menu.iter().any(|m| m.id == id && m.stage == "ready");
        // 카드와 단추의 이름은 왼쪽 메뉴의 이름을 그대로 쓴다
        let label = |id: &str| p.menu.iter().find(|m| m.id == id).map(|m| m.label.clone()).unwrap_or_else(|| menu_label(id));
        let numbered = feedev_core::shows_step_numbers(&p.menu);
        let ov = (self.overview.loaded_for == p.summary.slug).then_some(&self.overview);

        let has_design_live = ov.and_then(|o| o.design.as_ref()).map(|d| d.has_design).unwrap_or(p.design_ready);
        let version_count = ov.and_then(|o| o.design.as_ref()).map(|d| d.versions.len()).unwrap_or(0);
        // 작업본이 분석 초안인지(첫 버전 전의 설계 작업 폴더에서만 안다). [설계 작업]에서 만든 예시 한 벌이면 아직 초안을 만들어야 한다
        let sample_design = p.design_source == "folder" && has_design_live && version_count == 0 && ov.and_then(|o| o.draft_origin) == Some(false);
        // 설계 원본이 없는데 이 사람이 [분석 · 설계]에서 폴더를 정할 수 없다(원격 서버 등): 할 일은 설계 원본 연결이다
        let local_admin = self.api.is_local() && self.me.user.system_admin;
        let needs_source = p.design_source == "none" && !local_admin;
        // 다음 할 일: 받아 둔 현황(설계 원본 · 버전 · 확정한 피드백 · 구현 태스크)으로 정한다. 현황을 받기 전에는 정하지 않는다
        let grouped = design_tabs(&p.menu).is_some();
        let next_menu = ov.map(|o| {
            let ds = o.design.as_ref();
            // 가장 최근 버전으로 확정해 공유했는데 아직 처리 결과가 없는 세션(설계 작업에서 반영할 것)
            let latest = o.review.as_ref().and_then(|rv| rv.versions.iter().rev().find(|v| !v.work).map(|v| v.id.clone())).or_else(|| ds.and_then(|d| d.versions.last()).map(|m| m.id.clone()));
            let feedback_waiting = o.review.as_ref().map(|rv| rv.sessions.iter().filter(|s| s.status == "shared" && !s.has_response && Some(&s.version_id) == latest.as_ref()).count()).unwrap_or(0);
            overview_next_menu(&StageFacts {
                has_analysis: o.latest_analysis.is_some(),
                has_design: has_design_live,
                folder_source: p.design_source == "folder",
                versions: version_count,
                work_changed: ds.is_some_and(work_copy_changed),
                feedback_waiting,
                tasks_total: o.tasks_total,
                tasks_done: o.tasks_done,
            })
        });

        let (source_text, source_alert) = design_source_chip(&p.design_source, p.design_ready, has_menu("repos"));
        let slug = p.summary.slug.clone();
        let refresh = Button::new("reload-overview").small().ghost().icon(IconName::RefreshCw).tooltip("현황 새로고침").accessibility_label("현황 새로고침").on_click(cx.listener(move |this, _, _, cx| {
            this.load_overview(slug.clone(), cx);
            this.load_ai(cx);
        }));
        let mut page = ui::page("overview", p.summary.name.clone(), cx)
            .child(
                ui::row()
                    .gap_3()
                    .flex_wrap()
                    .child(note(p.summary.slug.clone(), cx))
                    .child(note(source_text, cx).when(source_alert, |d| d.text_color(danger)))
                    // 이 컴퓨터에 둔 폴더 이름은 그 단계를 보는 사람에게만 보인다.
                    .children(ov.and_then(|o| o.as_is_folder.as_ref()).filter(|_| has_menu("analysis")).map(|f| note(format!("AS-IS 폴더 · {}", f.file_name().and_then(|n| n.to_str()).unwrap_or("연결됨")), cx)))
                    .children(ov.and_then(|o| o.code_folder.as_ref()).filter(|_| has_menu("develop")).map(|f| note(format!("개발 코드 · {}", f.file_name().and_then(|n| n.to_str()).unwrap_or("연결됨")), cx)))
                    .child(div().flex_1())
                    .child(refresh),
            )
            .children((!p.summary.description.is_empty()).then(|| div().text_sm().child(p.summary.description.clone())));

        // 마법사로 만든 프로젝트의 첫 분석(마친 뒤 분석 초안이 생겼으면 1단계 카드가 그다음 할 일을 보인다. 예시 한 벌은 초안이 아니다)
        let first_run = self.first_run.as_ref().filter(|r| r.slug == p.summary.slug && first_run_shown(&r.phase, has_design_live && !sample_design));
        if let Some(run) = first_run {
            page = page.child(self.first_run_card(run, cx));
        }
        // 설계 원본이 없으면 할 일과 그 메뉴를 보인다(이 컴퓨터 서버의 시스템 관리자는 화면마다 같은 처방, 원격 서버의 관리자는 [저장소] · [프로젝트 설정])
        if p.design_source == "none" && !(needs_source && first_run.is_some_and(|r| matches!(r.phase, FirstPhase::Done(_)))) {
            let (hint, menus) = design_source_hint(self.api.is_local(), self.me.user.system_admin, p);
            page = page.child(error_banner(&hint, cx));
            if !menus.is_empty() {
                let mut row = ui::row();
                for (ix, menu) in menus.into_iter().enumerate() {
                    let b = Button::new(("overview-design-go", ix)).small().label(label(menu)).on_click(cx.listener(move |this, _, window, cx| this.open_menu(menu, window, cx)));
                    row = row.child(if ix == 0 && first_run.is_none() { b.primary() } else { b });
                }
                page = page.child(row);
            }
        }

        // 1단계: 분석 · 설계
        let mut s1 = StageCard {
            menu: "analysis",
            button_id: "go-analysis",
            summary: "기존 코드와 문서를 분석해 첫 설계 초안을 만드세요.".into(),
            badges: ov.filter(|o| o.asis_repos > 0).map(|o| vec![(format!("AS-IS Git {}개", o.asis_repos), false)]).unwrap_or_default(),
            button: None,
            extra: None,
        };
        if let Some(rep) = ov.and_then(|o| o.latest_analysis.as_ref()) {
            // 부분 분석 · 읽은 양 · 위험 · 어느 코드(폴더@커밋)를 분석했는지
            s1.badges = analysis_badges(rep, ov.and_then(|o| o.latest_source.as_ref())).into_iter().map(|b| (b.clone(), badge_alert(&b))).collect();
            let partial = crate::analysis_page::partial_line(&rep.as_is);
            // 아무것도 찾지 못한 분석이 1단계를 '끝남'처럼 보이게 하지 않는다
            let found_nothing = crate::analysis_page::empty_report_reason(rep).is_some();
            s1.summary = if found_nothing {
                "API·테이블·화면을 찾지 못했습니다. 기존 코드 폴더를 확인하고 다시 분석하세요.".into()
            } else if sample_design {
                // [설계 작업]에서 만든 예시 한 벌은 리빌드 초안이 아니다: 분석 결과로 초안을 써야 첫 버전을 만든다(직접 쓴 설계면 [설계 작업]에서 버전을 만든다)
                s1.button = Some("초안 만들기".into());
                format!("분석 초안을 저장하면 기존 design/을 덮어씁니다. 직접 쓴 설계를 유지하려면 [{}]에서 버전을 만드세요.", label("work"))
            } else if has_design_live && version_count == 0 && p.design_source == "folder" {
                "설계 초안으로 첫 버전(v0.1)을 만드세요.".into()
            } else if let Some(line) = partial {
                format!("{line}. 누락된 파일을 확인하세요.")
            } else if !has_design_live && needs_source {
                // 분석은 끝났지만 초안을 쓸 설계 원본이 없다(원격 서버에서 '폴더 없이 만들기'): 먼저 설계 원본을 연결한다(위 안내의 메뉴)
                "설계 원본을 연결하기 전에도 초안을 미리 볼 수 있습니다.".into()
            } else if !has_design_live {
                // 분석은 끝났고 초안이 아직 없다: 다음은 초안 만들기
                s1.button = Some("초안 만들기".into());
                "분석 결과로 만든 초안을 확인하고 설계 작업 폴더에 저장하세요.".into()
            } else {
                rep.summary.clone()
            };
        } else if ov.is_some_and(|o| o.design.as_ref().is_some_and(|d| d.has_design || !d.versions.is_empty())) {
            s1.summary = "저장된 설계를 불러왔습니다. 기존 코드를 다시 분석하지 않고 작업을 이어갈 수 있습니다.".into();
        }
        // 마법사가 첫 분석을 돌리는 중이면 1단계 카드도 그렇다고 보인다(그동안 [분석 실행]을 또 누르지 않게)
        if first_run.is_some_and(|r| matches!(r.phase, FirstPhase::Running)) {
            s1.summary = "기존 코드 분석 중…".into();
        }

        let review = ov.and_then(|o| o.review.as_ref()).filter(|_| has_menu("review"));
        let (mut summary, mut badges) = match review {
            Some(rv) => {
                let vers = rv.versions.iter().filter(|v| !v.work).count();
                let open_s = rv.sessions.iter().filter(|s| s.status == "open").count();
                let shared_s = rv.sessions.iter().filter(|s| s.status == "shared").count();
                let latest = rv.versions.iter().rev().find(|v| !v.work).or(rv.versions.last()).map(|v| version_name(&v.id)).unwrap_or_else(|| "없음".into());
                let mut b = vec![(format!("최신 {latest}"), false), (format!("고정 버전 {vers}개"), false), (format!("진행 세션 {open_s} · 확정 {shared_s}"), false)];
                if let Some(m) = &rv.meeting_session {
                    b.push((format!("회의 세션 {m}"), false));
                }
                (String::new(), b)
            }
            None => ("화면과 설계 문서를 함께 검토하세요.".into(), Vec::new()),
        };

        let open_work = has_menu("work") && (!has_menu("review") || next_menu == Some("work"));
        if has_menu("work") {
            let (work_summary, work_badges) = match ov.and_then(|o| o.design.as_ref()) {
                Some(ds) => {
                    if review.is_none() {
                        badges.push((format!("버전 {}개", ds.versions.len()), false));
                    }
                    work_stage_text(ds, &label)
                }
                None => ("확정된 피드백을 반영해 새 버전을 만드세요.".into(), Vec::new()),
            };
            if open_work {
                summary = work_summary;
            }
            badges.extend(work_badges);
        }
        let design = StageCard {
            menu: if open_work { "work" } else { "review" },
            button_id: if open_work { "go-work" } else { "go-review" },
            summary,
            badges,
            button: None,
            extra: None,
        };

        let develop = match ov {
            Some(o) if o.tasks_total > 0 || o.tests.targets > 0 => (
                String::new(),
                vec![
                    (format!("구현 태스크 완료 {}/{}", o.tasks_done, o.tasks_total), false),
                    (format!("리뷰 대기 {}건", o.tasks_review), false),
                    (o.tests.pass_chip(), false),
                ],
            ),
            _ => ("구현 태스크를 만들고 기존 코드와 동작을 비교하세요.".into(), ov.filter(|o| o.code_repos > 0).map(|o| vec![(format!("코드 Git {}개", o.code_repos), false)]).unwrap_or_default()),
        };

        // 4단계: 인프라 · 배포 준비(받기 전에는 '확인하는 중…')
        let infra = match self.infra.as_ref().filter(|(slug, _)| *slug == p.summary.slug).map(|(_, r)| r) {
            None => StageCard { menu: "infra", button_id: "go-infra", summary: "확인하는 중…".into(), badges: Vec::new(), button: None, extra: None },
            Some(Err(err)) => StageCard {
                menu: "infra",
                button_id: "go-infra",
                summary: format!("배포 준비 상태를 불러오지 못했습니다. {err}"),
                badges: Vec::new(),
                button: None,
                extra: None,
            },
            Some(Ok(r)) => {
                let text = infra_card_text(r, &label("infra"), &label("repos"));
                let extra = text.pr.map(|(pr_label, url)| {
                    ui::row().child(Button::new("infra-pr-open").small().ghost().icon(IconName::ExternalLink).label(pr_label).tooltip(url.clone()).on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))))
                });
                StageCard { menu: "infra", button_id: "go-infra", summary: text.next, badges: text.badges, button: None, extra }
            }
        };

        // 이 사람이 열 수 있는 단계만 보인다(고객은 설계 검토만)
        // 구현 태스크를 다 끝냈으면 4단계(인프라 · 배포 준비)도 '다음 할 일'이 된다
        let cards: Vec<StageCard> = [
            s1,
            design,
            StageCard { menu: "develop", button_id: "go-develop", summary: develop.0, badges: develop.1, button: None, extra: None },
            infra,
        ]
        .into_iter()
        .filter(|c| has_menu(c.menu))
        .collect();
        // 첫 분석이나 원본 연결이 우선인 동안에는 같은 작업을 단계 카드에서 또 권하지 않는다.
        let setup = first_run.is_some() || p.design_source == "none";
        let next_shown = cards.iter().any(|c| stage_is_next(c.menu, next_menu, grouped));
        let can_fold = (setup || next_shown) && cards.len() > 1;
        let show_all = self.overview_details || !can_fold;
        let stage_visible = |menu: &str| show_all || (!setup && stage_is_next(menu, next_menu, grouped));
        let mut details = v_flex();
        for card in cards {
            if !setup && stage_is_next(card.menu, next_menu, grouped) {
                page = page.child(self.stage_card(card, true, numbered, cx));
            } else if show_all {
                details = details.child(self.stage_card(card, false, numbered, cx));
            } else if setup && card.menu == "analysis" {
                // 첫 분석 결과가 부분 분석이거나 커밋하지 않은 변경을 포함하면 접혀 있어도 경고한다.
                for (warning, _) in card.badges.into_iter().filter(|(_, alert)| *alert) {
                    page = page.child(div().text_sm().text_color(danger).child(warning));
                }
            }
        }
        // 확인 필요: 그 단계를 보는 사람에게만 보인다(고객에게 기존 코드의 위험이나 구현 기록을 보이지 않는다)
        if let Some(o) = ov {
            let mut attention: Vec<String> = Vec::new();
            if has_menu("analysis") {
                let risks = o.latest_analysis.as_ref().map_or(0, |rep| rep.as_is.rebuild_risks.iter().filter(|r| r.severity == "P0").count());
                if risks > 0 {
                    attention.push(format!("P0 위험 {risks}건"));
                }
            }
            if has_menu("develop") {
                if o.tasks_review > 0 && !stage_visible("develop") {
                    attention.push(format!("리뷰 대기 {}건", o.tasks_review));
                }
                // 지금도 실패 중인 것만 센다(3단계 카드의 '자동 시험 통과'와 같은 값)
                attention.extend(o.tests.failing_chip());
            }
            // Git 설계 저장소는 서버가 작업본과 버전을 견주지 않으므로 보지 않는다(work_copy_changed)
            if has_menu("work") && !stage_visible("work") && o.design.as_ref().is_some_and(work_copy_changed) {
                attention.push("버전으로 남기지 않은 변경 있음".into());
            }
            if !attention.is_empty() {
                page = page.child(ui::row().flex_wrap().child(Icon::new(IconName::CircleAlert).size_4()).child(div().text_sm().font_semibold().child("확인 필요")).child(note(attention.join(" · "), cx)));
            }
        }
        if can_fold {
            let toggle = Button::new("overview-details").small().ghost()
                .icon(if self.overview_details { IconName::ChevronDown } else { IconName::ChevronRight })
                .label("단계별 현황")
                .toggled(self.overview_details)
                .accessibility_label(if self.overview_details { "단계별 현황 접기" } else { "단계별 현황 보기" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.overview_details = !this.overview_details;
                    cx.notify();
                }));
            let mut row = ui::row().child(toggle);
            // 설계 검토 행이 접혀 있을 때만 바로 가기를 보인다.
            if !stage_visible("review") && has_design_live && has_menu("review") {
                row = row.child(div().flex_1()).child(Button::new("review-current").small().ghost().icon(IconName::Frame).label(label("review")).on_click(cx.listener(|this, _, window, cx| this.open_menu("review", window, cx))));
            }
            page = page.child(row);
        }
        if show_all {
            page = page.child(details);
        }
        if has_menu("work") || has_menu("develop") {
            page = page.child(self.ai_card(cx));
        }
        page.into_any_element()
    }
}

fn icon_of(menu_id: &str) -> IconName {
    match menu_id {
        "projects" => IconName::Folder,
        "users" => IconName::CircleUser,
        "git-hosts" => IconName::Globe,
        "repos" => IconName::Folder,
        "overview" => IconName::LayoutDashboard,
        "review" => IconName::Frame,
        "feedback" => IconName::Inbox,
        "files" => IconName::File,
        "members" => IconName::User,
        "settings" => IconName::Settings,
        "analysis" => IconName::Search,
        "develop" => IconName::SquareTerminal,
        "infra" => IconName::Globe,
        "devenv" => IconName::SquareTerminal,
        "work" => IconName::Bot,
        _ => IconName::Dash,
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.page {
            Page::Projects => self.projects_page(cx),
            Page::Overview => self.overview_page(cx),
            Page::Users(v) => v.clone().into_any_element(),
            Page::Account(v) => v.clone().into_any_element(),
            Page::LocalLlm(v) => v.clone().into_any_element(),
            Page::LocalAgents(v) => v.clone().into_any_element(),
            Page::GitHosts(v) => v.clone().into_any_element(),
            Page::Repos(v) => v.clone().into_any_element(),
            Page::Review(v) => v.clone().into_any_element(),
            Page::Feedback(v) => v.clone().into_any_element(),
            Page::Work { view, .. } => view.clone().into_any_element(),
            Page::Files(v) => v.clone().into_any_element(),
            Page::Analysis(v) => v.clone().into_any_element(),
            Page::Develop(v) => v.clone().into_any_element(),
            Page::Infra(v) => v.clone().into_any_element(),
            Page::DevEnv(v) => v.clone().into_any_element(),
            Page::Members(v) => v.clone().into_any_element(),
            Page::Settings(v) => v.clone().into_any_element(),
            Page::Planned(item) => ui::page("planned", item.label.clone(), cx)
                .child(note("다음 단계에서 만드는 기능입니다. 지금은 쓸 수 없습니다.", cx))

                .into_any_element(),
        };
        let tabs = self.design_tab_bar(cx);
        let band = self.work_band(cx);
        let notice = self.notice.as_ref().map(|n| div().p_3().child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).text_sm().child(n.clone())));
        h_flex().size_full().items_start().child(self.sidebar(cx)).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .children(tabs)
                .children(band)
                .children(self.error.as_ref().map(|e| div().p_3().child(error_banner(e, cx))))
                .children(notice)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .child(content)
                        .children(self.source_modal.as_ref().map(|(m, _)| m.clone())),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    // `super::*` 로 들이면 gpui 의 `test` 매크로가 기본 `#[test]` 를 가린다
    use super::{
        DesignChoice, InfraStale, LEAVE_BOTH_DETAIL, LOCAL_AGENTS_LABEL, LOCAL_LLM_LABEL, LeaveAsk, LegacyKind, StageFacts, WORK_LEAVE_ANSWERS, WizardStep, WizardValues, analysis_badges, badge_alert, cached_design_warning,
        design_check_key, design_source_chip, design_source_hint, drafted_from_analysis, first_password_redirect, infra_already_applied, infra_card_text, infra_pr_stale, keep_work_view, leave_question, menu_entry_label,
        menu_label, missing_design_hint, overview_next_menu, rebuild_reply_can_move, refresh_design_fields, repo_wait_step, same_project, setup_problem, slug_from_name, slug_problem, slug_touched, stage_is_next, widened_path,
        wizard_first_problem, wizard_problem, wizard_retry_problem, wizard_root_path, wizard_step_for_error, work_copy_changed, work_stage_text,
    };
    use feedev_core::{InfraReadiness, InfraSubmission, MenuItem, ProjectRepo};
    use std::path::PathBuf;

    pub(super) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn slug_candidates_follow_the_server_rule() {
        assert_eq!(slug_from_name("Order Admin 2"), "order-admin-2");
        assert_eq!(slug_from_name("  주문 관리(Order_Mgmt) "), "order-mgmt");
        assert_eq!(slug_from_name("2026 Booking!!"), "booking");
        // 영문이 없으면 후보를 만들지 않는다(사람이 적는다)
        assert_eq!(slug_from_name("주문 관리 시스템"), "");
        assert!(slug_from_name(&"a".repeat(80)).len() <= 40);
        for name in ["Order Admin 2", "2026 Booking!!", "x-y-z", "Legacy--ERP  v8"] {
            let slug = slug_from_name(name);
            assert_eq!(slug_problem(&slug), None, "{name} → {slug}");
        }
    }

    #[test]
    fn slug_problems_are_named_while_typing() {
        assert!(slug_problem("").is_some());
        assert_eq!(slug_problem("주문"), Some("주소에는 영문 소문자·숫자·붙임표(-)만 씁니다"));
        assert_eq!(slug_problem("Order"), Some("주소에는 영문 소문자·숫자·붙임표(-)만 씁니다"));
        assert_eq!(slug_problem("1st"), Some("주소는 영문 소문자로 시작해야 합니다"));
        assert_eq!(slug_problem(&format!("a{}", "b".repeat(40))), Some("주소는 40자까지입니다"));
        assert_eq!(slug_problem("order-admin"), None);
    }

    /// 마법사의 주소 자동 제안: 이름에서 만든 후보를 채우고, 사람이 다른 값으로 고치면 그 뒤로는 이름을 따라가지 않는다(비우면 다시 따라간다)
    #[test]
    fn the_wizard_suggests_the_address_until_someone_edits_it() {
        let name = "주문 관리 리빌드(Order Admin)";
        assert_eq!(slug_from_name(name), "order-admin");
        assert!(!slug_touched("order-admin", name), "앱이 채운 후보는 고친 것이 아니다");
        assert!(!slug_touched("  ", name), "비우면 다시 이름을 따라간다");
        assert!(slug_touched("orders-v2", name));
        // 이름이 바뀌면 앞서 채운 후보도 새 후보와 견준다
        assert!(slug_touched("order-admin", "Billing"));
    }

    #[test]
    fn setup_is_checked_before_sending() {
        assert_eq!(setup_problem("", "a@b.co", "0123456789", "0123456789"), Some("이름을 적으십시오"));
        assert!(setup_problem("관리자", "no-at-sign", "0123456789", "0123456789").unwrap().contains("이메일 형식"));
        assert!(setup_problem("관리자", "a@localhost", "0123456789", "0123456789").unwrap().contains("이메일 형식"));
        assert_eq!(setup_problem("관리자", "a@b.co", "short", "short"), Some("비밀번호는 10자 이상이어야 합니다"));
        assert_eq!(setup_problem("관리자", "a@b.co", "0123456789", "0123456780"), Some("두 번 적은 비밀번호가 서로 다릅니다"));
        assert_eq!(setup_problem("관리자", " a@b.co ", "가나다라마바사아자차", "가나다라마바사아자차"), None);
    }

    #[test]
    fn guidance_uses_the_real_menu_names() {
        assert_eq!(menu_label("analysis"), "분석 · 설계");
        assert_eq!(menu_label("repos"), "저장소");
        assert_eq!(menu_label("infra"), "인프라 · 배포 준비");
        assert!(missing_design_hint(true).contains("[분석 · 설계]"));
        assert!(missing_design_hint(false).contains("관리자에게"));
        // 왼쪽 '이 컴퓨터' 묶음의 이름
        assert_eq!(LOCAL_AGENTS_LABEL, "코드 에이전트 연결");
        assert_eq!(LOCAL_LLM_LABEL, "LLM 연결");
    }

    /// 왼쪽 메뉴는 리빌드 단계 차례다: 개요 → 1~4단계 → 보조 → 관리. 메뉴 번호(id)는 그대로다
    #[test]
    fn the_menu_follows_the_rebuild_steps() {
        let all: Vec<String> = feedev_core::perm::ALL.iter().map(|p| p.to_string()).collect();
        let menu = feedev_core::project_menu(&all);
        let ids: Vec<&str> = menu.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["overview", "analysis", "review", "work", "develop", "infra", "feedback", "files", "repos", "devenv", "members", "settings"]);
        let sections: Vec<&str> = menu.iter().map(|m| m.section.as_str()).collect();
        assert_eq!(sections[..6], ["리빌드 단계"; 6]);
        assert_eq!(sections[6..10], ["보조"; 4]);
        assert_eq!(sections[10..], ["관리"; 2]);
        assert!(feedev_core::shows_step_numbers(&menu));
        let tabs = super::design_tabs(&menu).unwrap();
        assert_eq!(tabs.map(|m| m.label.as_str()), ["설계 검토", "설계 작업"]);
        let labels: Vec<String> = menu.iter().filter(|m| super::stage_parent(&m.id, true) == m.id).map(|m| menu_entry_label(m, true)).collect();
        assert_eq!(labels[..5], ["개요", "1 분석 · 설계", "2 설계 검토", "3 구현 · 추적", "4 인프라 · 배포 준비"]);
        assert_eq!(labels[5..], ["확정된 피드백", "자료실", "저장소", "개발환경", "구성원", "프로젝트 설정"]);
        // 단계 번호는 코어 한 곳에서 정한다(개요 카드도 같은 번호)
        assert_eq!(feedev_core::REBUILD_STEPS.map(|id| feedev_core::rebuild_step(id).unwrap()), [1, 2, 3, 4]);
        assert_eq!((feedev_core::rebuild_step("overview"), feedev_core::rebuild_step("repos")), (None, None));
        // 준비 중인 메뉴는 그렇다고 적는다
        let planned = MenuItem { id: "work".into(), label: "설계 작업".into(), section: "리빌드 단계".into(), stage: "planned".into() };
        assert_eq!(menu_entry_label(&planned, true), "2 설계 작업 · 준비 중");
    }

    /// 고객(내부용 보기 없음)은 개요와 설계 검토만 본다. '리빌드 단계' 묶음과 '2' 같은 번호 없이 보인다
    #[test]
    fn customers_see_a_plain_menu_without_step_numbers() {
        let customer = feedev_core::builtin_roles().into_iter().find(|r| r.id == "customer").unwrap();
        let menu = feedev_core::project_menu(&customer.permissions);
        assert_eq!(menu.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["overview", "review"]);
        assert!(menu.iter().all(|m| m.section == "프로젝트"), "{menu:?}");
        assert!(!feedev_core::shows_step_numbers(&menu));
        assert_eq!(menu.iter().map(|m| menu_entry_label(m, false)).collect::<Vec<_>>(), ["개요", "설계 검토"]);
        assert!(super::design_tabs(&menu).is_none());
        // 개발자는 네 단계와 설계 작업 탭을 모두 본다
        let developer = feedev_core::builtin_roles().into_iter().find(|r| r.id == "developer").unwrap();
        let menu = feedev_core::project_menu(&developer.permissions);
        assert!(super::design_tabs(&menu).is_some());
        assert!(feedev_core::REBUILD_STEPS.iter().all(|id| menu.iter().any(|m| m.id == *id)) && feedev_core::shows_step_numbers(&menu));
    }

    #[test]
    fn collapsed_tools_show_missing_tools_and_external_connections_without_paths() {
        use crate::settings_pages::{AiReadiness, ReadyAgent};
        let mut ai = AiReadiness::default();
        let missing = super::tool_summary(&ai);
        assert!(missing.contains("코드 에이전트, Git, Chrome") && missing.contains("확인 필요") && missing.contains("LLM 미연결 (선택)"));
        ai.agents.push(ReadyAgent { label: "Codex", version: "1.2.3".into(), is_default: true });
        ai.git = Some("git version 2.0".into());
        ai.chrome = Some("/Applications/Google Chrome.app".into());
        ai.llm = Some(("test".into(), true));
        let ready = super::tool_summary(&ai);
        assert!(ready.contains("준비됨") && ready.contains("외부 LLM") && !ready.contains("Applications") && !ready.contains("1.2.3"));
        ai.llm = Some(("test".into(), false));
        assert!(super::tool_summary(&ai).contains("로컬·내부망 LLM"));
    }

    #[test]
    fn design_source_chip_says_what_to_do_when_git_is_not_ready() {
        assert_eq!(design_source_chip("git", false, true), ("설계 원본 준비 안 됨 — [저장소]에서 확인".to_string(), true));
        // [저장소] 메뉴가 없는 사람에게는 열 수 없는 메뉴를 가리키지 않는다
        let (text, alert) = design_source_chip("git", false, false);
        assert!(alert && !text.contains("[저장소]") && text.contains("담당자"), "{text}");
        assert_eq!(design_source_chip("git", true, true), ("설계 원본: Git 저장소".to_string(), false));
        assert_eq!(design_source_chip("folder", false, true).0, "설계 원본: 설계 작업 폴더");
        assert_eq!(design_source_chip("none", false, false).0, "설계 원본: 없음");
    }

    #[test]
    fn overview_marks_only_results_to_double_check_in_red() {
        use feedev_core::{
            AnalysisReportRecord, AnalysisSource,
            design::analyze::{AsIsReport, DocExtractResult, SkippedGroup},
        };
        let rep = AnalysisReportRecord {
            id: "rep-1".into(),
            summary: "요약".into(),
            as_is: AsIsReport {
                files_scanned: 40,
                partial: true,
                skipped: vec![SkippedGroup { reason: "크기 상한을 넘은 파일".into(), count: 3, examples: vec![], affects_result: true }, SkippedGroup { reason: "빌드 산출물".into(), count: 9, examples: vec![], affects_result: false }],
                ..Default::default()
            },
            extracted: DocExtractResult::default(),
            user_name: String::new(),
            created_at: "2026-11-29T10:34:00+00:00".into(),
            source: None,
        };
        let src = AnalysisSource { folder: "legacy-order".into(), commit: Some("a5ac5b2".into()), branch: Some("main".into()), dirty: true };
        let badges = analysis_badges(&rep, Some(&src));
        assert_eq!(badges.first().map(String::as_str), Some("부분 분석 · 3개 못 읽음"), "{badges:?}");
        assert_eq!(badges.last().map(String::as_str), Some("기준: legacy-order@a5ac5b2 (main) · 커밋하지 않은 변경 있음"));
        assert!(badges.contains(&"파일 40개".to_string()));
        assert!(badge_alert(&badges[0]) && badge_alert(badges.last().unwrap()));
        // 다 읽었고 깨끗한 원천이면 빨간 칩이 없다. 2단계의 평소 상태 칩도 빨갛게 하지 않는다
        let clean = AnalysisReportRecord { as_is: AsIsReport { files_scanned: 40, ..Default::default() }, ..rep };
        let badges = analysis_badges(&clean, Some(&AnalysisSource { dirty: false, ..src }));
        assert!(!badges.iter().any(|b| badge_alert(b)), "{badges:?}");
        assert!(!badge_alert("버전으로 남기지 않은 변경 있음") && !badge_alert("위험 P0 1 · P1 0"));
        assert!(analysis_badges(&clean, None).iter().all(|b| !b.starts_with("기준")));
    }

    /// 처음 비밀번호로 들어오면 [내 계정]만 열린다. 바꾸면(이번 실행에서) 다른 메뉴로 간다
    #[test]
    fn a_first_password_keeps_people_on_their_account_until_changed() {
        for target in ["overview", "projects", "project", "local-llm", "users", "work"] {
            assert!(first_password_redirect(true, false, target), "{target}");
            assert!(!first_password_redirect(true, true, target), "바꾼 뒤에는 연다: {target}");
            assert!(!first_password_redirect(false, false, target), "처음 비밀번호가 아니면 연다: {target}");
        }
        assert!(!first_password_redirect(true, false, "account"), "내 계정은 연다");
        assert_eq!(crate::pages::FIRST_PASSWORD_NOTICE, "처음 비밀번호입니다. 새 비밀번호로 바꾸십시오");
        // 서버가 보내는 내 정보에 그 표시가 있다(없는 예전 서버는 거짓으로 읽는다)
        let me: feedev_core::Me = serde_json::from_value(serde_json::json!({ "user": { "id": "u1", "email": "a@b.co", "name": "새 개발자", "systemAdmin": false, "active": true }, "systemPermissions": [], "menu": [], "projects": [], "mustChangePassword": true })).unwrap();
        assert!(me.must_change_password);
        let old: feedev_core::Me = serde_json::from_value(serde_json::json!({ "user": { "id": "u1", "email": "a@b.co", "name": "새 개발자", "systemAdmin": false, "active": true }, "systemPermissions": [], "menu": [], "projects": [] })).unwrap();
        assert!(!old.must_change_password);
    }

    /// 설계 작업 화면은 에이전트가 일하는 동안 다른 메뉴로 옮겨도 붙들어 둔다. 일이 없으면 버린다(다음에 새로 받는다)
    #[test]
    fn the_work_view_is_held_while_it_runs() {
        assert!(keep_work_view("review", true, false), "실행 중이면 다른 메뉴로 가도 붙들어 둔다");
        assert!(keep_work_view("local-agents", true, false) && keep_work_view("account", true, false));
        assert!(keep_work_view("review", false, false), "검토 탭에서 작업 입력을 유지한다");
        assert!(!keep_work_view("overview", false, false), "단계를 벗어나고 일이 없으면 버린다");
        assert!(keep_work_view("work", false, false), "설계 작업으로 돌아오면 그것을 다시 쓴다");
        assert!(keep_work_view("files", false, true), "가 있는 동안 끝난 결과는 볼 때까지 둔다");
    }

    fn values(step_ok: &str) -> WizardValues {
        WizardValues { name: "주문 관리 리빌드".into(), slug: "order-admin".into(), folder: step_ok.into(), ..Default::default() }
    }

    /// 마법사: 이름 → 기존 코드 → 설계 작업 폴더 → 만들고 분석 시작. 단계마다 막는 까닭을 보이고 그 단계에 머문다
    #[test]
    fn the_rebuild_wizard_moves_step_by_step() {
        assert_eq!(WizardStep::Name.next(), Some(WizardStep::Legacy));
        assert_eq!(WizardStep::Design.next(), Some(WizardStep::Start));
        assert_eq!(WizardStep::Start.next(), None);
        assert_eq!(WizardStep::Name.prev(), None);
        assert_eq!(WizardStep::Start.prev(), Some(WizardStep::Design));
        assert_eq!(WizardStep::ALL.map(|s| (s.number(), s.title())), [(1, "이름"), (2, "기존 코드"), (3, "설계 작업 폴더"), (4, "만들고 분석 시작")]);

        let legacy = temp_dir("wizard-legacy");
        std::fs::write(legacy.join("pom.xml"), "<project/>").unwrap();
        let mut v = values(&legacy.to_string_lossy());
        // 1. 이름: 비었거나 내부 표기가 있거나 주소가 규칙에 맞지 않으면 막는다
        assert_eq!(wizard_problem(WizardStep::Name, &WizardValues { name: " ".into(), ..v.clone() }, true).as_deref(), Some("이름을 적으십시오"));
        assert!(wizard_problem(WizardStep::Name, &WizardValues { slug: "Order".into(), ..v.clone() }, true).unwrap().contains("영문 소문자"));
        assert!(wizard_problem(WizardStep::Name, &WizardValues { name: "AI 상담 리빌드".into(), ..v.clone() }, true).unwrap().contains("내부 표기"));
        assert_eq!(wizard_problem(WizardStep::Name, &v, true), None);
        // 2. 기존 코드(이 컴퓨터 폴더): 전체 경로이고 있는 폴더여야 한다. FEEDEV 설계 폴더는 기존 코드가 아니다
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { folder: String::new(), ..v.clone() }, true).unwrap().contains("[폴더 고르기]"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { folder: "legacy/order".into(), ..v.clone() }, true).unwrap().contains("전체 경로"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { folder: legacy.join("없는 폴더").to_string_lossy().into(), ..v.clone() }, true).unwrap().contains("그 폴더가 없습니다"));
        let design_dir = temp_dir("wizard-feedev");
        std::fs::create_dir_all(design_dir.join("design")).unwrap();
        std::fs::create_dir_all(design_dir.join("versions")).unwrap();
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { folder: design_dir.to_string_lossy().into(), ..v.clone() }, true).unwrap().contains("FEEDEV 설계 작업 폴더"));
        assert_eq!(wizard_problem(WizardStep::Legacy, &v, true), None);
        // 2. 기존 코드(Git 저장소): 호스트 · 토큰 · 소유자/이름(Bitbucket은 이메일도)
        let git = WizardValues { legacy: LegacyKind::Git, git_host: Some(("h1".into(), "github".into())), git_token: "tok".into(), git_path: "acme/order-admin".into(), ..v.clone() };
        assert_eq!(wizard_problem(WizardStep::Legacy, &git, false), None);
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_host: None, ..git.clone() }, false).unwrap().contains("Git 호스트"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_token: " ".into(), ..git.clone() }, false).unwrap().contains("토큰"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_path: "order-admin".into(), ..git.clone() }, false).unwrap().contains("소유자/이름"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_host: Some(("h2".into(), "bitbucket".into())), ..git.clone() }, false).unwrap().contains("이메일"));
        // 저장소 경로는 서버와 같은 규칙으로 미리 본다(프로젝트를 만든 뒤 저장소 넣기에서 막히지 않게): GitLab만 하위 묶음을 받는다
        let gitlab = WizardValues { git_host: Some(("h3".into(), "gitlab".into())), git_path: "group/sub/order-admin".into(), ..git.clone() };
        assert_eq!(wizard_problem(WizardStep::Legacy, &gitlab, false), None, "GitLab 하위 묶음");
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_path: "group/sub/order-admin".into(), ..git.clone() }, false).unwrap().contains("소유자/이름"), "GitHub는 소유자/이름만");
        for bad in ["acme/..", "acme/-x", "acme/order admin", "acme/order.", ".hidden/x"] {
            assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_path: bad.into(), ..git.clone() }, false).is_some(), "{bad}");
        }
        // 고른 호스트의 전체 주소를 붙여 넣어도 받고, 서버에는 소유자/이름으로 보낸다. 다른 호스트의 주소는 막는다
        let pasted = WizardValues { git_base_url: "https://github.com".into(), git_path: "https://github.com/acme/order-admin.git".into(), ..git.clone() };
        assert_eq!(wizard_problem(WizardStep::Legacy, &pasted, false), None);
        assert_eq!(super::repo_path_normalized(&pasted.git_path, &pasted.git_base_url), "acme/order-admin");
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_path: "https://gitlab.example.com/acme/order-admin".into(), ..pasted.clone() }, false).unwrap().contains("고른 Git 호스트"));
        assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_path: "git@github.com:acme/order-admin.git".into(), ..pasted.clone() }, false).unwrap().contains("고른 Git 호스트"));
        // 가지 이름도 서버 규칙으로 본다(비우면 기본 가지)
        for ok in ["", "main", "release/2.x", "feature/order_v2"] {
            assert_eq!(wizard_problem(WizardStep::Legacy, &WizardValues { git_branch: ok.into(), ..git.clone() }, false), None, "{ok}");
        }
        for bad in ["-x", "a..b", "a b", "x.lock", "a//b", "a/.b", "x/"] {
            assert!(wizard_problem(WizardStep::Legacy, &WizardValues { git_branch: bad.into(), ..git.clone() }, false).unwrap().contains("가지 이름"), "{bad}");
        }
        // 3. 설계 작업 폴더: 기본은 앱이 새 빈 폴더를 만든다(서버에는 빈 경로를 보낸다)
        assert_eq!(v.design, DesignChoice::Auto);
        assert_eq!((wizard_problem(WizardStep::Design, &v, true), wizard_root_path(&v)), (None, String::new()));
        // 직접 고르면 기존 코드 폴더(C-D)와 기존 코드 폴더 안쪽은 막는다
        v.design = DesignChoice::Folder;
        assert!(wizard_problem(WizardStep::Design, &v, true).unwrap().contains("'앱이 새 빈 폴더를 만듦'"));
        v.design_folder = legacy.to_string_lossy().into();
        assert!(wizard_problem(WizardStep::Design, &v, true).unwrap().contains("기존 코드 저장소로 보입니다(pom.xml)"));
        let inside = legacy.join("feedev-design");
        std::fs::create_dir_all(&inside).unwrap();
        v.design_folder = inside.to_string_lossy().into();
        assert!(wizard_problem(WizardStep::Design, &v, true).unwrap().contains("기존 코드 폴더와 같거나"));
        let empty = temp_dir("wizard-design");
        v.design_folder = empty.to_string_lossy().into();
        assert_eq!(wizard_problem(WizardStep::Design, &v, true), None);
        assert_eq!(wizard_root_path(&v), empty.to_string_lossy());
        // 원격 서버: 서버 컴퓨터의 폴더라 미리 보지 못한다(전체 경로만 본다). 기본은 폴더 없이 만들기
        assert!(wizard_problem(WizardStep::Design, &WizardValues { design_folder: "srv/design".into(), ..v.clone() }, false).unwrap().contains("전체 경로"));
        assert_eq!(wizard_problem(WizardStep::Design, &WizardValues { design_folder: "/srv/feedev/order".into(), ..v.clone() }, false), None);
        // 4. 만들고 분석 시작: 앞 단계를 모두 다시 본다
        assert_eq!(wizard_problem(WizardStep::Start, &v, true), None);
        assert_eq!(wizard_problem(WizardStep::Start, &WizardValues { name: String::new(), ..v.clone() }, true).as_deref(), Some("이름을 적으십시오"));
        // 서버가 막으면 그 값의 단계로 돌아간다(서버 문구 그대로)
        assert_eq!(wizard_step_for_error("이미 쓰는 프로젝트 주소입니다"), WizardStep::Name);
        assert_eq!(wizard_step_for_error("프로젝트 이름에 내부 표기 'AI' 가 있습니다. 이 글은 고객 화면과 설계 문서에 보이므로 다른 말로 쓰십시오"), WizardStep::Name);
        assert_eq!(wizard_step_for_error("이 폴더는 기존 코드 저장소로 보입니다(예: pom.xml). 설계 작업 폴더는 기존 코드와 다른 빈 폴더로 정하십시오."), WizardStep::Design);
        assert_eq!(wizard_step_for_error("서버에 붙지 못했습니다. 서버 주소와 연결을 확인하십시오"), WizardStep::Start);
        for dir in [legacy, design_dir, empty] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// 마법사가 넣은 AS-IS 저장소를 받아 올 때까지 기다린 뒤 분석한다
    #[test]
    fn the_first_analysis_waits_for_the_legacy_repository() {
        let repo = |state: &str, error: &str| -> ProjectRepo {
            serde_json::from_value(serde_json::json!({ "id": "r1", "connectionId": "c1", "connectionLabel": "", "hostName": "", "role": "as-is", "path": "acme/legacy", "branch": "main", "subdir": "", "webUrl": "", "state": state, "error": error, "headCommit": "", "headSubject": "", "headAt": null, "syncedAt": null })).unwrap()
        };
        assert_eq!(repo_wait_step(Some(&repo("syncing", ""))), None);
        assert_eq!(repo_wait_step(Some(&repo("ready", ""))), Some(Ok(())));
        let err = repo_wait_step(Some(&repo("error", "인증 실패"))).unwrap().unwrap_err();
        assert!(err.contains("acme/legacy") && err.contains("인증 실패") && err.contains("[저장소]") && err.contains("[분석 · 설계]"), "{err}");
        assert!(repo_wait_step(None).unwrap().is_err());
    }

    fn readiness() -> InfraReadiness {
        InfraReadiness { version: "v0.2".into(), tree_hash: "1d3284f8".into(), audit_counts: [0, 2, 1], missing_ops: vec![], local_smoke: "passed".into(), code_repo_ready: true, last_pr: None, ..Default::default() }
    }

    /// 개요 4단계 '인프라 · 배포 준비': 감사 · 빠진 운영 의존성 · 로컬 AWS · 개발 코드 저장소 · 마지막 PR과 다음 할 일
    #[test]
    fn the_infra_stage_card_says_what_to_do_next() {
        let (infra, repos) = ("인프라 · 배포 준비", "저장소");
        // 설계 원본이 없으면 먼저 설계를 만든다
        let none = infra_card_text(&InfraReadiness::default(), infra, repos);
        assert!(none.badges.is_empty() && none.next.contains("1~2단계"), "{none:?}");
        // 모두 갖췄고 PR이 없으면 PR로 올린다
        let ready = infra_card_text(&readiness(), infra, repos);
        let badges: Vec<&str> = ready.badges.iter().map(|(b, _)| b.as_str()).collect();
        assert_eq!(badges, ["기준 v0.2", "감사 P0 0 · P1 2 · P2 1", "빠진 운영 의존성 없음", "로컬 AWS 확인: 통과", "개발 코드 저장소: 연결됨", "인프라 PR: 아직 없음"]);
        assert!(ready.badges.iter().all(|(_, alert)| !alert));
        assert_eq!(ready.next, "[인프라 · 배포 준비]에서 인프라 파일을 개발 코드 저장소에 PR로 올리십시오");
        // 막는 것이 먼저다: P0 → 빠진 운영 의존성 → 로컬 AWS → 저장소
        let p0 = infra_card_text(&InfraReadiness { audit_counts: [2, 0, 0], ..readiness() }, infra, repos);
        assert!(p0.next.contains("P0 감사 결과 2건") && p0.badges[1].1);
        let ops = infra_card_text(&InfraReadiness { missing_ops: vec!["메일(SMTP_HOST)".into(), "예약 작업 0 0 2 * * *".into(), "내보내기 폴더".into(), "환경 변수 DB_URL".into()], ..readiness() }, infra, repos);
        assert!(ops.next.contains("메일(SMTP_HOST), 예약 작업 0 0 2 * * *, 내보내기 폴더 외 1건") && ops.badges[2] == ("빠진 운영 의존성 4건".to_string(), true), "{ops:?}");
        assert!(infra_card_text(&InfraReadiness { local_smoke: "not_run".into(), ..readiness() }, infra, repos).next.contains("로컬 AWS로 새 리소스를 확인"));
        let failed = infra_card_text(&InfraReadiness { local_smoke: "failed".into(), ..readiness() }, infra, repos);
        assert!(failed.next.contains("실패한 까닭") && failed.badges[3] == ("로컬 AWS 확인: 실패".to_string(), true));
        let no_repo = infra_card_text(&InfraReadiness { code_repo_ready: false, ..readiness() }, infra, repos);
        assert!(no_repo.next.starts_with("[저장소]에서 개발 코드 저장소를 연결") && no_repo.badges[4].1);
        // 마지막 PR: 올림(주소 단추) · 가지만 올라감 · 그 뒤 인프라 파일이 바뀜
        let pr = InfraSubmission { version: "v0.2".into(), tree_hash: "1d3284f8".into(), repo_name: "acme/order-api".into(), branch: "feedev/infra-v0.2".into(), change_url: "https://git.example.com/acme/order-api/pull/7".into(), change_number: "7".into(), ..Default::default() };
        let sent = infra_card_text(&InfraReadiness { last_pr: Some(pr.clone()), ..readiness() }, infra, repos);
        assert_eq!(sent.badges.last().unwrap(), &("인프라 PR #7 · v0.2 · 올림".to_string(), false));
        assert!(sent.next.contains("리뷰하고 병합"));
        assert_eq!(sent.pr, Some(("PR #7 열기".to_string(), "https://git.example.com/acme/order-api/pull/7".to_string())));
        let partial = infra_card_text(&InfraReadiness { last_pr: Some(InfraSubmission { change_url: String::new(), change_number: String::new(), error: "호스트 응답 502".into(), ..pr.clone() }), ..readiness() }, infra, repos);
        assert!(partial.next.contains("호스트 응답 502") && partial.badges.last().unwrap().1 && partial.pr.is_none(), "{partial:?}");
        // 가지도 올리지 못했으면 '가지만 올라감'이라고 하지 않는다
        let failed_push = infra_card_text(&InfraReadiness { last_pr: Some(InfraSubmission { branch: String::new(), commit: String::new(), change_url: String::new(), change_number: String::new(), error: "인증 실패".into(), ..pr.clone() }), ..readiness() }, infra, repos);
        assert_eq!(failed_push.badges.last().unwrap(), &("인프라 PR 못 올림".to_string(), true));
        assert!(failed_push.next.contains("올리지 못했습니다(인증 실패)") && !failed_push.next.contains("가지는 올렸지만"), "{failed_push:?}");
        // 예전 서버(인프라 파일 내용 해시 없음): 버전 이름으로 본다. 같은 버전이면 설계 해시가 달라 보여도 다시 올리라고 하지 않는다
        let same_version = infra_card_text(&InfraReadiness { tree_hash: "99aa00bb".into(), last_pr: Some(pr.clone()), ..readiness() }, infra, repos);
        assert!(!same_version.badges.last().unwrap().1 && same_version.next.contains("리뷰하고 병합"), "{same_version:?}");
        let stale = infra_card_text(&InfraReadiness { version: "v0.3".into(), tree_hash: "99aa00bb".into(), last_pr: Some(pr), ..readiness() }, infra, repos);
        assert!(stale.next.contains("다시 만들어 올리십시오") && stale.next.contains("올린 기준 v0.2 · 지금 v0.3") && stale.badges.last().unwrap().0.contains("그 뒤 설계가 바뀜"), "{stale:?}");
        // 작업본 기준이면 '작업본'으로 적는다
        assert_eq!(infra_card_text(&InfraReadiness { version: "work".into(), ..readiness() }, infra, repos).badges[0].0, "기준 작업본");
    }

    /// journey-1: 인프라가 그대로인 새 버전(화면 문구만 고친 v0.2)은 앞서 올린 PR을 무효로 보지 않는다. 다시 올려야 하는 것은 인프라 파일의 내용이 바뀌었을 때뿐이다(F-1)
    #[test]
    fn the_infra_card_compares_the_uploaded_files_not_the_design_version() {
        let (infra, repos) = ("인프라 · 배포 준비", "저장소");
        // v0.1로 올린 PR #7(인프라 파일 내용 해시 c0ffee), 지금 요약은 v0.2(설계 해시는 다르고 인프라 파일 내용은 같다)
        let pr7 = InfraSubmission { version: "v0.1".into(), tree_hash: "aaaa1111".into(), content_hash: "c0ffee".into(), branch: "feedev/infra-v0.1".into(), change_url: "https://git.example.com/acme/order-api/pull/7".into(), change_number: "7".into(), ..Default::default() };
        let now = InfraReadiness { version: "v0.2".into(), tree_hash: "bbbb2222".into(), content_hash: "c0ffee".into(), last_pr: Some(pr7.clone()), ..readiness() };
        assert_eq!(infra_pr_stale(&now, &pr7), None);
        let card = infra_card_text(&now, infra, repos);
        assert_eq!(card.badges.last().unwrap(), &("인프라 PR #7 · v0.1 · 올림(v0.2 인프라 파일과 같음)".to_string(), false));
        assert!(card.next.contains("리뷰하고 병합") && !card.next.contains("다시 올리"), "{card:?}");
        // 인프라 파일 내용이 바뀌었으면 그때만 다시 올리라고 한다(버전 이름은 같아도)
        let changed = InfraReadiness { version: "v0.1".into(), content_hash: "d00d".into(), ..now.clone() };
        assert_eq!(infra_pr_stale(&changed, &pr7), Some(InfraStale::Files));
        let card = infra_card_text(&changed, infra, repos);
        assert!(card.badges.last().unwrap().1 && card.badges.last().unwrap().0.ends_with("그 뒤 인프라 파일이 바뀜") && card.next.contains("인프라 파일이 바뀌었습니다") && card.next.contains("다시 올리십시오"), "{card:?}");
        // 같은 내용을 다시 올렸더니 기준 가지에 이미 있었다('이미 반영됨'): 실패가 아니다. 다시 보내라거나 토큰을 확인하라고 하지 않는다
        for note in ["이미 반영됨: 개발 코드 저장소의 기준 가지(main)에 같은 인프라 파일이 있습니다", "개발 코드 저장소의 기준 가지(main)에 이미 같은 인프라 파일이 있습니다. 올릴 변경이 없습니다"] {
            let applied = InfraSubmission { version: "v0.2".into(), content_hash: "c0ffee".into(), branch: String::new(), change_url: String::new(), change_number: String::new(), error: note.into(), ..Default::default() };
            assert!(infra_already_applied(&applied), "{note}");
            let card = infra_card_text(&InfraReadiness { last_pr: Some(applied), ..now.clone() }, infra, repos);
            let chip = card.badges.last().unwrap();
            assert!(!chip.1 && chip.0.contains("이미 반영됨"), "{chip:?}");
            assert!(card.next.contains("배포 준비를 마쳤습니다") && !card.next.contains("다시 올리") && !card.next.contains("토큰") && !card.next.contains("못했습니다"), "{card:?}");
        }
        // 진짜 실패(가지도 못 올림)는 그대로 다시 올리라고 한다
        let failed = InfraSubmission { branch: String::new(), change_url: String::new(), change_number: String::new(), error: "인증 실패".into(), ..pr7.clone() };
        assert!(!infra_already_applied(&failed));
        assert!(infra_card_text(&InfraReadiness { last_pr: Some(failed), ..now.clone() }, infra, repos).next.contains("올리지 못했습니다(인증 실패)"));
        // 둘 중 하나라도 내용 해시를 모르면(예전 서버) 버전 이름으로 본다. 작업본끼리는 설계 해시로 본다
        let old_pr = InfraSubmission { content_hash: String::new(), ..pr7.clone() };
        assert_eq!(infra_pr_stale(&now, &old_pr), Some(InfraStale::Design));
        assert_eq!(infra_pr_stale(&InfraReadiness { version: "v0.1".into(), ..now.clone() }, &old_pr), None);
        let work_pr = InfraSubmission { version: "work".into(), tree_hash: "1111".into(), content_hash: String::new(), ..pr7.clone() };
        let work_now = InfraReadiness { version: "work".into(), tree_hash: "2222".into(), content_hash: String::new(), ..now.clone() };
        assert_eq!(infra_pr_stale(&work_now, &work_pr), Some(InfraStale::Design));
        assert_eq!(infra_pr_stale(&InfraReadiness { tree_hash: "1111".into(), ..work_now.clone() }, &work_pr), None);
        // 서버가 보내는 칸 이름(contentHash)을 읽고, 없는 예전 서버는 빈 글로 읽는다
        let parsed: InfraReadiness = serde_json::from_value(serde_json::json!({ "version": "v0.2", "treeHash": "bbbb", "contentHash": "c0ffee", "lastPr": { "version": "v0.1", "contentHash": "c0ffee" } })).unwrap();
        assert_eq!((parsed.content_hash.as_str(), parsed.last_pr.as_ref().map(|p| p.content_hash.as_str())), ("c0ffee", Some("c0ffee")));
        let old: InfraReadiness = serde_json::from_value(serde_json::json!({ "version": "v0.2", "lastPr": { "version": "v0.1" } })).unwrap();
        assert!(old.content_hash.is_empty() && old.last_pr.unwrap().content_hash.is_empty());
    }

    /// desktop-shell-1 · desktop-ai-7: [구현 · 추적]에서 프로젝트를 나가거나 로그아웃할 때도 붙들어 둔 설계 작업을 묻는다. 둘 다 돌면 한 번에 묻는다
    #[test]
    fn leaving_the_develop_page_still_asks_about_the_held_design_work() {
        let work = "Claude Code 이(가) 설계 작업 폴더에서 일하는 중입니다(25분째). 프로젝트를 나가거나 로그아웃하면 이 작업이 멈춥니다.";
        let develop = "T-BE-01 구현·검증이 돌고 있습니다(3분째). 다른 화면으로 가려면 먼저 멈춰야 합니다.";
        // 구현이 돌지 않아도 설계 작업은 묻는다(전에는 구현 쪽이 묻지 않으면 그대로 나가 에이전트가 말없이 멈췄다)
        assert_eq!(leave_question(None, false, Some(work)), LeaveAsk::Work(work.to_string()));
        // 둘 다 돌면 두 작업을 함께 적은 확인 한 번
        let LeaveAsk::Both(both) = leave_question(Some(develop), false, Some(work)) else { panic!("둘 다 물어야 한다") };
        assert!(both.contains(develop) && both.contains(work) && both.contains("둘 다 멈춥니다"), "{both}");
        // 구현만 돌면 구현 화면의 물음으로 묻는다(멈춘 뒤 설계 작업을 한 번 더 본다). [멈추기]를 눌러 멈추는 중이면 기다린다
        assert_eq!(leave_question(Some(develop), false, None), LeaveAsk::Develop);
        assert_eq!(leave_question(None, true, None), LeaveAsk::Develop);
        // 구현은 멈추는 중이고 설계 작업이 돌면 설계 작업을 묻는다(멈춘 구현의 결과는 그 뒤 기다린다)
        assert_eq!(leave_question(None, true, Some(work)), LeaveAsk::Work(work.to_string()));
        assert_eq!(leave_question(None, false, None), LeaveAsk::Nothing);
        assert_eq!(WORK_LEAVE_ANSWERS, ["멈추고 나가기", "계속 작업"]);
        assert!(LEAVE_BOTH_DETAIL.contains("[멈추고 나가기]") && LEAVE_BOTH_DETAIL.contains("[계속 작업]") && LEAVE_BOTH_DETAIL.contains("'막힘'") && LEAVE_BOTH_DETAIL.contains("'멈춤'"));
    }

    /// desktop-shell-2: 늦게 온 응답은 그 사이 연 다른 프로젝트나 다시 연 마법사를 덮어쓰지 않는다
    #[test]
    fn late_replies_do_not_take_over_another_project_or_wizard() {
        // [만들고 분석 시작]: 보낸 마법사가 그대로 열려 있고 그 사이 다른 프로젝트를 열지 않았을 때만 만든 프로젝트로 옮긴다
        assert!(rebuild_reply_can_move(3, Some(3), None, None));
        assert!(!rebuild_reply_can_move(3, Some(3), None, Some("order-b")), "기다리는 사이 프로젝트 B를 열었다");
        assert!(!rebuild_reply_can_move(3, Some(4), None, None), "마법사를 닫았다가 다시 열었다");
        assert!(!rebuild_reply_can_move(3, None, None, None), "마법사를 닫았다");
        // 프로젝트 정보 다시 받기: 요청한 프로젝트가 아직 열려 있을 때만 쓴다(나간 프로젝트로 되돌려 보내지 않는다)
        assert!(same_project(Some("order-a"), "order-a"));
        assert!(!same_project(None, "order-a") && !same_project(Some("order-b"), "order-a"));
    }

    /// desktop-shell-4: 서버가 막은 뒤 다시 보내면 지운 토큰 칸이 있는 2단계로 옮긴다
    #[test]
    fn a_retry_moves_back_to_the_step_that_needs_fixing() {
        let git = WizardValues { name: "주문 관리 리빌드".into(), slug: "order-admin".into(), legacy: LegacyKind::Git, git_host: Some(("h1".into(), "github".into())), git_token: String::new(), git_path: "acme/order-admin".into(), ..Default::default() };
        let (step, problem) = wizard_first_problem(&git, false).expect("토큰이 비었다");
        assert_eq!(step, WizardStep::Legacy);
        assert!(problem.contains("토큰"), "{problem}");
        // 이름이 먼저 틀렸으면 1단계로
        assert_eq!(wizard_first_problem(&WizardValues { name: String::new(), ..git.clone() }, false).map(|p| p.0), Some(WizardStep::Name));
        assert_eq!(wizard_first_problem(&WizardValues { git_token: "tok".into(), ..git.clone() }, false), None);
        // 서버가 막은 글에는 토큰을 지웠다는 것과 어디서 다시 적는지를 덧붙인다(폴더로 받으면 그대로)
        let retry = wizard_retry_problem("설계 저장소 폴더가 없습니다", LegacyKind::Git);
        assert!(retry.starts_with("설계 저장소 폴더가 없습니다") && retry.contains("2단계 기존 코드에서 토큰을 다시 적으십시오"), "{retry}");
        assert_eq!(wizard_retry_problem("이미 쓰는 프로젝트 주소입니다", LegacyKind::Folder), "이미 쓰는 프로젝트 주소입니다");
    }

    /// desktop-shell-5: 3단계의 설계 작업 폴더 검사는 칸을 고칠 때 뒤에서 하고, 그리는 동안에는 지금 칸의 값으로 본 결과만 보인다
    #[test]
    fn the_design_folder_warning_is_read_from_the_last_check() {
        let v = WizardValues { folder: "/legacy/order".into(), design: DesignChoice::Folder, design_folder: "/legacy/order/design".into(), ..Default::default() };
        let key = design_check_key(&v);
        assert_eq!(key, ("/legacy/order/design".to_string(), "/legacy/order".to_string()));
        // Git 저장소로 받으면 겹칠 기존 코드 폴더가 없다
        assert_eq!(design_check_key(&WizardValues { legacy: LegacyKind::Git, ..v.clone() }).1, "");
        let checked = (key.clone(), Some("설계 작업 폴더가 기존 코드 폴더와 같거나…".to_string()));
        assert_eq!(cached_design_warning(Some(&checked), &key), Some("설계 작업 폴더가 기존 코드 폴더와 같거나…"));
        // 칸을 고친 뒤(아직 다시 보지 않음)에는 앞 값의 경고를 보이지 않는다
        assert_eq!(cached_design_warning(Some(&checked), &("/other".to_string(), "/legacy/order".to_string())), None);
        assert_eq!(cached_design_warning(None, &key), None);
        assert_eq!(cached_design_warning(Some(&((String::new(), String::new()), Some("x".into()))), &(String::new(), String::new())), None, "빈 칸에는 경고가 없다");
    }

    /// journey-6: [설계 작업]에서 만든 예시 한 벌은 리빌드 초안이 아니다(초안 출처가 있을 때만 초안으로 본다)
    #[test]
    fn a_sample_design_is_not_taken_for_the_rebuild_draft() {
        use super::{FirstPhase, first_run_shown};
        let drafted = serde_json::json!({ "meta": { "project": "주문 관리", "internal": { "draft": { "analysisId": "a1", "summary": "API 12" } } }, "screens": [] });
        let sample = serde_json::json!({ "meta": { "project": "주문 관리" }, "screens": [{ "id": "SC-01" }] });
        assert!(drafted_from_analysis(&drafted));
        assert!(!drafted_from_analysis(&sample));
        assert!(!drafted_from_analysis(&serde_json::json!({ "meta": { "internal": { "draft": {} } } })));
        // 예시 한 벌만 있으면 첫 분석 카드('다음: 초안 만들기')를 감추지 않는다
        assert!(first_run_shown(&FirstPhase::Done("요약".into()), false));
        assert!(!first_run_shown(&FirstPhase::Done("요약".into()), true));
        // 분석 초안이 아닌 design/의 안내: 분석 초안으로 바꾸는 길과, 직접 쓴 설계면 [설계 작업]에서 버전을 만드는 길을 함께 적는다(예시 한 벌이라고 단정하지 않는다)
        let note = crate::analysis_page::sample_design_note();
        assert!(note.contains("분석 초안에서 나오지 않았습니다") && note.contains("[다음 한 번 기존 design/ 덮어쓰기 허용]") && note.contains(&format!("[{}]의 [버전 만들기]", menu_label("work"))), "{note}");
    }

    /// journey-7: 첫 버전 뒤의 '다음 할 일'은 받아 둔 현황(확정한 피드백 · 작업본 변경 · 구현 태스크)을 따라간다
    #[test]
    fn the_next_step_follows_the_rebuild_after_the_first_version() {
        let base = StageFacts { has_design: true, has_analysis: true, folder_source: true, versions: 1, ..Default::default() };
        assert_eq!(overview_next_menu(&StageFacts { has_design: false, versions: 0, ..base.clone() }), "analysis");
        assert_eq!(overview_next_menu(&StageFacts { has_design: false, has_analysis: false, ..base.clone() }), "review", "버전만 남은 폴더는 저장된 버전을 검토한다");
        assert_eq!(overview_next_menu(&StageFacts { versions: 0, has_analysis: false, ..base.clone() }), "work", "작업본만 연결하면 설계 작업에서 이어 간다");
        assert_eq!(overview_next_menu(&StageFacts { versions: 0, ..base.clone() }), "analysis", "폴더 프로젝트는 [분석 · 설계]에서 첫 버전을 만든다");
        assert_eq!(overview_next_menu(&StageFacts { versions: 0, folder_source: false, ..base.clone() }), "work");
        // v0.1만 있으면 검토(2)
        assert_eq!(overview_next_menu(&base), "review");
        // v0.1 세션을 확정해 공유했고 아직 반영하지 않았다: 설계 작업(3)
        assert_eq!(overview_next_menu(&StageFacts { feedback_waiting: 1, ..base.clone() }), "work");
        assert_eq!(overview_next_menu(&StageFacts { work_changed: true, ..base.clone() }), "work", "작업본에 버전으로 남기지 않은 변경");
        // 구현 태스크가 덜 끝났으면 구현(4), 다 끝냈으면 인프라 · 배포 준비(5)
        assert_eq!(overview_next_menu(&StageFacts { versions: 2, tasks_total: 5, tasks_done: 3, ..base.clone() }), "develop");
        assert_eq!(overview_next_menu(&StageFacts { versions: 2, tasks_total: 5, tasks_done: 5, ..base.clone() }), "infra");
        // 다 끝낸 뒤 새 버전에 확정한 피드백이 생기면 다음 차례(3)
        assert_eq!(overview_next_menu(&StageFacts { versions: 3, tasks_total: 5, tasks_done: 5, feedback_waiting: 1, ..base.clone() }), "work");
        // 4단계 카드도 '다음 할 일'로 강조된다(전에는 4단계만 강조하지 않아 태스크를 다 끝내면 강조된 카드가 없었다)
        let all_done = overview_next_menu(&StageFacts { versions: 2, tasks_total: 5, tasks_done: 5, ..base.clone() });
        assert!(stage_is_next("infra", Some(all_done), true) && !stage_is_next("review", Some(all_done), true));
        assert!(stage_is_next("review", Some("work"), true) && stage_is_next("work", Some("review"), true));
        assert!(!stage_is_next("review", Some("work"), false));
        assert!(!stage_is_next("analysis", None, true), "현황을 받기 전에는 강조하지 않는다");
        // 작업본의 버전 밖 변경은 설계 작업 폴더에서만 안다. Git 설계 저장소는 서버가 견주지 않아(same_as 가 늘 빔) 변경으로 보지 않는다(늘 설계 작업에 머물지 않게)
        let status = |source: &str, same_as: Option<&str>| -> feedev_core::DesignStatus {
            serde_json::from_value(serde_json::json!({ "source": source, "canWork": source == "folder", "hasDesign": true, "sameAs": same_as, "versions": [{ "id": "v0.1" }], "showWork": false, "canInit": false })).unwrap()
        };
        assert!(work_copy_changed(&status("folder", None)));
        assert!(!work_copy_changed(&status("folder", Some("v0.1"))));
        assert!(!work_copy_changed(&status("git", None)), "Git 설계 저장소는 작업본과 버전을 견주지 않는다");
        let git = StageFacts { folder_source: false, work_changed: work_copy_changed(&status("git", None)), ..base.clone() };
        assert_eq!(overview_next_menu(&git), "review", "Git 설계 저장소의 새 버전은 검토로 간다");
        // 2단계 카드도 같은 기준: Git 설계 저장소에 '버전으로 남기지 않은 변경'이라고 하지 않고 병합 요청으로 올리는 길을 적는다
        let (git_text, git_chips) = work_stage_text(&status("git", None), &menu_label);
        assert!(git_text.contains("병합 요청") && !git_text.contains("남기지 않은 변경"), "{git_text}");
        assert!(!git_chips.iter().any(|(c, _)| c.contains("남기지 않은 변경")), "{git_chips:?}");
        let (_, folder_chips) = work_stage_text(&status("folder", None), &menu_label);
        assert!(folder_chips.iter().any(|(c, _)| c == "버전으로 남기지 않은 변경 있음"));
        let (same_text, same_chips) = work_stage_text(&status("folder", Some("v0.1")), &menu_label);
        assert!(same_text.starts_with("작업본이 최신 고정 버전과 같습니다") && same_chips.iter().any(|(c, _)| c == "작업본 = v0.1"));
    }

    /// 개요 '확인 필요'의 '시험 실패'는 지금도 실패 중인 것만 센다: 태스크마다 가장 최근 기록을 보고, 태스크에 잇지 않은 기록은 뒤에 새 기록이 생기면 그 기록이 대신한다.
    /// 3단계 카드의 '자동 시험 통과 M/N'도 같은 값에서 나와 두 표시가 어긋나지 않는다. 태스크에 잇지 않은 가장 최근 기록은 실패이거나 태스크 검증이 없을 때만 대상이라
    /// 통과한 [검증 명령만 실행] 한 번으로 N이 늘었다 줄었다 하지 않는다
    #[test]
    fn the_overview_counts_only_tests_that_still_fail() {
        use super::{TestTally, latest_test_tally};
        use feedev_core::TestRunRecord;
        let run = |id: &str, task: Option<&str>, command: &str, passed: bool, at: &str| TestRunRecord {
            id: id.into(),
            task_id: task.map(str::to_string),
            command: command.into(),
            passed,
            exit_code: Some(if passed { 0 } else { 1 }),
            duration_ms: 1200,
            summary: String::new(),
            linked_refs: Vec::new(),
            output_tail: String::new(),
            user_name: "개발자".into(),
            created_at: at.into(),
        };
        assert_eq!(latest_test_tally(&[]), TestTally::default());
        assert_eq!(TestTally::default().failing_chip(), None);

        // 태스크 T-1의 첫 검증이 실패하고, 따로 다시 돌린 검증이 통과했다(서버는 최근 것부터 준다). 태스크를 다 끝내 다음 할 일이 4단계여도 '시험 실패'를 띄우지 않는다
        let fixed = vec![run("r2", Some("t1"), "mvn -q test", true, "2026-12-07T10:05:00.250+00:00"), run("r1", Some("t1"), "mvn -q test", false, "2026-12-07T10:00:00+00:00")];
        let tally = latest_test_tally(&fixed);
        assert_eq!(tally, TestTally { targets: 1, passing: 1 });
        assert_eq!((tally.pass_chip(), tally.failing_chip()), ("자동 시험 통과 1/1".to_string(), None));
        // 목록 차례와 상관없이 기록 시각으로 고른다(다른 시간대로 적힌 시각도 같은 순간으로 견준다)
        let reversed: Vec<TestRunRecord> = fixed.iter().rev().cloned().collect();
        assert_eq!(latest_test_tally(&reversed), tally);
        let offset = vec![run("r1", Some("t1"), "mvn -q test", false, "2026-12-07T19:00:00+09:00"), run("r2", Some("t1"), "mvn -q test", true, "2026-12-07T10:05:00Z")];
        assert_eq!(latest_test_tally(&offset), tally);

        // 지금도 마지막 검증이 실패인 태스크는 센다. 카드와 '확인 필요'가 같은 값을 보인다
        let mut still = vec![run("r3", Some("t2"), "mvn -q test", false, "2026-12-07T10:06:00+00:00")];
        still.extend(fixed.iter().cloned());
        let tally = latest_test_tally(&still);
        assert_eq!(tally, TestTally { targets: 2, passing: 1 });
        assert_eq!((tally.pass_chip(), tally.failing_chip()), ("자동 시험 통과 1/2".to_string(), Some("시험 실패 1건".to_string())));
        // 그 태스크도 고쳐 통과하면 사라진다(검증 명령을 바꿔 돌렸어도 태스크의 가장 최근 기록을 본다)
        let mut both_fixed = vec![run("r4", Some("t2"), "./mvnw -q test", true, "2026-12-07T10:30:00+00:00")];
        both_fixed.extend(still.iter().cloned());
        assert_eq!(latest_test_tally(&both_fixed), TestTally { targets: 2, passing: 2 });

        // 처음 맡기기 전의 [검증 명령만 실행]이 실패했어도(코드가 없었거나 명령이 틀려 고쳤다) 뒤에 태스크 검증이 통과했으면 세지 않는다
        let before_first = vec![run("r6", Some("t1"), "./mvnw -q test", true, "2026-12-07T11:00:00+00:00"), run("r5", None, "mvn test", false, "2026-12-07T09:00:00+00:00")];
        assert_eq!(latest_test_tally(&before_first), TestTally { targets: 1, passing: 1 });
        // 명령을 고쳐 다시 돌린 [검증 명령만 실행]이 통과해도 앞의 실패는 세지 않는다
        let retried = vec![run("r8", None, "./mvnw -q test", true, "2026-12-07T09:10:00+00:00"), run("r7", None, "mvn test", false, "2026-12-07T09:00:00+00:00")];
        assert_eq!(latest_test_tally(&retried).failing_chip(), None);
        // 태스크 없이 [검증 명령만 실행]만 했으면 가장 최근 기록 하나를 대상으로 센다
        assert_eq!(latest_test_tally(&retried), TestTally { targets: 1, passing: 1 });
        let folder_only = latest_test_tally(&[run("r0", None, "./mvnw -q test", true, "2026-12-07T08:00:00+00:00")]);
        assert_eq!((folder_only, folder_only.pass_chip(), folder_only.failing_chip()), (TestTally { targets: 1, passing: 1 }, "자동 시험 통과 1/1".to_string(), None));
        // 가장 최근 기록이 태스크에 잇지 않은 실패면 센다(지금 코드 폴더의 검증이 실패)
        let mut regressed = vec![run("r9", None, "./mvnw -q test", false, "2026-12-07T12:00:00+00:00")];
        regressed.extend(before_first.iter().cloned());
        let tally = latest_test_tally(&regressed);
        assert_eq!(tally, TestTally { targets: 2, passing: 1 });
        assert_eq!(tally.failing_chip().as_deref(), Some("시험 실패 1건"));
        // 태스크에 잇지 않은 기록은 태스크의 결과를 덮지 않는다(그 태스크의 변경이 든 코드인지 모르므로)
        let mut unlinked_pass = vec![run("r10", None, "mvn -q test", true, "2026-12-07T10:40:00+00:00")];
        unlinked_pass.extend(still.iter().cloned());
        assert_eq!(latest_test_tally(&unlinked_pass).failing(), 1);
        // 통과한 [검증 명령만 실행]은 태스크 검증이 있으면 대상 수를 늘리지 않는다(이름 없는 대상이 생겼다 사라지지 않게)
        assert_eq!(latest_test_tally(&unlinked_pass), TestTally { targets: 2, passing: 1 });

        // 태스크 둘이 모두 통과한 뒤 [검증 명령만 실행]이 통과해도 카드는 2/2 그대로다
        let mut checked_again = vec![run("r11", None, "./mvnw -q test", true, "2026-12-07T10:50:00+00:00")];
        checked_again.extend(both_fixed.iter().cloned());
        let tally = latest_test_tally(&checked_again);
        assert_eq!(tally, TestTally { targets: 2, passing: 2 });
        assert_eq!((tally.pass_chip(), tally.failing_chip()), ("자동 시험 통과 2/2".to_string(), None));
        // 그 검증이 실패했으면 지금 코드 폴더의 실패로 센다: '자동 시험 통과 2/3'과 '시험 실패 1건'이 함께 보인다
        let mut folder_broke = vec![run("r12", None, "./mvnw -q test", false, "2026-12-07T10:50:00+00:00")];
        folder_broke.extend(both_fixed.iter().cloned());
        let tally = latest_test_tally(&folder_broke);
        assert_eq!(tally, TestTally { targets: 3, passing: 2 });
        assert_eq!((tally.pass_chip(), tally.failing_chip()), ("자동 시험 통과 2/3".to_string(), Some("시험 실패 1건".to_string())));
        // 고쳐 다시 돌린 검증이 통과하면 2/2로 돌아간다
        let mut folder_fixed = vec![run("r13", None, "./mvnw -q test", true, "2026-12-07T11:00:00+00:00")];
        folder_fixed.extend(folder_broke.iter().cloned());
        assert_eq!(latest_test_tally(&folder_fixed), TestTally { targets: 2, passing: 2 });
    }

    /// desktop-shell-3: 개요를 열 때 다시 받은 프로젝트 정보로 설계 원본 · 준비 상태를 맞춘다([저장소]를 떠난 뒤 받아 오기가 끝나도 칩과 안내가 옛 상태로 남지 않게)
    #[test]
    fn the_overview_picks_up_a_design_repo_that_finished_syncing_elsewhere() {
        let all: Vec<String> = feedev_core::perm::ALL.iter().map(|p| p.to_string()).collect();
        let detail = |slug: &str, source: &str, ready: bool| -> feedev_core::ProjectDetail {
            serde_json::from_value(serde_json::json!({
                "id": "p1", "slug": slug, "name": "주문 관리", "description": "", "archived": false, "roleId": "admin", "roleName": "프로젝트 관리자",
                "permissions": all, "menu": feedev_core::project_menu(&all), "designSource": source, "designReady": ready
            }))
            .unwrap()
        };
        // 설계 저장소를 넣은 바로 뒤(받는 중) → 개요를 다시 열었을 때는 받아 왔다
        let mut held = detail("order-admin", "git", false);
        assert!(refresh_design_fields(&mut held, &detail("order-admin", "git", true)));
        assert!(held.design_ready && held.design_source == "git");
        assert_eq!(design_source_chip(&held.design_source, held.design_ready, true), ("설계 원본: Git 저장소".to_string(), false));
        // 원격 서버에서 '폴더 없이 만들기' 뒤 [저장소]에서 연결했다
        let mut none = detail("order-admin", "none", false);
        assert!(refresh_design_fields(&mut none, &detail("order-admin", "git", false)));
        assert_eq!(none.design_source, "git");
        // 같으면 바꾸지 않고, 받는 사이 다른 프로젝트를 열었으면 그 정보는 건드리지 않는다
        assert!(!refresh_design_fields(&mut held, &detail("order-admin", "git", true)));
        let mut other = detail("billing", "none", false);
        assert!(!refresh_design_fields(&mut other, &detail("order-admin", "git", true)));
        assert_eq!((other.design_source.as_str(), other.design_ready), ("none", false));
    }

    /// journey-5: 설계 원본이 없을 때의 처방은 화면마다 같다. 원격 서버의 관리자는 [저장소](시스템 관리자는 [프로젝트 설정]도)로 간다
    #[test]
    fn the_design_source_hint_points_where_this_person_can_act() {
        let all: Vec<String> = feedev_core::perm::ALL.iter().map(|p| p.to_string()).collect();
        let project: feedev_core::ProjectDetail = serde_json::from_value(serde_json::json!({
            "id": "p1", "slug": "order-admin", "name": "주문 관리", "description": "", "archived": false, "roleId": "admin", "roleName": "프로젝트 관리자",
            "permissions": all, "menu": feedev_core::project_menu(&all), "designSource": "none", "designReady": false
        }))
        .unwrap();
        let (remote, menus) = design_source_hint(false, true, &project);
        assert!(remote.contains("[저장소]") && remote.contains("[프로젝트 설정]") && !remote.contains("관리자에게"), "{remote}");
        assert_eq!(menus, ["repos", "settings"]);
        let (local, menus) = design_source_hint(true, true, &project);
        assert_eq!((local, menus), (missing_design_hint(true), vec!["analysis"]));
        // 저장소를 다룰 수 없는 사람은 관리자에게 요청한다(열 메뉴 없음)
        let viewer = feedev_core::ProjectDetail { permissions: vec![feedev_core::perm::PROJECT_VIEW.to_string()], menu: feedev_core::project_menu(&[feedev_core::perm::PROJECT_VIEW.to_string()]), ..project };
        assert_eq!(design_source_hint(false, false, &viewer), (missing_design_hint(false), Vec::new()));
    }

    /// 설계 원본이 없을 때 개요의 할 일: 이 컴퓨터 서버의 시스템 관리자는 [분석 · 설계](화면마다 같은 처방), 저장소를 관리하는 사람은 [저장소](원격 서버의 시스템 관리자는 [프로젝트 설정]도), 나머지는 관리자에게
    #[test]
    fn the_overview_says_who_connects_the_design_source() {
        use super::overview_design_hint;
        assert_eq!(overview_design_hint(true, true, true), (missing_design_hint(true), Some("analysis")));
        let (remote_admin, go) = overview_design_hint(false, true, true);
        assert!(remote_admin.starts_with("설계 원본이 아직 없습니다.") && remote_admin.contains("[저장소]에서 Git 설계 저장소를 쓰임 '설계 원본'으로 연결") && remote_admin.contains("[프로젝트 설정]"), "{remote_admin}");
        assert_eq!(go, Some("repos"));
        let (manager, _) = overview_design_hint(false, true, false);
        assert!(manager.contains("[저장소]") && !manager.contains("[프로젝트 설정]") && !manager.contains("관리자에게"), "{manager}");
        assert_eq!(overview_design_hint(false, false, false), (missing_design_hint(false), None));
    }

    /// 첫 분석 카드: 도는 중 · 실패는 늘 보이고, 마친 뒤 초안이 생기면 감춘다(1단계 카드가 그다음 할 일을 보인다)
    #[test]
    fn the_first_analysis_card_steps_aside_once_a_draft_exists() {
        use super::{FirstPhase, first_run_shown};
        assert!(first_run_shown(&FirstPhase::Running, false) && first_run_shown(&FirstPhase::Running, true));
        assert!(first_run_shown(&FirstPhase::Done("요약".into()), false));
        assert!(!first_run_shown(&FirstPhase::Done("요약".into()), true));
        assert!(first_run_shown(&FirstPhase::Failed { why: "x".into(), go: "repos" }, true));
    }

    /// 위쪽 띠: 끝남만 결과를 볼 때까지 붙들어 두는 종류이고, 준비 · 확인 기다림도 따로 다시 그린다
    #[test]
    fn band_kinds_change_when_the_run_moves_on() {
        use super::{BAND_FINISHED, band_kind};
        use crate::work_page::RunBand;
        let kinds = [
            band_kind(None),
            band_kind(Some(&RunBand::Preparing { agent: "Claude Code".into() })),
            band_kind(Some(&RunBand::Confirm { agent: "Claude Code".into() })),
            band_kind(Some(&RunBand::Agent { agent: "Claude Code".into(), minutes: 3 })),
            band_kind(Some(&RunBand::External { minutes: 1 })),
            band_kind(Some(&RunBand::Finished)),
        ];
        assert_eq!(kinds.iter().collect::<std::collections::BTreeSet<_>>().len(), kinds.len(), "종류마다 달라야 바뀔 때 다시 그린다");
        assert_eq!(kinds[5], BAND_FINISHED);
        assert_eq!(band_kind(Some(&RunBand::Agent { agent: "Claude Code".into(), minutes: 9 })), kinds[3], "경과 분은 시계가 다시 그린다");
    }

    /// Finder로 연 앱의 짧은 PATH에 도구 폴더를 뒤에 더한다(이미 있거나 없는 폴더는 건너뛴다)
    #[test]
    fn the_path_is_widened_with_tool_folders() {
        let tools = temp_dir("path-tools");
        let current = std::ffi::OsString::from("/usr/bin:/bin");
        let widened = widened_path(Some(&current), &[PathBuf::from("/usr/bin"), tools.clone(), tools.join("없는 폴더")]).unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(&widened).collect();
        assert_eq!(dirs, [PathBuf::from("/usr/bin"), PathBuf::from("/bin"), tools.clone()]);
        // 더할 것이 없으면 그대로 둔다
        assert_eq!(widened_path(Some(&widened), &[tools.clone()]), None);
        assert_eq!(widened_path(None, &[tools.clone()]).map(|p| std::env::split_paths(&p).collect::<Vec<_>>()), Some(vec![tools.clone()]));
        // Docker Desktop(사용자 설치 · 앱 안의 CLI)과 SDKMAN의 Maven · Gradle도 찾는다(있는 폴더만 더한다)
        let extra = super::extra_tool_dirs(&tools);
        assert!(extra.contains(&tools.join(".docker/bin")) && extra.contains(&PathBuf::from("/Applications/Docker.app/Contents/Resources/bin")));
        assert!(extra.contains(&tools.join(".sdkman/candidates/maven/current/bin")) && extra.contains(&tools.join(".sdkman/candidates/gradle/current/bin")));
        std::fs::create_dir_all(tools.join(".sdkman/candidates/maven/current/bin")).unwrap();
        let with_sdkman: Vec<PathBuf> = std::env::split_paths(&widened_path(Some(&current), &extra).unwrap()).collect();
        assert!(with_sdkman.contains(&tools.join(".sdkman/candidates/maven/current/bin")) && !with_sdkman.contains(&tools.join(".docker/bin")), "{with_sdkman:?}");
        let _ = std::fs::remove_dir_all(tools);
    }
}
