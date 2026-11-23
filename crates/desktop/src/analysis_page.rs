//! 분석 · 설계 화면(Phase 2):
//!   1. 자료실(RFP/요구사항/OpenAPI) + AS-IS 코드 저장소 정적 역공학 분석
//!   2. 검사 통과 설계 SSOT 초안 자동 생성 + AI 고도화 지시문
//!   3. 기계 판독형 구현 계약(OpenAPI 3.1 · PostgreSQL DDL · Gherkin · 권한 매트릭스) 조회 및 내보내기

use std::{collections::BTreeSet, path::PathBuf};

use feedev_core::{
    AnalysisReportRecord, ApplyDraftRequest, DesignStatus, FileEntry, ProjectDetail, ProjectRepo, RunAnalysisRequest,
    design::{
        analyze::{self, SynthesizedDraft},
        spec::SpecBundle,
        version::NewVersion,
    },
    perm,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    switch::Switch,
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    client::Api,
    code_runner, local_settings,
    ui::{self, chip, error_banner, note},
};

/// 분석 화면에서 [설계 검토]나 [설계 작업] 등 다른 메뉴로 바로 이동할 때 보낸다
pub struct OpenMenu(pub &'static str);

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

pub struct AnalysisView {
    api: Api,
    slug: String,
    can_work: bool,
    status: Option<DesignStatus>,
    files: Vec<FileEntry>,
    selected_files: BTreeSet<String>,
    asis_repos: Vec<ProjectRepo>,
    selected_repos: BTreeSet<String>,
    /// 이 컴퓨터에 둔 기존 코드(AS-IS) 폴더(원격 서버에서도 로컬 분석 후 결과를 전달한다)
    as_is_folder: Option<PathBuf>,
    reports: Vec<AnalysisReportRecord>,
    active_report: usize,
    force_overwrite: bool,
    draft: Option<SynthesizedDraft>,
    // Executable Spec
    spec_version: String,
    spec: Option<SpecBundle>,
    spec_tab: usize,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl EventEmitter<OpenMenu> for AnalysisView {}

impl AnalysisView {
    pub fn new(api: Api, project: ProjectDetail, cx: &mut Context<Self>) -> Self {
        let as_is_folder = local_settings::load().as_is_workspace_for(&api.server, &project.summary.slug);
        let this = Self {
            api,
            slug: project.summary.slug,
            can_work: feedev_core::has(&project.permissions, perm::DESIGN_WORK),
            status: None,
            files: Vec::new(),
            selected_files: BTreeSet::new(),
            asis_repos: Vec::new(),
            selected_repos: BTreeSet::new(),
            as_is_folder,
            reports: Vec::new(),
            active_report: 0,
            force_overwrite: false,
            draft: None,
            spec_version: "work".into(),
            spec: None,
            spec_tab: 0,
            busy: false,
            error: None,
            notice: None,
        };
        this.load(cx);
        this
    }

    fn pick_as_is_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("기존 코드(AS-IS) 폴더 고르기".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut cfg = local_settings::load();
                cfg.set_as_is_workspace(&this.api.server, &this.slug, Some(path.to_string_lossy().into_owned()));
                let _ = local_settings::save(&cfg);
                this.as_is_folder = Some(path.clone());
                this.notice = Some(format!("기존 코드(AS-IS) 로컬 폴더를 연결했습니다: {}", path.display()));
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_as_is_folder(&mut self, cx: &mut Context<Self>) {
        let mut cfg = local_settings::load();
        cfg.set_as_is_workspace(&self.api.server, &self.slug, None);
        let _ = local_settings::save(&cfg);
        self.as_is_folder = None;
        self.notice = Some("기존 코드(AS-IS) 로컬 폴더 연결을 해제했습니다.".into());
        cx.notify();
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(
            cx,
            move || {
                let status = api.design_status(&slug).ok();
                let files = api.files(&slug).unwrap_or_default();
                let asis = api.project_git(&slug).map(|g| g.repos.into_iter().filter(|r| r.role == "as-is" && r.state == "ready").collect()).unwrap_or_default();
                let reports = api.list_analysis(&slug).unwrap_or_default();
                Ok((status, files, asis, reports))
            },
            |this, res, _| {
                if let Ok((status, files, asis, reports)) = res {
                    if let Some(st) = &status {
                        if !st.has_design
                            && let Some(last) = st.versions.last()
                        {
                            this.spec_version = last.id.clone();
                        }
                    }
                    this.status = status;
                    this.files = files;
                    this.asis_repos = asis;
                    this.reports = reports;
                    this.active_report = 0;
                }
            },
        );
    }

    fn run_analysis(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let file_ids: Vec<String> = self.selected_files.iter().cloned().collect();
        let repo_ids: Vec<String> = self.selected_repos.iter().cloned().collect();
        let local_folder = self.as_is_folder.clone();
        self.busy = true;
        self.error = None;
        self.notice = Some(if local_folder.is_some() { "로컬 기존 코드(AS-IS)와 자료실 문서를 정적 역공학 분석하는 중…".into() } else { "기존 코드·자료실 정적 분석 중…".into() });
        ui::run(
            cx,
            move || {
                let client_as_is = match local_folder {
                    Some(dir) if dir.is_dir() => Some(analyze::analyze_codebase(&dir)),
                    Some(dir) => return Err(format!("연결한 기존 코드 폴더를 찾지 못했습니다: {}", dir.display())),
                    None => None,
                };
                let body = RunAnalysisRequest { file_ids, repo_ids, local_code_paths: Vec::new(), client_as_is };
                api.run_analysis(&slug, &body)
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok(rep) => {
                        this.notice = Some(rep.summary.clone());
                        this.reports.insert(0, rep);
                        this.active_report = 0;
                        let _ = cx;
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn create_initial_version(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = NewVersion {
            id: "v0.1".into(),
            title: "기존 코드 리빌드 초안".into(),
            based_on: None,
            sessions: Vec::new(),
            note: "AS-IS 정적 역공학 분석 결과로 합성한 리빌드 설계 초안".into(),
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.design_snapshot(&slug, &body), |this, res, cx| {
            this.busy = false;
            match res {
                Ok(m) => {
                    this.notice = Some(format!("{} 버전을 만들었습니다. 이제 [설계 검토]에서 피드백 세션을 열고 검토할 수 있습니다.", m.id));
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn synthesize_draft(&mut self, write_to_folder: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let analysis_id = self.reports.get(self.active_report).map(|r| r.id.clone()).unwrap_or_default();
        let body = ApplyDraftRequest { analysis_id, write_to_folder, force: self.force_overwrite };
        self.busy = true;
        self.error = None;
        self.notice = None;
        ui::run(cx, move || api.apply_draft(&slug, &body), move |this, res, cx| {
            this.busy = false;
            match res {
                Ok(draft) => {
                    this.notice = Some(if write_to_folder {
                        format!("{} — 프로젝트 폴더에 기록했고 정합성 검사를 통과했습니다.", draft.summary)
                    } else {
                        format!("{} — [로컬 폴더에 내보내기]로 저장하거나 [설계 작업]에서 이어서 고도화하십시오.", draft.summary)
                    });
                    this.draft = Some(draft);
                    if write_to_folder {
                        this.load(cx);
                    }
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_draft_to_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.clone() else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("초안을 쓸 폴더 고르기".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let files: Vec<feedev_core::design::spec::SpecFile> = draft
                    .files
                    .into_iter()
                    .map(|f| feedev_core::design::spec::SpecFile { path: f.path, content: f.content })
                    .collect();
                match code_runner::write_spec_files(&folder, &files) {
                    Ok(n) => {
                        let agents_md = folder.join("AGENTS.md");
                        if !agents_md.exists() {
                            let _ = std::fs::write(&agents_md, "# AGENTS.md\n\n이 폴더는 FEEDEV 설계 작업 공간입니다. `design/` 을 고치고 `versions/` 와 `data/sessions/` 는 수정하지 마십시오.\n");
                        }
                        let mut cfg = crate::local_settings::load();
                        cfg.set_workspace(&this.api.server, &this.slug, Some(folder.to_string_lossy().into_owned()));
                        let _ = crate::local_settings::save(&cfg);
                        this.notice = Some(format!("초안 파일 {n}개를 {} 에 저장하고 로컬 작업 공간으로 자동 연결했습니다.", folder.display()));
                    }
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_spec(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.spec_version.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.version_spec(&slug, &ver), |this, res, _| {
            this.busy = false;
            match res {
                Ok(bundle) => {
                    this.notice = Some(format!(
                        "구현 계약 생성 완료: 인터페이스 {}/{} · 엔티티 {} · 시나리오 {}",
                        bundle.coverage.interfaces_with_contract, bundle.coverage.interfaces_total, bundle.coverage.entities_total, bundle.coverage.scenarios_total
                    ));
                    this.spec = Some(bundle);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_spec(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self.spec.clone() else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("구현 명세를 내보낼 폴더".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                match code_runner::write_spec_files(&folder, &spec.files) {
                    Ok(n) => this.notice = Some(format!("구현 계약 파일 {n}개를 {} 에 내보냈습니다.", folder.display())),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for AnalysisView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut page = ui::page("analysis", "분석 · 설계 (AS-IS 역공학 · 초안 생성 · 구현 계약)", cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }

        // 카드 1: AS-IS · RFP 분석
        let mut c1 = card("1. 기존 코드(AS-IS) 역공학 · 자료실(RFP/요구사항/OpenAPI) 분석", cx)
            .child(note("기존 코드가 있는 로컬 폴더를 고르거나 연결된 AS-IS Git 저장소·자료실 문서를 함께 정적 역공학 분석해 도메인·엔드포인트·엔티티·화면·외부 연계·리빌드 위험을 뽑습니다.", cx));
        let folder_label = self
            .as_is_folder
            .as_ref()
            .map(|p| format!("연결된 기존 코드(AS-IS) 로컬 폴더: {}", p.display()))
            .unwrap_or_else(|| "기존 코드(AS-IS) 로컬 폴더가 아직 지정되지 않았습니다(선택 — Git 저장소 없이 바로 리빌드 분석 가능).".into());
        let mut local_row = ui::row().flex_wrap().child(Button::new("pick-asis-folder").small().label("기존 코드(AS-IS) 로컬 폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_as_is_folder(window, cx))));
        if self.as_is_folder.is_some() {
            local_row = local_row.child(Button::new("clear-asis-folder").small().ghost().label("연결 해제").on_click(cx.listener(|this, _, _, cx| this.clear_as_is_folder(cx))));
        }
        c1 = c1.child(div().text_sm().text_color(muted).child(folder_label)).child(local_row);
        if !self.files.is_empty() {
            let mut row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("자료실"));
            for (ix, f) in self.files.iter().take(15).enumerate() {
                let id = f.id.clone();
                row = row.child(Button::new(("an-file", ix)).xsmall().label(format!("[{}] {}", f.category, f.name)).selected(self.selected_files.contains(&id)).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.selected_files.remove(&id) {
                        this.selected_files.insert(id.clone());
                    }
                    cx.notify();
                })));
            }
            c1 = c1.child(row);
        }
        if !self.asis_repos.is_empty() {
            let mut row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("AS-IS Git 저장소"));
            for (ix, r) in self.asis_repos.iter().enumerate() {
                let id = r.id.clone();
                row = row.child(Button::new(("an-repo", ix)).xsmall().label(format!("{} ({})", r.path, r.branch)).selected(self.selected_repos.contains(&id)).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.selected_repos.remove(&id) {
                        this.selected_repos.insert(id.clone());
                    }
                    cx.notify();
                })));
            }
            c1 = c1.child(row);
        }
        if self.can_work {
            c1 = c1.child(ui::row().child(Button::new("run-analysis").small().primary().label(if self.busy { "분석 중" } else { "기존 코드 · 문서 정적 분석 실행" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_analysis(cx)))));
        }
        if self.reports.len() > 1 {
            let mut rep_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("분석 이력"));
            for (ix, r) in self.reports.iter().take(8).enumerate() {
                let label = format!("#{} {}", ix + 1, r.created_at.get(..16).unwrap_or(&r.created_at));
                rep_row = rep_row.child(Button::new(("an-rep", ix)).xsmall().label(label).selected(self.active_report == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.active_report = ix;
                    cx.notify();
                })));
            }
            c1 = c1.child(rep_row);
        }
        if let Some(rep) = self.reports.get(self.active_report) {
            let mut meta_chips = h_flex()
                .gap_2()
                .flex_wrap()
                .child(chip(format!("스캔 파일 {}개", rep.as_is.files_scanned), cx))
                .children(rep.as_is.languages.iter().take(6).map(|(lang, cnt)| chip(format!("{lang} {cnt}"), cx)))
                .children(rep.as_is.frameworks.iter().map(|fw| chip(fw.clone(), cx)))
                .children(rep.as_is.auth_signals.iter().map(|a| chip(format!("인증: {a}"), cx)));
            for intg in &rep.as_is.integrations {
                meta_chips = meta_chips.child(chip(format!("연계: {intg}"), cx));
            }
            for job in &rep.as_is.background_jobs {
                meta_chips = meta_chips.child(chip(format!("비동기: {job}"), cx));
            }
            let mut detail = v_flex()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .child(div().text_sm().font_semibold().child(rep.summary.clone()))
                .child(meta_chips);
            if !rep.as_is.domains.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("도메인별 리빌드 전략 ({}개 영역)", rep.as_is.domains.len())));
                for dm in rep.as_is.domains.iter().take(12) {
                    detail = detail.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_wrap()
                            .child(chip(dm.strategy.clone(), cx))
                            .child(div().text_xs().font_semibold().child(format!("{} ({})", dm.label, dm.name)))
                            .child(div().text_xs().text_color(muted).child(format!("API {} · 테이블 {} · 화면 {}", dm.endpoints, dm.entities, dm.screens))),
                    );
                }
            }
            if !rep.as_is.rebuild_risks.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().text_color(cx.theme().danger).child(format!("리빌드 위험 및 주의사항 ({}건)", rep.as_is.rebuild_risks.len())));
                for rk in rep.as_is.rebuild_risks.iter().take(12) {
                    let sev_color = if rk.severity == "P0" { cx.theme().danger } else { muted };
                    detail = detail.child(
                        v_flex()
                            .gap_1()
                            .pl_2()
                            .border_l_2()
                            .border_color(sev_color)
                            .child(div().text_xs().font_semibold().text_color(sev_color).child(format!("[{}] {} — {}", rk.severity, rk.category, rk.detail)))
                            .child(div().text_xs().text_color(muted).child(format!("위치: {} · 권고: {}", rk.location, rk.recommendation))),
                    );
                }
            }
            if !rep.as_is.screens.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("감지된 기존 화면 · 라우트 ({}건)", rep.as_is.screens.len())));
                for sc in rep.as_is.screens.iter().take(10) {
                    let route_txt = if sc.route.is_empty() { String::new() } else { format!(" [{}]", sc.route) };
                    let grp = if sc.app_group.is_empty() { "web" } else { sc.app_group.as_str() };
                    detail = detail.child(div().text_xs().child(format!("· [{grp}] {}{route_txt} ({})", sc.name, sc.file)));
                }
            }
            if !rep.extracted.requirements.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("추출된 요구사항 ({}건)", rep.extracted.requirements.len())));
                for r in rep.extracted.requirements.iter().take(12) {
                    detail = detail.child(div().text_xs().child(format!("· {} [{}] {} ({})", r.id, r.actor, r.text, r.source)));
                }
            }
            let mut all_eps = rep.extracted.endpoints.clone();
            all_eps.extend(rep.as_is.endpoints.clone());
            let unique_eps = feedev_core::design::analyze::dedup_endpoints(&all_eps);
            if !unique_eps.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("감지된 API 엔드포인트 (중복 제거 {}건)", unique_eps.len())));
                for ep in unique_eps.iter().take(12) {
                    detail = detail.child(div().text_xs().child(format!("· {} {} ({}) {}", ep.method, ep.path, ep.file, ep.summary)));
                }
            }
            if !rep.as_is.entities.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("감지된 데이터 테이블 ({}건)", rep.as_is.entities.len())));
                for ent in rep.as_is.entities.iter().take(10) {
                    detail = detail.child(div().text_xs().child(format!("· {} ({}) — 컬럼: {}", ent.name, ent.table, ent.columns.join(", "))));
                }
            }
            if !rep.as_is.env_vars.is_empty() {
                detail = detail.child(div().pt_1().text_xs().text_color(muted).child(format!("환경변수({}개): {}", rep.as_is.env_vars.len(), rep.as_is.env_vars.iter().take(16).cloned().collect::<Vec<_>>().join(", "))));
            }
            if !rep.extracted.open_questions.is_empty() {
                detail = detail.child(div().pt_1().text_xs().font_semibold().child(format!("결정 필요 질문 ({}건)", rep.extracted.open_questions.len())));
                for q in rep.extracted.open_questions.iter().take(8) {
                    detail = detail.child(div().text_xs().text_color(muted).child(format!("? {q}")));
                }
            }
            for d in &rep.as_is.debt_notes {
                detail = detail.child(div().text_xs().text_color(muted).child(format!("참고(부채): {d}")));
            }
            c1 = c1.child(detail);
        }
        page = page.child(c1);

        // 카드 2: 리빌드 설계 SSOT 초안 생성
        let mut c2 = card("2. 리빌드 설계 SSOT 초안 합성 (11종 문서 · 다중 화면 시연 · 시스템 단계 · 4종 SVG)", cx)
            .child(note("AS-IS 분석 결과에서 11종 설계 문서(01~11), 다중 앱·화면 시연본, 시스템 처리 단계, 다계층 호출 흐름, 보류 화면, SVG 그림 4종까지 정합성 검사를 통과하는 리빌드 design/ 한 벌을 합성합니다.", cx));
        let is_folder = self.status.as_ref().is_some_and(|s| s.source == "folder" && s.can_work);
        let has_design = self.status.as_ref().is_some_and(|s| s.has_design);
        let no_versions = self.status.as_ref().is_some_and(|s| s.versions.is_empty());
        if self.can_work {
            let mut row = ui::row().flex_wrap();
            if is_folder {
                row = row.child(Button::new("draft-apply-folder").small().primary().label("폴더에 리빌드 초안 생성").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.synthesize_draft(true, cx))));
            }
            row = row.child(Button::new("draft-preview").small().label("초안 합성(미리보기/내보내기)").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.synthesize_draft(false, cx))));
            if is_folder && has_design && no_versions {
                row = row.child(Button::new("draft-snapshot-v01").small().label("초안으로 첫 버전(v0.1) 만들기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create_initial_version(cx))));
            }
            if is_folder {
                row = row.child(Switch::new("draft-force").label("기존 design/ 덮어쓰기 허용").checked(self.force_overwrite).on_change(cx.listener(|this, v: &bool, _, cx| {
                    this.force_overwrite = *v;
                    cx.notify();
                })));
            }
            c2 = c2.child(row);
        }
        if has_design {
            c2 = c2.child(
                ui::row()
                    .flex_wrap()
                    .child(Button::new("draft-open-review").small().primary().label("설계 검토에서 바로 보기").on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("review")))))
                    .child(Button::new("draft-open-work").small().ghost().label("설계 작업으로 이동").on_click(cx.listener(|_, _, _, cx| cx.emit(OpenMenu("work"))))),
            );
        }
        if let Some(draft) = &self.draft {
            let prompt = draft.ai_prompt.clone();
            c2 = c2
                .child(div().text_sm().child(draft.summary.clone()))
                .child(
                    ui::row()
                        .flex_wrap()
                        .child(Button::new("draft-export").small().label("로컬 폴더에 초안 파일 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_draft_to_folder(window, cx))))
                        .child(Button::new("draft-copy-ai").small().ghost().label("AI 고도화 지시문 복사").on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(prompt.clone()));
                            this.notice = Some("AI 고도화 지시문을 복사했습니다. [설계 작업]의 직접 지시에 붙여 넣어 실행하십시오.".into());
                            cx.notify();
                        }))),
                );
        }
        page = page.child(c2);

        // 카드 3: Executable Spec
        let mut c3 = card("3. 기계 판독형 구현 계약 (OpenAPI 3.1 · DDL · Gherkin · 권한 매트릭스)", cx);
        let mut ver_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("대상 버전"));
        let mut versions = vec!["work".to_string()];
        if let Some(st) = &self.status {
            for v in st.versions.iter().rev().take(10) {
                versions.push(v.id.clone());
            }
        }
        for (ix, v) in versions.into_iter().enumerate() {
            let selected = self.spec_version == v;
            let label = if v == "work" { "작업본(design/)".to_string() } else { v.clone() };
            ver_row = ver_row.child(Button::new(("spec-ver", ix)).xsmall().label(label).selected(selected).on_click(cx.listener(move |this, _, _, cx| {
                this.spec_version = v.clone();
                cx.notify();
            })));
        }
        c3 = c3.child(ver_row).child(
            ui::row()
                .child(Button::new("load-spec").small().primary().label(if self.busy { "생성 중" } else { "구현 계약 뽑기" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.load_spec(cx))))
                .children(self.spec.is_some().then(|| Button::new("export-spec").small().label("폴더에 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_spec(window, cx))))),
        );
        if let Some(spec) = &self.spec {
            let cov = &spec.coverage;
            c3 = c3.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(format!("API 계약 {}/{}", cov.interfaces_with_contract, cov.interfaces_total), cx))
                    .child(chip(format!("엔티티 {}건", cov.entities_total), cx))
                    .child(chip(format!("인수 시나리오 {}건 (RQ {}/{})", cov.scenarios_total, cov.requirements_with_scenarios, cov.requirements_total), cx))
                    .child(chip(format!("설정값 {}건", cov.settings_total), cx)),
            );
            let tabs = ["OpenAPI YAML", "PostgreSQL DDL", "Gherkin", "권한 매트릭스"];
            let tab_row = h_flex().gap_1().children(tabs.iter().enumerate().map(|(ix, label)| {
                Button::new(("spec-tab", ix)).xsmall().label(*label).selected(self.spec_tab == ix).on_click(cx.listener(move |this, _, _, cx| {
                    this.spec_tab = ix;
                    cx.notify();
                }))
            }));
            let preview_text = match self.spec_tab {
                0 => spec.openapi_yaml.clone(),
                1 => spec.ddl_sql.clone(),
                2 => spec.features.iter().map(|f| format!("### {}\n{}", f.path, f.content)).collect::<Vec<_>>().join("\n"),
                _ => feedev_core::design::spec::render_permission_markdown(&spec.permissions),
            };
            let total_lines = preview_text.lines().count();
            let mut lines: Vec<String> = preview_text.lines().take(160).map(str::to_string).collect();
            if total_lines > 160 {
                lines.push(format!("… (+{}줄 더 있음 · [폴더에 내보내기]로 전체 확인)", total_lines - 160));
            }
            let copy_text = preview_text.clone();
            c3 = c3
                .child(h_flex().gap_2().items_center().justify_between().child(tab_row).child(Button::new("spec-copy").xsmall().ghost().label("전체 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    this.notice = Some("선택한 구현 계약 전문을 클립보드에 복사했습니다.".into());
                    cx.notify();
                }))))
                .child(div().id("spec-preview").max_h(px(340.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(lines.into_iter().map(|l| div().text_xs().child(if l.is_empty() { " ".into() } else { l }))));
        }
        page.child(c3)
    }
}
