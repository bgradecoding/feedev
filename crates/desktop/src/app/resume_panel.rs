use super::*;

impl MainView {
    pub(super) fn resume_panel(&self, selection: &FolderUse, w: &RebuildWizard, cx: &mut Context<Self>) -> Div {
        let panel = v_flex().gap_2().pt_3().border_t_1().border_color(cx.theme().border);
        let project_label = |name: &str, slug: &str| {
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_semibold().truncate().child(name.to_string()))
                .child(note(slug.to_string(), cx).truncate())
        };
        match selection {
            FolderUse::Code => div(),
            FolderUse::Registered(projects) => {
                let title = if projects.len() == 1 { "이 폴더에 연결된 프로젝트" } else { "이 폴더에서 이어서 작업할 프로젝트를 고르세요." };
                panel
                    .child(div().text_sm().font_semibold().child(title))
                    .child(note("기존 프로젝트를 그대로 엽니다. 새 프로젝트를 만들거나 코드를 다시 분석하지 않습니다.", cx))
                    .children(projects.iter().enumerate().map(|(ix, project)| {
                        let slug = project.slug.clone();
                        let open = Button::new(("wz-resume", ix))
                            .small()
                            .primary()
                            .label("이어서 작업")
                            .accessibility_label(format!("{} ({slug}) 이어서 작업", project.name))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| this.resume_folder(Some(slug.clone()), window, cx)));
                        ui::row()
                            .child(project_label(&project.name, &project.slug))
                            .children(project.archived.then(|| chip("보관됨", cx)))
                            .children(project.analysis_count.map(|count| chip(format!("분석 {count}건"), cx)))
                            .child(open)
                    }))
            }
            FolderUse::Design { work, versions } => {
                let work_label = if *work { "작업본 있음" } else { "작업본 없음" };
                let attach = Button::new("wz-attach-design")
                    .small()
                    .primary()
                    .label("기존 설계 연결하고 열기")
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.resume_folder(None, window, cx)));
                panel
                    .child(ui::row().child(div().text_sm().font_semibold().child("기존 설계 폴더")).child(chip(work_label, cx)).child(chip(format!("버전 {versions}개"), cx)))
                    .child(note("코드를 다시 분석하지 않고 이 폴더를 새 프로젝트에 연결합니다. 서버에 저장된 이전 프로젝트의 분석 이력은 가져오지 않습니다.", cx))
                    .child(ui::row().child(project_label(w.name.read(cx).value().trim(), w.slug.read(cx).value().trim())).child(attach))
            }
        }
    }
}
