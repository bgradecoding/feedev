//! 인프라(IaC 생성 · 보안/Drift 감사) 화면과 개발환경(Devcontainer · Compose · 시드 · 런타임 점검) 화면.

use std::time::Duration;

use feedev_core::{
    DesignStatus, ProjectDetail,
    design::{
        devenv::{self, DevEnvBundle, RuntimeTool},
        infra::InfraBundle,
    },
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
    client::Api,
    code_runner, local_settings,
    ui::{self, chip, error_banner, field, note},
};

fn card(title: &str, cx: &App) -> Div {
    v_flex().gap_3().p_4().rounded(cx.theme().radius).border_1().border_color(cx.theme().border).child(div().font_semibold().child(title.to_string()))
}

// ---- 인프라(IaC) 화면 ---------------------------------------------------------

pub struct InfraView {
    api: Api,
    slug: String,
    status: Option<DesignStatus>,
    version: String,
    bundle: Option<InfraBundle>,
    tab: usize,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl InfraView {
    pub fn new(api: Api, project: ProjectDetail, cx: &mut Context<Self>) -> Self {
        let this = Self {
            api,
            slug: project.summary.slug,
            status: None,
            version: "work".into(),
            bundle: None,
            tab: 0,
            busy: false,
            error: None,
            notice: None,
        };
        let (api2, slug2) = (this.api.clone(), this.slug.clone());
        ui::run(cx, move || api2.design_status(&slug2), |this, res, _| {
            if let Ok(st) = res {
                if !st.has_design
                    && let Some(last) = st.versions.last()
                {
                    this.version = last.id.clone();
                }
                this.status = Some(st);
            }
        });
        this
    }

    fn generate(&mut self, cx: &mut Context<Self>) {
        let (api, slug, ver) = (self.api.clone(), self.slug.clone(), self.version.clone());
        self.busy = true;
        self.error = None;
        ui::run(cx, move || api.version_infra(&slug, &ver), |this, res, _| {
            this.busy = false;
            match res {
                Ok(b) => {
                    this.notice = Some(b.audit.summary.clone());
                    this.tab = 0;
                    this.bundle = Some(b);
                }
                Err(err) => this.error = Some(err),
            }
        });
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bundle) = self.bundle.clone() else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("IaC 파일을 쓸 폴더".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, _, cx| {
                match code_runner::write_spec_files(&folder, &bundle.files) {
                    Ok(n) => this.notice = Some(format!("IaC 파일 {n}개를 {} 에 내보냈습니다.", folder.display())),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for InfraView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut page = ui::page("infra", "인프라 (IaC 생성 · 보안/Drift 감사)", cx)
            .child(note("설계 원본(model.json)의 서비스·데이터저장소·네트워크 경계에서 Terraform(AWS) · Kubernetes · Docker Compose 구성을 생성하고 보안 정책과 Drift 를 자동 감사합니다.", cx));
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

        let mut c1 = card("IaC 생성 · 보안 감사", cx).child(ver_row).child(
            ui::row()
                .child(Button::new("infra-gen").small().primary().label(if self.busy { "생성 중" } else { "IaC 생성 및 보안 감사" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate(cx))))
                .children(self.bundle.is_some().then(|| Button::new("infra-export").small().label("폴더에 내보내기").on_click(cx.listener(|this, _, window, cx| this.export(window, cx))))),
        );
        if let Some(b) = &self.bundle {
            c1 = c1.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(chip(if b.audit.passed { "감사 통과" } else { "보안 차단 (P0)" }, cx))
                    .child(chip(format!("클라우드 {}", b.spec.cloud), cx))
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
                preview_lines.push(format!("… (+{}줄 더 있음 · [폴더에 내보내기]로 전체 확인)", total - 180));
            }
            let copy_content = content.to_string();
            c1 = c1
                .child(h_flex().gap_2().items_center().justify_between().child(tab_row).child(Button::new("infra-copy").xsmall().ghost().label("파일 복사").on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_content.clone()));
                    this.notice = Some("선택한 인프라 파일을 클립보드에 복사했습니다.".into());
                    cx.notify();
                }))))
                .child(div().id("infra-preview").max_h(px(360.)).overflow_y_scroll().p_3().rounded(px(4.)).border_1().border_color(border).children(preview_lines.into_iter().map(|l| div().text_xs().child(l))));
        }
        page.child(c1)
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
        let mut c2 = card("표준 개발환경 파일 생성 (.devcontainer · Compose · .env.example · seed.sql)", cx).child(ver_row).child(
            ui::row()
                .child(Button::new("devenv-gen").small().primary().label(if self.busy { "생성 중" } else { "개발환경 구성 생성" }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.generate(cx))))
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
