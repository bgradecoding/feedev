//! 인프라(IaC 생성 · 보안/Drift 감사) 화면과 개발환경(Devcontainer · Compose · 시드 · 런타임 점검) 화면.

use std::time::Duration;

use feedev_core::{
    DesignStatus, ProjectDetail,
    design::{
        devenv::{self, DevEnvBundle, RuntimeTool},
        infra::{self, DEFAULT_LOCAL_AWS_ENDPOINT, InfraBundle, LocalAwsActionRequest, LocalAwsInspectorSnapshot, LocalAwsStatus, LocalAwsTestEventRequest},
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
    client::Api,
    code_runner, local_settings,
    ui::{self, chip, error_banner, field, note},
};

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

// ---- 인프라(IaC · 로컬 AWS 에뮬레이터) 화면 ------------------------------------

pub struct InfraView {
    api: Api,
    slug: String,
    can_work: bool,
    status: Option<DesignStatus>,
    version: String,
    bundle: Option<InfraBundle>,
    tab: usize,
    // 로컬 AWS 에뮬레이터(LocalStack · 내장 에뮬레이터)
    aws_tools: Vec<RuntimeTool>,
    endpoint: Entity<InputState>,
    use_builtin: bool,
    local_aws_status: Option<LocalAwsStatus>,
    inspector: Option<LocalAwsInspectorSnapshot>,
    local_tab: usize,
    docker_log: String,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl InfraView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let can_work = feedev_core::has(&project.permissions, perm::DESIGN_WORK);
        #[cfg(debug_assertions)]
        let default_ep = std::env::var("FEEDEV_DEV_AWS_ENDPOINT").unwrap_or_else(|_| DEFAULT_LOCAL_AWS_ENDPOINT.into());
        #[cfg(not(debug_assertions))]
        let default_ep = DEFAULT_LOCAL_AWS_ENDPOINT.to_string();
        let endpoint = cx.new(|cx| InputState::new(window, cx).placeholder("http://127.0.0.1:4566").default_value(default_ep));
        let this = Self {
            api,
            slug: project.summary.slug,
            can_work,
            status: None,
            version: "work".into(),
            bundle: None,
            tab: 0,
            aws_tools: Vec::new(),
            endpoint,
            use_builtin: true,
            local_aws_status: None,
            inspector: None,
            local_tab: 0,
            docker_log: String::new(),
            busy: false,
            error: None,
            notice: None,
        };
        let (api2, slug2) = (this.api.clone(), this.slug.clone());
        let ep2 = this.endpoint.read(cx).value().trim().to_string();
        ui::run(
            cx,
            move || {
                let st = api2.design_status(&slug2).ok();
                let ver = match &st {
                    Some(s) if !s.has_design => s.versions.last().map(|v| v.id.clone()).unwrap_or_else(|| "work".into()),
                    _ => "work".into(),
                };
                let bundle = api2.version_infra(&slug2, &ver).ok();
                let aws_status = api2.local_aws_status(&slug2, &ver, &ep2).ok();
                let insp = aws_status.as_ref().filter(|s| s.running).and_then(|_| api2.local_aws_inspect(&slug2, &ver, &ep2).ok());
                let tools = infra::detect_local_aws_tools();
                Ok((st, ver, bundle, aws_status, insp, tools))
            },
            |this, res, cx| {
                if let Ok((st, ver, bundle, aws_status, insp, tools)) = res {
                    this.status = st;
                    this.version = ver;
                    this.bundle = bundle;
                    this.local_aws_status = aws_status;
                    this.inspector = insp;
                    this.aws_tools = tools;
                    #[cfg(debug_assertions)]
                    if std::env::var("FEEDEV_DEV_INFRA").as_deref() == Ok("apply") && this.can_work {
                        eprintln!("[dev] 로컬 AWS 자동 프로비저닝 시작: {}", this.endpoint.read(cx).value());
                        this.apply_local_aws(cx);
                    }
                    let _ = cx;
                }
            },
        );
        this
    }

    fn current_endpoint(&self, cx: &App) -> String {
        let ep = self.endpoint.read(cx).value().trim().to_string();
        if ep.is_empty() { DEFAULT_LOCAL_AWS_ENDPOINT.into() } else { ep }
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
                Ok((b, st))
            },
            |this, res, _| {
                this.busy = false;
                match res {
                    Ok((b, st)) => {
                        this.notice = Some(format!("{} · {}", b.audit.summary, b.local_aws.summary));
                        this.tab = 0;
                        this.local_tab = 0;
                        this.bundle = Some(b);
                        if st.is_some() {
                            this.local_aws_status = st;
                        }
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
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
                        this.notice = Some(st.summary.clone());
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
        let (api, slug, ver, ep) = (self.api.clone(), self.slug.clone(), self.version.clone(), self.current_endpoint(cx));
        let body = LocalAwsActionRequest {
            version: ver.clone(),
            endpoint: ep.clone(),
            use_builtin_emulator: self.use_builtin,
            stop_emulator: false,
        };
        self.busy = true;
        self.error = None;
        self.notice = Some("로컬 AWS 에뮬레이터에 백엔드 인프라를 프로비저닝하고 스모크 검증하는 중…".into());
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
                        this.notice = Some(st.summary.clone());
                        this.local_aws_status = Some(st);
                        this.inspector = insp;
                        #[cfg(debug_assertions)]
                        if std::env::var("FEEDEV_DEV_INFRA").as_deref() == Ok("apply") {
                            this.fire_test_event("all", cx);
                        }
                        let _ = cx;
                    }
                    Err(err) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[dev] 로컬 AWS 적용 실패: {err}");
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn fire_test_event(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = LocalAwsTestEventRequest {
            version: self.version.clone(),
            endpoint: self.current_endpoint(cx),
            kind: kind.into(),
            payload: format!("FEEDEV 데스크톱 라이브 테스트 ({kind})"),
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.local_aws_test_event(&slug, &body), move |this, res, _| {
            this.busy = false;
            match res {
                Ok(snap) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[dev] 로컬 AWS 테스트 이벤트 완료 ({kind}): {}", snap.summary);
                    this.notice = Some(format!("테스트 이벤트 발행 완료 — {}", snap.summary));
                    this.inspector = Some(snap);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn destroy_local_aws(&mut self, stop_emulator: bool, cx: &mut Context<Self>) {
        let (api, slug) = (self.api.clone(), self.slug.clone());
        let body = LocalAwsActionRequest {
            version: self.version.clone(),
            endpoint: self.current_endpoint(cx),
            use_builtin_emulator: false,
            stop_emulator,
        };
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.local_aws_destroy(&slug, &body), |this, res, _| {
            this.busy = false;
            match res {
                Ok(st) => {
                    this.notice = Some(st.summary.clone());
                    this.local_aws_status = Some(st);
                    this.inspector = None;
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export_files(&mut self, include_prod: bool, include_local: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else { return };
        let prompt = if include_prod && include_local {
            "인프라(IaC + 로컬 AWS) 파일을 쓸 폴더"
        } else if include_local {
            "로컬 AWS 에뮬레이터 파일을 쓸 폴더"
        } else {
            "IaC 파일을 쓸 폴더"
        };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut files = Vec::new();
                if include_prod {
                    files.extend(bundle.files.clone());
                }
                if include_local {
                    files.extend(bundle.local_aws.files.clone());
                }
                match code_runner::write_spec_files(&folder, &files) {
                    Ok(n) => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            for f in &files {
                                if f.path.ends_with(".sh") {
                                    let _ = std::fs::set_permissions(folder.join(&f.path), std::fs::Permissions::from_mode(0o755));
                                }
                            }
                        }
                        this.notice = Some(format!("인프라 파일 {n}개를 {} 에 내보냈습니다.", folder.display()));
                    }
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_docker_localstack(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else {
            self.error = Some("먼저 [IaC 생성 및 보안 감사]를 실행하십시오".into());
            return cx.notify();
        };
        let target_dir = local_settings::load()
            .code_workspace_for(&self.api.server, &self.slug)
            .or_else(|| self.api.is_local().then(|| self.status.as_ref().and_then(|s| s.folder.as_ref()).map(std::path::PathBuf::from)).flatten())
            .unwrap_or_else(|| crate::local_server::app_dir().join("local-aws").join(&self.slug));
        self.busy = true;
        self.error = None;
        self.notice = Some(if up { "Docker LocalStack 컨테이너를 기동하는 중…" } else { "Docker LocalStack 컨테이너를 중지하는 중…" }.into());
        ui::run(
            cx,
            move || {
                code_runner::write_spec_files(&target_dir, &bundle.local_aws.files)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    for f in &bundle.local_aws.files {
                        if f.path.ends_with(".sh") {
                            let _ = std::fs::set_permissions(target_dir.join(&f.path), std::fs::Permissions::from_mode(0o755));
                        }
                    }
                }
                let cmd = if up {
                    "docker compose -f infra/local-aws/docker-compose.local-aws.yml up -d"
                } else {
                    "docker compose -f infra/local-aws/docker-compose.local-aws.yml down -v"
                };
                Ok(code_runner::run_verify_command(&target_dir, cmd, Duration::from_secs(180)))
            },
            |this, res, cx| {
                this.busy = false;
                match res {
                    Ok(out) => {
                        this.docker_log = out.output_tail;
                        if out.passed {
                            this.notice = Some(out.summary);
                            this.refresh_local_aws(cx);
                        } else {
                            this.error = Some(out.summary);
                        }
                    }
                    Err(err) => this.error = Some(err),
                }
            },
        );
    }
}

impl Render for InfraView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut page = ui::page("infra", "인프라 (IaC 생성 · 로컬 AWS 에뮬레이터 · 보안 감사)", cx)
            .child(note("설계 원본(model.json)에서 운영용 Terraform·Kubernetes·Docker 구성을 생성하고, LocalStack 또는 FEEDEV 내장 AWS 에뮬레이터로 백엔드 인프라(S3·SQS·SNS·Secrets·SSM·KMS·Logs·Events·SES·DynamoDB·ECR)를 로컬에서 바로 구축·검증합니다.", cx));
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }

        let mut versions = vec!["work".to_string()];
        if let Some(st) = &self.status {
            for v in st.versions.iter().rev().take(10) {
                versions.push(v.id.clone());
            }
        }
        let ver_row = h_flex().gap_1().flex_wrap().items_center().child(div().text_xs().text_color(muted).child("설계 기준")).children(versions.into_iter().enumerate().map(|(ix, v)| {
            let sel = self.version == v;
            let label = if v == "work" { "작업본".to_string() } else { v.clone() };
            Button::new(("infra-ver", ix)).xsmall().label(label).selected(sel).on_click(cx.listener(move |this, _, _, cx| {
                this.version = v.clone();
                cx.notify();
            }))
        }));

        // ---- 카드 1: 운영 IaC 생성 · 보안 감사 ------------------------------------
        let mut c1 = card("1. 운영 IaC 생성 · 보안/Drift 감사 (Terraform · Kubernetes · Docker)", cx).child(ver_row).child(
            ui::row()
                .flex_wrap()
                .child(Button::new("infra-gen").small().primary().label(if self.busy { "생성 중" } else { "IaC 생성 및 보안 감사" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate(cx))))
                .children(self.bundle.is_some().then(|| Button::new("infra-export-all").small().label("전체 내보내기 (IaC + 로컬 AWS)").on_click(cx.listener(|this, _, window, cx| this.export_files(true, true, window, cx)))))
                .children(self.bundle.is_some().then(|| Button::new("infra-export").small().ghost().label("운영 IaC만 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_files(true, false, window, cx))))),
        );
        if let Some(b) = &self.bundle {
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(if b.audit.passed { "감사 통과" } else { "보안 차단 (P0)" }, cx))
                    .child(chip(format!("클라우드 {}", b.spec.cloud), cx))
                    .child(chip(format!("리전 {}", b.spec.region), cx))
                    .child(chip(format!("서비스 {}개", b.spec.services.len()), cx))
                    .child(chip(format!("데이터저장소 {}개", b.spec.datastores.len()), cx)),
            );
            for f in &b.audit.findings {
                c1 = c1.child(div().text_xs().text_color(cx.theme().danger).child(format!("· [{}] {} ({}) — {}", f.severity, f.rule, f.target, f.message)));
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
                    this.notice = Some("선택한 인프라 파일을 클립보드에 복사했습니다.".into());
                    cx.notify();
                }))))
                .child(div().id("infra-preview").max_h(px(300.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(preview_lines.into_iter().map(|l| div().text_xs().child(l))));
        }
        page = page.child(c1);

        // ---- 카드 2: 로컬 AWS 에뮬레이터 (LocalStack · 내장 에뮬레이터) -------------
        let docker_ready = self.aws_tools.iter().any(|t| t.id == "docker" && t.available);
        let mut c2 = card("2. 로컬 AWS 에뮬레이터로 백엔드 인프라 구축 (LocalStack · 내장 에뮬레이터)", cx)
            .child(note("외부 LocalStack(Docker)이 실행 중이면 그대로 연결하고, Docker 나 Terraform 이 없어도 FEEDEV 내장 AWS 에뮬레이터를 바로 띄워 실제 AWS 프로토콜(SigV4)로 리소스를 만들고 왕복 스모크 검증까지 수행합니다.", cx));

        if !self.aws_tools.is_empty() {
            let mut tools_box = v_flex().gap_1().p_2().rounded(px(4.)).border_1().border_color(border);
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
                .child(div().w(px(260.)).child(field("에뮬레이터 주소 (루프백 전용)", Input::new(&self.endpoint), cx)))
                .child(Switch::new("aws-use-builtin").label("LocalStack 미실행 시 내장 AWS 에뮬레이터 자동 시작").checked(self.use_builtin).on_change(cx.listener(|this, v: &bool, _, cx| {
                    this.use_builtin = *v;
                    cx.notify();
                }))),
        );

        let mut actions = ui::row().flex_wrap();
        if self.can_work {
            actions = actions.child(
                Button::new("local-aws-apply")
                    .small()
                    .primary()
                    .label(if self.busy { "프로비저닝 중…" } else { "로컬 AWS 인프라 생성·적용" })
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_local_aws(cx))),
            );
        }
        actions = actions.child(Button::new("local-aws-status").small().label("상태 새로고침").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.refresh_local_aws(cx))));
        if self.can_work {
            actions = actions.child(Button::new("local-aws-destroy").small().ghost().label("리소스 정리·중지").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.destroy_local_aws(true, cx))));
        }
        if self.bundle.is_some() {
            actions = actions.child(Button::new("local-aws-export").small().ghost().label("infra/local-aws/ 내보내기").on_click(cx.listener(|this, _, window, cx| this.export_files(false, true, window, cx))));
            let env_text = self
                .local_aws_status
                .as_ref()
                .map(|st| st.env_vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n"))
                .or_else(|| self.bundle.as_ref().and_then(|b| b.local_aws.files.iter().find(|f| f.path.ends_with(".env.local-aws")).map(|f| f.content.clone())))
                .unwrap_or_default();
            actions = actions.child(Button::new("local-aws-copy-env").small().ghost().label(".env.local-aws 복사").on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(env_text.clone()));
                this.notice = Some("로컬 AWS 접속 환경변수(.env.local-aws)를 복사했습니다.".into());
                cx.notify();
            })));
            if docker_ready {
                actions = actions
                    .child(Button::new("docker-ls-up").small().ghost().label("Docker LocalStack 시작").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(true, cx))))
                    .child(Button::new("docker-ls-down").small().ghost().label("Docker LocalStack 중지").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_docker_localstack(false, cx))));
            }
        }
        c2 = c2.child(actions);

        if let Some(st) = &self.local_aws_status {
            let mode_label = match st.mode.as_str() {
                "builtin" => "내장 AWS 에뮬레이터",
                "localstack" => "LocalStack (Docker)",
                "stopped" => "중지됨",
                other => other,
            };
            let mut status_box = v_flex()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .items_center()
                        .child(chip(if st.running { format!("실행 중 · {mode_label}") } else { "중지됨".into() }, cx))
                        .child(chip(if st.healthy { "전체 정상" } else if st.running { "일부 미생성" } else { "미실행" }, cx))
                        .child(chip(st.endpoint.clone(), cx))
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
                let mut explorer = v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .child(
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
                        explorer = explorer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(chip("S3", cx))
                                .child(div().text_xs().font_semibold().child(format!("{} ({}개)", b.name, b.object_count)))
                                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(preview)),
                        );
                    }
                    for q in &insp.queues {
                        let preview = q.sample_bodies.first().cloned().unwrap_or_else(|| "대기 메시지 없음".into());
                        explorer = explorer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(chip("SQS", cx))
                                .child(div().text_xs().font_semibold().child(format!("{} ({}건)", q.name, q.message_count)))
                                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(preview)),
                        );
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
                        explorer = explorer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(chip("Logs", cx))
                                .child(div().text_xs().font_semibold().child(format!("{} ({}건)", lg.name, lg.event_count)))
                                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(recent)),
                        );
                    }
                    if !insp.parameters.is_empty() {
                        let param_line = insp.parameters.iter().take(6).map(|p| format!("{}={}", p.name, p.value)).collect::<Vec<_>>().join("  ·  ");
                        explorer = explorer.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(chip(format!("SSM {}개", insp.parameters.len()), cx))
                                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(param_line)),
                        );
                    }
                }
                c2 = c2.child(explorer);
            }
        }

        if !self.docker_log.is_empty() {
            c2 = c2.child(
                div()
                    .id("docker-ls-log")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .children(self.docker_log.lines().take(40).map(|l| div().text_xs().child(l.to_string()))),
            );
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
                    this.notice = Some("선택한 로컬 AWS 파일을 클립보드에 복사했습니다.".into());
                    cx.notify();
                }))))
                .child(div().id("local-aws-preview").max_h(px(300.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(llines.into_iter().map(|l| div().text_xs().child(l))));
        }

        page.child(c2)
    }
}

// ---- 개발환경(devenv) 화면 ----------------------------------------------------

pub struct DevEnvView {
    api: Api,
    slug: String,
    status: Option<DesignStatus>,
    version: String,
    runtimes: Vec<RuntimeTool>,
    bundle: Option<DevEnvBundle>,
    tab: usize,
    sandbox_cmd: Entity<InputState>,
    sandbox_out: String,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl DevEnvView {
    pub fn new(api: Api, project: ProjectDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self {
            api,
            slug: project.summary.slug,
            status: None,
            version: "work".into(),
            runtimes: Vec::new(),
            bundle: None,
            tab: 0,
            sandbox_cmd: cx.new(|cx| InputState::new(window, cx).placeholder("예: docker compose -f docker-compose.dev.yml config -q").default_value("docker compose -f docker-compose.dev.yml config -q")),
            sandbox_out: String::new(),
            busy: false,
            error: None,
            notice: None,
        };
        let (api2, slug2) = (this.api.clone(), this.slug.clone());
        ui::run(
            cx,
            move || Ok((api2.design_status(&slug2).ok(), devenv::detect_local_runtimes())),
            |this, res, _| {
                if let Ok((st, rts)) = res {
                    if let Some(s) = &st
                        && !s.has_design
                        && let Some(last) = s.versions.last()
                    {
                        this.version = last.id.clone();
                    }
                    this.status = st;
                    this.runtimes = rts;
                }
            },
        );
        this
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.version.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.version_devenv(&slug, &ver), |this, res, _| {
            this.busy = false;
            match res {
                Ok(b) => {
                    this.notice = Some(format!("개발환경 표준 파일 {}개를 생성했습니다.", b.files.len()));
                    this.tab = 0;
                    this.bundle = Some(b);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn verify_postgres_ddl_seed(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.version.clone());
        self.busy = true;
        self.error = None;
        self.notice = Some("임시 로컬 PostgreSQL DB에서 schema.sql + seed.sql 드라이런 검증을 실행하는 중…".into());
        ui::run(
            cx,
            move || {
                let spec = api.version_spec(&slug, &ver)?;
                let devenv = api.version_devenv(&slug, &ver)?;
                let seed = devenv.files.iter().find(|f| f.path.ends_with("seed.sql")).map(|f| f.content.clone()).unwrap_or_default();
                let tmp = std::env::temp_dir().join(format!("feedev-pg-verify-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&tmp);
                let ddl_path = tmp.join("schema.sql");
                let seed_path = tmp.join("seed.sql");
                std::fs::write(&ddl_path, &spec.ddl_sql).map_err(|e| format!("schema.sql 기록 실패: {e}"))?;
                std::fs::write(&seed_path, &seed).map_err(|e| format!("seed.sql 기록 실패: {e}"))?;
                let db_name = format!("feedev_dryrun_{}", std::process::id());
                let _ = std::process::Command::new("dropdb").args(["--if-exists", &db_name]).output();
                let created = std::process::Command::new("createdb").arg(&db_name).output().map_err(|e| format!("createdb 실행 실패(PostgreSQL CLI 확인): {e}"))?;
                if !created.status.success() {
                    let _ = std::fs::remove_dir_all(&tmp);
                    return Err(format!("임시 DB 생성 실패: {}", String::from_utf8_lossy(&created.stderr).trim()));
                }
                let ddl_out = std::process::Command::new("psql")
                    .args(["-d", &db_name, "-v", "ON_ERROR_STOP=1", "-f"])
                    .arg(&ddl_path)
                    .output();
                let res = match ddl_out {
                    Ok(o) if o.status.success() => {
                        let seed_out = std::process::Command::new("psql")
                            .args(["-d", &db_name, "-v", "ON_ERROR_STOP=1", "-f"])
                            .arg(&seed_path)
                            .output();
                        match seed_out {
                            Ok(so) if so.status.success() => {
                                let cnt_out = std::process::Command::new("psql")
                                    .args(["-d", &db_name, "-tAc", "SELECT count(*) FROM information_schema.tables WHERE table_schema='public';"])
                                    .output();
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
                let _ = std::process::Command::new("dropdb").args(["--if-exists", &db_name]).output();
                let _ = std::fs::remove_dir_all(&tmp);
                res
            },
            |this, res, _| {
                this.busy = false;
                match res {
                    Ok(msg) => {
                        this.notice = Some(msg.clone());
                        this.sandbox_out = msg;
                    }
                    Err(err) => {
                        this.sandbox_out = err.clone();
                        this.error = Some(err);
                    }
                }
            },
        );
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("개발환경 파일을 쓸 폴더".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                match code_runner::write_spec_files(&folder, &bundle.files) {
                    Ok(n) => this.notice = Some(format!("개발환경 파일 {n}개를 {} 에 내보냈습니다.", folder.display())),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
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
                this.notice = Some(format!("로컬 코드 폴더를 연결했습니다: {}", folder.display()));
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
            self.error = Some("[구현 · 추적]에서 로컬 코드 폴더를 먼저 연결하십시오".into());
            return cx.notify();
        };
        let cmd = self.sandbox_cmd.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        ui::run(cx, move || Ok(code_runner::run_verify_command(&dir, &cmd, Duration::from_secs(120))), |this, res, _| {
            this.busy = false;
            if let Ok(out) = res {
                this.notice = Some(out.summary);
                this.sandbox_out = out.output_tail;
            }
        });
    }
}

impl Render for DevEnvView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut page = ui::page("devenv", "개발환경 (Devcontainer · Compose · 예시 시드 · 런타임)", cx);
        if let Some(err) = &self.error {
            page = page.child(error_banner(err, cx));
        }
        if let Some(msg) = &self.notice {
            page = page.child(div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(border).text_sm().child(msg.clone()));
        }

        // 카드 1: 로컬 런타임 진단
        let mut c1 = card("이 컴퓨터의 개발 · 샌드박스 런타임 상태", cx);
        for rt in &self.runtimes {
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .child(chip(if rt.available { "준비됨" } else { "없음" }, cx))
                    .child(div().w(px(210.)).text_sm().child(rt.label.clone()))
                    .child(div().text_xs().text_color(muted).child(rt.version.clone())),
            );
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
            let label = if v == "work" { "작업본".to_string() } else { v.clone() };
            Button::new(("devenv-ver", ix)).xsmall().label(label).selected(sel).on_click(cx.listener(move |this, _, _, cx| {
                this.version = v.clone();
                cx.notify();
            }))
        }));
        let psql_ready = self.runtimes.iter().any(|r| r.id == "psql" && r.available);
        let mut c2 = card("표준 개발환경 파일 생성 (.devcontainer · Compose · .env.example · seed.sql)", cx).child(ver_row).child(
            ui::row()
                .flex_wrap()
                .child(Button::new("devenv-gen").small().primary().label(if self.busy { "생성 중" } else { "개발환경 구성 생성" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate(cx))))
                .children(psql_ready.then(|| Button::new("devenv-pg-verify").small().label("PostgreSQL 스키마+시드 드라이런 검증").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.verify_postgres_ddl_seed(cx)))))
                .children(self.bundle.is_some().then(|| Button::new("devenv-export").small().label("폴더에 내보내기").on_click(cx.listener(|this, _, window, cx| this.export(window, cx))))),
        );
        if let Some(b) = &self.bundle {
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
        let linked_label = linked.as_ref().map(|p| format!("연결된 코드 폴더: {}", p.display())).unwrap_or_else(|| "연결된 로컬 코드 폴더가 없습니다. 아래 버튼으로 폴더를 고르십시오.".into());
        let mut c3 = card("로컬 작업 폴더 환경 점검 명령 실행", cx)
            .child(h_flex().gap_2().items_center().justify_between().child(div().text_xs().text_color(muted).child(linked_label)).child(Button::new("devenv-pick-code").xsmall().label("코드 폴더 고르기").on_click(cx.listener(|this, _, window, cx| this.pick_code_folder(window, cx)))))
            .child(h_flex().gap_2().items_end().child(div().flex_1().child(field("점검 명령", Input::new(&self.sandbox_cmd), cx))).child(Button::new("devenv-run").small().label("실행").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.run_sandbox_check(cx)))));
        if !self.sandbox_out.is_empty() {
            c3 = c3.child(div().id("devenv-out").max_h(px(200.)).overflow_y_scroll().p_2().rounded(px(4.)).border_1().border_color(border).children(self.sandbox_out.lines().map(|l| div().text_xs().child(l.to_string()))));
        }
        page.child(c3)
    }
}
