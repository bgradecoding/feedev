//! 구현 · 추적 화면(Phase 2 & 3):
//!   1. 설계 시맨틱 Diff & Spec-to-Task 구현 태스크 DAG 생성·관리
//!   2. 로컬 코드 저장소(`code`) 대상 AI 구현 → 자동 검증 → 실패 시 재시도 파이프라인
//!   3. 설계 ↔ 코드 ↔ 테스트 양방향 추적성 · Spec Drift 감지 · 고객 인계 시험 결과서 내보내기

use std::{path::PathBuf, time::Duration};

use feedev_core::{
    CreateTestRun, DiffAndTasksResponse, GenerateTasksRequest, ImplTaskRecord, ProjectDetail, RunTraceRequest, TestRunRecord, UpdateImplTask,
    design::trace::{self, TestRunSummary, TraceReport},
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::{
    agents::{self, Detected},
    client::Api,
    code_runner,
    local_settings::{self, SecretStore},
    ui::{self, chip, error_banner, field, note},
};

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

pub struct DevelopView {
    api: Api,
    slug: String,
    design_versions: Vec<String>,
    from_ver: Entity<InputState>,
    to_ver: Entity<InputState>,
    diff_preview: Option<DiffAndTasksResponse>,
    tasks: Vec<ImplTaskRecord>,
    task_filter: Option<&'static str>,
    test_runs: Vec<TestRunRecord>,
    expanded_run: Option<String>,
    // 로컬 코드 저장소 + 코딩 파이프라인
    code_folder: Option<PathBuf>,
    found: Vec<(&'static str, Detected)>,
    agent: Option<&'static str>,
    verify_cmd: Entity<InputState>,
    max_retries: usize,
    pipeline_log: String,
    // 양방향 추적성 + Drift
    trace_report: Option<TraceReport>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl DevelopView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved_code = local_settings::load().code_workspace_for(&api.server, &project.summary.slug);
        let this = Self {
            api,
            slug: project.summary.slug,
            design_versions: vec!["work".into()],
            from_ver: cx.new(|cx| InputState::new(window, cx).placeholder("기준 버전(비우면 전체 신규)")),
            to_ver: cx.new(|cx| InputState::new(window, cx).placeholder("대상 버전(비우면 작업본)").default_value("work")),
            diff_preview: None,
            tasks: Vec::new(),
            task_filter: None,
            test_runs: Vec::new(),
            expanded_run: None,
            code_folder: saved_code,
            found: Vec::new(),
            agent: None,
            verify_cmd: cx.new(|cx| InputState::new(window, cx).placeholder("예: npm test · cargo test · pytest").default_value("npm test")),
            max_retries: 1,
            pipeline_log: String::new(),
            trace_report: None,
            busy: false,
            error: None,
            notice: None,
        };
        this.load(cx);
        this.scan_agents(cx);
        this
    }

    fn load(&self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(
            cx,
            move || Ok((api.list_tasks(&slug).unwrap_or_default(), api.list_test_runs(&slug).unwrap_or_default(), api.design_status(&slug).ok())),
            |this, res, _| {
                if let Ok((tasks, runs, status)) = res {
                    this.tasks = tasks;
                    this.test_runs = runs;
                    if let Some(st) = status {
                        let mut vers = Vec::new();
                        if st.has_design {
                            vers.push("work".into());
                        }
                        for v in st.versions.iter().rev().take(10) {
                            vers.push(v.id.clone());
                        }
                        if !vers.is_empty() {
                            this.design_versions = vers;
                        }
                    }
                }
            },
        );
    }

    fn scan_agents(&self, cx: &mut Context<Self>) {
        ui::run(
            cx,
            || {
                let settings = local_settings::load();
                let dirs = agents::search_dirs();
                let found: Vec<(&'static str, Detected)> = agents::AGENTS.iter().map(|def| (def.id, agents::detect(def, &settings.agent(def.id), &dirs))).collect();
                Ok((found, settings.default_agent))
            },
            |this, res, _| {
                if let Ok((found, default)) = res {
                    let usable = |id: &str| found.iter().any(|(a, d)| *a == id && d.path.is_some() && d.problem.is_empty());
                    this.agent = found.iter().map(|(id, _)| *id).find(|id| *id == default && usable(id)).or_else(|| found.iter().map(|(id, _)| *id).find(|id| usable(id)));
                    this.found = found;
                }
            },
        );
    }

    fn pick_code_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("개발 코드 폴더로".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut settings = local_settings::load();
                settings.set_code_workspace(&this.api.server, &this.slug, Some(path.to_string_lossy().into_owned()));
                let _ = local_settings::save(&settings);
                this.code_folder = Some(path.clone());
                this.notice = Some(format!("로컬 코드 저장소를 연결했습니다: {}", path.display()));
                cx.notify();
            });
        })
        .detach();
    }

    fn preview_diff(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let from = self.from_ver.read(cx).value().trim().to_string();
        let to = self.to_ver.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.design_diff(&slug, &from, &to), |this, res, _| {
            this.busy = false;
            match res {
                Ok(d) => {
                    this.notice = Some(format!("Diff 완료: 추가 {} · 수정 {} · 삭제 {} → 예상 태스크 {}건", d.diff.added, d.diff.modified, d.diff.removed, d.tasks.len()));
                    this.diff_preview = Some(d);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn generate_tasks(&mut self, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = GenerateTasksRequest {
            from_version: self.from_ver.read(cx).value().trim().to_string(),
            to_version: self.to_ver.read(cx).value().trim().to_string(),
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.generate_tasks(&slug, &body), |this, res, cx| {
            this.busy = false;
            match res {
                Ok(created) => {
                    this.notice = Some(format!("구현 태스크 DAG {}건을 생성해 DB 에 저장했습니다.", created.len()));
                    this.load(cx);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn set_task_status(&mut self, id: String, status: &'static str, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        ui::run(cx, move || api.update_task(&slug, &id, &UpdateImplTask { status: Some(status.into()), ..Default::default() }), |this, res, cx| match res {
            Ok(_) => this.load(cx),
            Err(err) => this.error = Some(err),
        });
    }

    fn run_verify_only(&mut self, cx: &mut Context<Self>) {
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("먼저 [로컬 코드 폴더 고르기]로 코드 저장소를 지정하십시오".into());
            return cx.notify();
        };
        let cmd = self.verify_cmd.read(cx).value().trim().to_string();
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        ui::run(
            cx,
            move || {
                let outcome = code_runner::run_verify_command(&code_root, &cmd, Duration::from_secs(300));
                let _ = api.create_test_run(
                    &slug,
                    &CreateTestRun {
                        task_id: None,
                        command: cmd,
                        passed: outcome.passed,
                        exit_code: outcome.exit_code,
                        duration_ms: outcome.duration_ms,
                        summary: outcome.summary.clone(),
                        linked_refs: vec![],
                        output_tail: outcome.output_tail.clone(),
                    },
                );
                Ok(outcome)
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok(out) => {
                        this.pipeline_log = out.output_tail;
                        this.notice = Some(out.summary);
                        this.load(cx);
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn run_task_ai(&mut self, task: ImplTaskRecord, cx: &mut Context<Self>) {
        let Some(code_root) = self.code_folder.clone().filter(|p| p.is_dir()) else {
            self.error = Some("먼저 [로컬 코드 폴더 고르기]로 개발 코드 저장소를 지정하십시오".into());
            return cx.notify();
        };
        let Some(agent_id) = self.agent else {
            self.error = Some("실행할 코드 에이전트를 찾지 못했습니다".into());
            return cx.notify();
        };
        let Some(program) = self.found.iter().find(|(id, _)| *id == agent_id).and_then(|(_, d)| d.path.clone()) else {
            self.error = Some("선택한 에이전트 실행 파일이 없습니다".into());
            return cx.notify();
        };
        let settings = local_settings::load();
        let agent_cfg = settings.agent(agent_id);
        let conn = settings.connection(&agent_cfg.llm).cloned();
        let key = match &conn {
            Some(c) => match local_settings::key_for(&SecretStore::current(), c) {
                Ok((k, _)) => k,
                Err(err) => {
                    self.error = Some(err);
                    return cx.notify();
                }
            },
            None => String::new(),
        };
        let verify_cmd = self.verify_cmd.read(cx).value().trim().to_string();
        let retries = self.max_retries;
        let (api, slug) = (self.api.clone(), self.slug.clone());
        self.busy = true;
        self.error = None;
        self.notice = Some(format!("{} AI 구현·검증 파이프라인 실행 중…", task.task_key));
        ui::run(
            cx,
            move || {
                let _ = api.update_task(&slug, &task.id, &UpdateImplTask { status: Some("running".into()), ..Default::default() });
                let llm_ref = conn.as_ref().map(|c| (c, key.as_str()));
                let outcome = match code_runner::run_task_pipeline(&code_root, &task, agent_id, &program, &agent_cfg, llm_ref, &verify_cmd, retries) {
                    Ok(out) => out,
                    Err(err) => {
                        let _ = api.update_task(
                            &slug,
                            &task.id,
                            &UpdateImplTask {
                                status: Some("blocked".into()),
                                note: Some(format!("실행 오류: {}", err.chars().take(300).collect::<String>())),
                                ..Default::default()
                            },
                        );
                        return Err(err);
                    }
                };
                if let Some(v) = &outcome.verify {
                    let _ = api.create_test_run(
                        &slug,
                        &CreateTestRun {
                            task_id: Some(task.id.clone()),
                            command: verify_cmd,
                            passed: v.passed,
                            exit_code: v.exit_code,
                            duration_ms: v.duration_ms,
                            summary: v.summary.clone(),
                            linked_refs: task.refs.clone(),
                            output_tail: v.output_tail.clone(),
                        },
                    );
                }
                let next_status = if outcome.passed { "review" } else { "blocked" };
                let _ = api.update_task(
                    &slug,
                    &task.id,
                    &UpdateImplTask {
                        status: Some(next_status.into()),
                        branch: (!outcome.branch.is_empty()).then_some(outcome.branch.clone()),
                        note: Some(format!("시도 {}회 · {}", outcome.attempts, if outcome.passed { "검증 통과" } else { "검증 실패" })),
                        ..Default::default()
                    },
                );
                Ok((task.task_key, outcome))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok((key, out)) => {
                        this.pipeline_log = out.agent_log;
                        this.notice = Some(format!("{key} 완료 (시도 {}회 · {})", out.attempts, if out.passed { "검증 통과 — 리뷰 대기" } else { "검증 실패" }));
                        this.load(cx);
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }

    fn run_trace(&mut self, use_local_code: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let ver = self.to_ver.read(cx).value().trim().to_string();
        let local_code = self.code_folder.clone();
        self.busy = true;
        self.error = None;
        if use_local_code {
            let Some(code_root) = local_code.filter(|p| p.is_dir()) else {
                self.busy = false;
                self.error = Some("로컬 코드 폴더를 먼저 고르십시오".into());
                return cx.notify();
            };
            ui::run(
                cx,
                move || {
                    let version = if ver.is_empty() { "work".to_string() } else { ver };
                    let model_val = api.internal_model_json(&slug, &version)?;
                    let runs: Vec<TestRunSummary> = api
                        .list_test_runs(&slug)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| TestRunSummary { id: r.id, command: r.command, passed: r.passed, summary: r.summary, linked_refs: r.linked_refs, created_at: r.created_at })
                        .collect();
                    let latest_as_is = api.list_analysis(&slug).ok().and_then(|mut reps| if reps.is_empty() { None } else { Some(reps.remove(0).as_is) });
                    Ok(trace::analyze_code_trace_with_asis(&model_val, &code_root, &runs, latest_as_is.as_ref()))
                },
                |this, res, _| {
                    this.busy = false;
                    match res {
                        Ok(rep) => {
                            let parity_txt = rep.as_is_parity.as_ref().map(|p| format!(" · AS-IS 동등성 {}%", p.parity_pct)).unwrap_or_default();
                            this.notice = Some(format!("추적 완료: 검증률 {}% ({}/{}) · Drift {}건{parity_txt}", rep.coverage_pct, rep.verified_count, rep.requirements_total, rep.drifts.len()));
                            this.trace_report = Some(rep);
                        }
                        Err(err) => this.error = Some(err),
                    }
                },
            );
            return;
        }
        ui::run(cx, move || api.run_trace(&slug, &RunTraceRequest { version: ver, repo_id: String::new() }), |this, res, _| {
            this.busy = false;
            match res {
                Ok(rep) => {
                    let parity_txt = rep.as_is_parity.as_ref().map(|p| format!(" · AS-IS 동등성 {}%", p.parity_pct)).unwrap_or_default();
                    this.notice = Some(format!("추적 완료: 검증률 {}% ({}/{}) · Drift {}건{parity_txt}", rep.coverage_pct, rep.verified_count, rep.requirements_total, rep.drifts.len()));
                    this.trace_report = Some(rep);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_handover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rep) = self.trace_report.clone() else { return };
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let suggested = format!("{}-handover-trace.md", self.slug);
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(out_path))) = picked.await else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                match std::fs::write(&out_path, &rep.handover_markdown) {
                    Ok(()) => this.notice = Some(format!("시험 결과서 · E2E 추적표를 저장했습니다: {}", out_path.display())),
                    Err(err) => this.error = Some(format!("저장 실패: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for DevelopView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut page = ui::page("develop", "구현 · 추적 (태스크 DAG · AI 코딩 · 양방향 추적 · Drift)", cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }

        // 카드 1: 시맨틱 Diff → 구현 태스크 DAG
        let mut quick_ver = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("대상 버전 빠른 선택"));
        for (ix, v) in self.design_versions.iter().enumerate() {
            let v_clone = v.clone();
            let label = if v == "work" { "작업본(work)".to_string() } else { v.clone() };
            quick_ver = quick_ver.child(Button::new(("dev-to-ver", ix)).xsmall().ghost().label(label).on_click(cx.listener(move |this, _, window, cx| {
                this.to_ver.update(cx, |s, cx| s.set_value(v_clone.clone(), window, cx));
                cx.notify();
            })));
        }
        let mut c1 = card("1. 설계 시맨틱 Diff → 구현 태스크 DAG", cx)
            .child(quick_ver)
            .child(h_flex().gap_3().items_end().child(div().w(px(180.)).child(field("기준 버전(from)", Input::new(&self.from_ver), cx))).child(div().w(px(180.)).child(field("대상 버전(to)", Input::new(&self.to_ver), cx))))
            .child(
                ui::row()
                    .child(Button::new("diff-preview").small().label("시맨틱 Diff 미리보기").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.preview_diff(cx))))
                    .child(Button::new("gen-tasks").small().primary().label("구현 태스크 DAG 생성·저장").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate_tasks(cx)))),
            );
        if let Some(dp) = &self.diff_preview {
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .child(chip(format!("추가 {}", dp.diff.added), cx))
                    .child(chip(format!("수정 {}", dp.diff.modified), cx))
                    .child(chip(format!("삭제 {}", dp.diff.removed), cx))
                    .child(chip(format!("태스크 {}건", dp.tasks.len()), cx)),
            );
            for e in dp.diff.entries.iter().take(12) {
                c1 = c1.child(div().text_xs().child(format!("· [{}] {} {} — {}", e.change, e.id, e.label, e.summary)));
            }
        }
        page = page.child(c1);

        // 카드 2: 코드 저장소 · AI 구현 파이프라인
        let mut c2 = card("2. 코드 저장소 · AI 구현·검증 파이프라인", cx);
        let code_label = self.code_folder.as_ref().map(|p| format!("로컬 코드 폴더: {}", p.display())).unwrap_or_else(|| "로컬 코드 폴더가 아직 연결되지 않았습니다.".into());
        c2 = c2
            .child(div().text_sm().text_color(muted).child(code_label))
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .flex_wrap()
                    .child(Button::new("pick-code").small().label("로컬 코드 폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_code_folder(window, cx))))
                    .child(div().w(px(280.)).child(field("검증 명령(테스트/빌드)", Input::new(&self.verify_cmd), cx)))
                    .child(Button::new("run-verify-only").small().ghost().label("검증 명령만 실행").disabled(self.busy || self.code_folder.is_none()).on_click(cx.listener(|this, _, _, cx| this.run_verify_only(cx)))),
            );
        let usable_agents: Vec<&'static str> = self.found.iter().filter(|(_, d)| d.path.is_some() && d.problem.is_empty()).map(|(id, _)| *id).collect();
        if usable_agents.is_empty() {
            c2 = c2.child(note("사용 가능한 코딩 에이전트가 감지되지 않았습니다([에이전트 설정]에서 설치 확인). [지시문 복사]로 외부 도구에 전달할 수 있습니다.", cx));
        } else {
            let mut agent_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("코딩 에이전트"));
            for (ix, aid) in usable_agents.iter().enumerate() {
                let id_copy = *aid;
                let label = agents::agent(id_copy).map(|d| d.label).unwrap_or(id_copy);
                agent_row = agent_row.child(Button::new(("dev-agent", ix)).xsmall().label(label).selected(self.agent == Some(id_copy)).on_click(cx.listener(move |this, _, _, cx| {
                    this.agent = Some(id_copy);
                    cx.notify();
                })));
            }
            c2 = c2.child(agent_row);
        }
        let mut retry_row = h_flex().gap_1().items_center().child(div().text_xs().text_color(muted).child("실패 시 자동 재시도"));
        for n in [0usize, 1, 2] {
            retry_row = retry_row.child(Button::new(("retry", n)).xsmall().label(format!("{n}회")).selected(self.max_retries == n).on_click(cx.listener(move |this, _, _, cx| {
                this.max_retries = n;
                cx.notify();
            })));
        }
        c2 = c2.child(retry_row);
        if self.code_folder.is_none() {
            c2 = c2.child(note("로컬 코드 폴더를 고르면 [AI 구현+검증]과 [검증 명령만 실행] 버튼이 활성화됩니다.", cx));
        }

        if self.tasks.is_empty() {
            c2 = c2.child(note("아직 생성된 구현 태스크가 없습니다. 위에서 [구현 태스크 DAG 생성·저장]을 누르십시오.", cx));
        } else {
            let mut filter_row = h_flex().gap_1().flex_wrap().items_center().child(
                Button::new("tf-all").xsmall().label(format!("전체 {}", self.tasks.len())).selected(self.task_filter.is_none()).on_click(cx.listener(|this, _, _, cx| {
                    this.task_filter = None;
                    cx.notify();
                })),
            );
            for (fi, st) in ["todo", "running", "review", "done", "blocked"].into_iter().enumerate() {
                let cnt = self.tasks.iter().filter(|t| t.status == st).count();
                if cnt == 0 && self.task_filter != Some(st) {
                    continue;
                }
                filter_row = filter_row.child(Button::new(("tf", fi)).xsmall().label(format!("{st} {cnt}")).selected(self.task_filter == Some(st)).on_click(cx.listener(move |this, _, _, cx| {
                    this.task_filter = if this.task_filter == Some(st) { None } else { Some(st) };
                    cx.notify();
                })));
            }
            c2 = c2.child(filter_row);
            let done_keys: std::collections::HashSet<&str> = self.tasks.iter().filter(|t| t.status == "done" || t.status == "review").map(|t| t.task_key.as_str()).collect();
            for (ix, t) in self.tasks.iter().filter(|t| self.task_filter.is_none_or(|st| t.status == st)).take(40).enumerate() {
                let task_clone = t.clone();
                let id_done = t.id.clone();
                let id_reset = t.id.clone();
                let prompt = code_runner::task_coding_prompt(t, None);
                let unmet: Vec<&str> = t.depends_on.iter().filter(|d| !done_keys.contains(d.as_str())).map(String::as_str).collect();
                let deps = if t.depends_on.is_empty() {
                    String::new()
                } else if unmet.is_empty() {
                    format!(" · 선행 완료({})", t.depends_on.join(", "))
                } else {
                    format!(" · 선행 대기({})", unmet.join(", "))
                };
                c2 = c2.child(
                    v_flex()
                        .gap_1()
                        .py_2()
                        .border_t_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_wrap()
                                .child(chip(t.task_key.clone(), cx))
                                .child(chip(t.layer.clone(), cx))
                                .child(chip(t.status.clone(), cx))
                                .child(div().flex_1().min_w_0().text_sm().font_semibold().child(t.title.clone()))
                                .child(Button::new(("run-task", ix)).xsmall().primary().label("AI 구현+검증").disabled(self.busy || self.code_folder.is_none() || self.agent.is_none()).on_click(cx.listener(move |this, _, _, cx| this.run_task_ai(task_clone.clone(), cx))))
                                .child(Button::new(("copy-task", ix)).xsmall().ghost().label("지시문 복사").on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(prompt.clone()));
                                    this.notice = Some("태스크 구현 지시문을 복사했습니다.".into());
                                    cx.notify();
                                })))
                                .child(Button::new(("done-task", ix)).xsmall().ghost().label("완료 표시").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.set_task_status(id_done.clone(), "done", cx))))
                                .children((t.status != "todo").then(|| Button::new(("reset-task", ix)).xsmall().ghost().label("대기 복원").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.set_task_status(id_reset.clone(), "todo", cx))))),
                        )
                        .children((!t.description.is_empty()).then(|| div().text_xs().child(t.description.clone())))
                        .child(div().text_xs().text_color(muted).child(format!("설계 번호: {}{deps}", t.refs.join(", "))))
                        .children((!t.note.is_empty() || !t.branch.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("가지: {} · {}", t.branch, t.note)))),
                );
            }
        }
        if !self.pipeline_log.is_empty() {
            let all_lines: Vec<&str> = self.pipeline_log.lines().collect();
            let start = all_lines.len().saturating_sub(80);
            let tail: Vec<String> = all_lines[start..].iter().map(|s| (*s).to_string()).collect();
            c2 = c2.child(div().id("code-log").max_h(px(220.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).children(tail.into_iter().map(|l| div().text_xs().child(l))));
        }
        page = page.child(c2);

        // 카드 3: 양방향 추적성 · Spec Drift · 시험 결과서
        let mut c3 = card("3. 설계 ↔ 코드 ↔ 테스트 양방향 추적 · Drift 감지 · 인계 리포트", cx).child(
            ui::row()
                .flex_wrap()
                .child(Button::new("trace-local").small().primary().label("로컬 코드 추적·Drift 검사").disabled(self.busy || self.code_folder.is_none()).on_click(cx.listener(|this, _, _, cx| this.run_trace(true, cx))))
                .child(Button::new("trace-server").small().label("서버 코드 저장소 추적").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_trace(false, cx))))
                .children(self.trace_report.is_some().then(|| Button::new("export-handover").small().ghost().label("시험 결과서·추적표 저장(.md)").on_click(cx.listener(|this, _, window, cx| this.export_handover(window, cx))))),
        );
        if let Some(rep) = &self.trace_report {
            let mut summary_chips = h_flex()
                .gap_2()
                .flex_wrap()
                .child(chip(format!("요구사항 {}건", rep.requirements_total), cx))
                .child(chip(format!("구현 {}건", rep.implemented_count), cx))
                .child(chip(format!("테스트 검증 {}건 ({}%)", rep.verified_count, rep.coverage_pct), cx))
                .child(chip(format!("Drift {}건", rep.drifts.len()), cx));
            if let Some(p) = &rep.as_is_parity {
                summary_chips = summary_chips.child(chip(format!("AS-IS→TO-BE 동등성 {}%", p.parity_pct), cx));
            }
            c3 = c3.child(summary_chips);
            if let Some(p) = &rep.as_is_parity {
                let mut parity_box = v_flex()
                    .gap_1()
                    .p_3()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .child(div().text_xs().font_semibold().child(format!("기존 코드(AS-IS) → 리빌드(TO-BE) 동등성 검증 ({}%)", p.parity_pct)))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(chip(format!("AS-IS API 설계 {}/{}", p.endpoints_in_design, p.endpoints_total), cx))
                            .child(chip(format!("AS-IS API 신규 구현 {}/{}", p.endpoints_in_new_code, p.endpoints_total), cx))
                            .child(chip(format!("AS-IS 테이블 설계 {}/{}", p.entities_in_design, p.entities_total), cx))
                            .child(chip(format!("AS-IS 테이블 신규 구현 {}/{}", p.entities_in_new_code, p.entities_total), cx)),
                    );
                if !p.missing_endpoints_in_design.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(cx.theme().danger).child(format!("설계에 누락된 AS-IS API ({}건): {}", p.missing_endpoints_in_design.len(), p.missing_endpoints_in_design.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_endpoints_in_new_code.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(muted).child(format!("신규 코드 미구현 AS-IS API ({}건): {}", p.missing_endpoints_in_new_code.len(), p.missing_endpoints_in_new_code.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_entities_in_design.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(cx.theme().danger).child(format!("설계에 누락된 AS-IS 테이블 ({}건): {}", p.missing_entities_in_design.len(), p.missing_entities_in_design.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                if !p.missing_entities_in_new_code.is_empty() {
                    parity_box = parity_box.child(div().text_xs().text_color(muted).child(format!("신규 코드 미구현 AS-IS 테이블 ({}건): {}", p.missing_entities_in_new_code.len(), p.missing_entities_in_new_code.iter().take(8).cloned().collect::<Vec<_>>().join(", "))));
                }
                c3 = c3.child(parity_box);
            }
            for r in rep.rows.iter().take(20) {
                c3 = c3.child(div().text_xs().child(format!("· [{}] {} {} — 코드 {}개 · 테스트 {}개", r.status, r.requirement_id, r.requirement_text, r.code_files.len(), r.test_files.len())));
            }
            if !rep.drifts.is_empty() {
                c3 = c3.child(div().pt_2().text_xs().font_semibold().text_color(cx.theme().danger).child(format!("설계-코드 불일치(Drift) {}건", rep.drifts.len())));
                for d in rep.drifts.iter().take(20) {
                    c3 = c3.child(div().text_xs().text_color(cx.theme().danger).child(format!("· [{}] {} ({}) — {}", d.severity, d.target, d.kind, d.detail)));
                }
            }
            if !rep.reverse_sync_prompt.is_empty() {
                let p = rep.reverse_sync_prompt.clone();
                c3 = c3.child(ui::row().child(Button::new("copy-reverse-sync").xsmall().label("Shadow API 설계 역동기화 지시문 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(p.clone()));
                    this.notice = Some("역동기화 지시문을 복사했습니다. [설계 작업]에서 실행해 model.json 에 반영하십시오.".into());
                    cx.notify();
                }))));
            }
        }
        if !self.test_runs.is_empty() {
            c3 = c3.child(div().pt_2().text_xs().font_semibold().child(format!("최근 자동화 시험 기록 {}건", self.test_runs.len())));
            for (ix, tr) in self.test_runs.iter().take(8).enumerate() {
                let is_open = self.expanded_run.as_deref() == Some(tr.id.as_str());
                let tid = tr.id.clone();
                let mut item = v_flex().gap_1().child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().text_xs().text_color(muted).child(format!("· [{}] {} — {} ({})", if tr.passed { "통과" } else { "실패" }, tr.command, tr.summary, tr.created_at.get(..16).unwrap_or(&tr.created_at))))
                        .children((!tr.output_tail.is_empty()).then(|| {
                            Button::new(("run-tail", ix)).xsmall().ghost().label(if is_open { "로그 접기" } else { "로그 보기" }).on_click(cx.listener(move |this, _, _, cx| {
                                this.expanded_run = if is_open { None } else { Some(tid.clone()) };
                                cx.notify();
                            }))
                        })),
                );
                if is_open {
                    item = item.child(div().p_2().rounded(px(4.)).border_1().border_color(border).children(tr.output_tail.lines().take(40).map(|l| div().text_xs().child(l.to_string()))));
                }
                c3 = c3.child(item);
            }
        }
        page.child(c3)
    }
}
