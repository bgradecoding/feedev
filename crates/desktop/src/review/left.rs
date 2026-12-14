//! 왼쪽 패널: 버전과 세션, 그리고 프로세스 · 화면 · 문서 목록.

use gpui_kit::component::input::Input;

use super::*;
use crate::ui::{chip, field};

/// 목록의 한 줄. 지금 보는 것은 바탕색으로 알린다
fn nav_row(id: (&'static str, usize), current: bool, cx: &App) -> Stateful<Div> {
    let accent = cx.theme().accent;
    h_flex()
        .id(id)
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(4.))
        .border_l_2()
        .border_color(if current { rgb(0xc2410c).into() } else { gpui_kit::transparent_black() })
        .items_start()
        .cursor_pointer()
        .when(current, |d| d.bg(accent))
        .hover(move |s| s.bg(accent))
}

fn filter_matches(query: &str, fields: &[&str]) -> bool {
    if query.is_empty() {
        return true;
    }
    fields.iter().any(|f| f.to_lowercase().contains(query))
}

impl ReviewView {
    pub(super) fn left(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let query = self.left_filter.read(cx).value().trim().to_lowercase();
        let tab = |id: &'static str, label: &'static str, which: LeftTab, cx: &mut Context<Self>| {
            Button::new(id).label(label).selected(self.left_tab == which).on_click(cx.listener(move |this, _, _, cx| {
                this.left_tab = which;
                cx.notify();
            }))
        };
        let list = match self.left_tab {
            LeftTab::Process => self.process_list(&query, cx),
            LeftTab::Screens => self.screen_list(&query, cx),
            LeftTab::Docs => self.doc_list(&query, cx),
        };
        let mut search_bar = h_flex().gap_1().px_2().py_1().border_b_1().border_color(border).items_center().child(div().flex_1().min_w_0().child(Input::new(&self.left_filter).small()));
        if !query.is_empty() {
            search_bar = search_bar.child(icon_button("clear-left-filter", IconName::Close, "검색 지우기").xsmall().on_click(cx.listener(|this, _, window, cx| {
                this.left_filter.update(cx, |s, cx| s.set_value("", window, cx));
                cx.notify();
            })));
        }
        v_flex()
            .w(px(LEFT_W))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(border)
            .child(div().id("review-pickers").max_h(relative(0.65)).overflow_y_scroll().child(self.version_box(cx)).child(self.session_picker(cx)))
            .child(div().px_2().py_2().border_b_1().border_color(border).child(
                ButtonGroup::new("review-navigation").small().ghost()
                    .child(tab("left-process", "프로세스", LeftTab::Process, cx))
                    .child(tab("left-screens", "화면", LeftTab::Screens, cx))
                    .child(tab("left-docs", "문서", LeftTab::Docs, cx)),
            ))
            .child(search_bar)
            .child(div().id("left-list").flex_1().min_h_0().overflow_y_scroll().p_2().child(list))
            .child(div().p_2().border_t_1().border_color(border).child(Button::new("reset-demo").xsmall().ghost().icon(IconName::RotateCw).label("시연 데이터 초기화").on_click(cx.listener(|this, _, _, cx| this.reset_demo(cx)))))
    }

    fn version_box(&self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let versions = self.state.as_ref().map(|s| s.versions.as_slice()).unwrap_or(&[]);
        let current = self.version.as_ref().and_then(|id| versions.iter().find(|v| &v.id == id));
        let version = self.version.as_deref().map(|id| if id == "work" { "작업본" } else { id }).unwrap_or("없음");
        let mut row = ui::row().child(div().text_xs().text_color(muted).child("버전"));
        if versions.len() > 1 {
            row = row.child(disclosure("toggle-versions", self.show_versions).label(version.to_string()).tooltip("설계 버전 선택").on_click(cx.listener(|this, _, _, cx| {
                this.show_versions = !this.show_versions;
                this.show_sessions = false;
                cx.notify();
            })));
        } else {
            row = row.child(div().text_sm().font_semibold().child(version.to_string()));
        }
        let mut b = v_flex().px_3().py_2().gap_1().border_b_1().border_color(border).child(row);
        if let Some(v) = current {
            let based = v.based_on.as_ref().map(|b| format!(" (기준 {b})")).unwrap_or_default();
            b = b.child(div().text_xs().text_color(muted).child(format!("{}{based}", v.title)));
        }
        if self.show_versions {
            let rows = versions.iter().rev().enumerate().map(|(ix, v)| {
                let id = v.id.clone();
                let is_current = self.version.as_ref() == Some(&v.id);
                div()
                    .id(("version", ix))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_current, |d| d.bg(accent))
                    .hover(move |s| s.bg(accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_version(id.clone(), cx)))
                    .child(div().text_sm().child(v.id.clone()))
                    .child(div().text_xs().text_color(muted).child(v.title.clone()))
            });
            b = b.child(div().id("versions").max_h(px(240.)).overflow_y_scroll().children(rows));
        }
        b
    }

    fn session_picker(&self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let state = self.state.as_ref();
        let meeting = state.and_then(|s| s.meeting_session.clone());
        let is_work = self.version.as_deref() == Some("work");
        let can_manage = self.can(perm::SESSION_MANAGE) && self.version.is_some();
        let has_sessions = self.session.is_some() || state.is_some_and(|st| st.sessions.iter().any(|s| Some(&s.version_id) == self.version.as_ref()));
        let mut row = ui::row();
        if has_sessions {
            row = row.child(disclosure("toggle-sessions", self.show_sessions).label("피드백 세션").tooltip("피드백 세션 선택").on_click(cx.listener(|this, _, _, cx| {
                this.show_sessions = !this.show_sessions;
                this.show_versions = false;
                cx.notify();
            })));
        } else {
            row = row.child(div().text_xs().text_color(muted).child("피드백 세션 없음"));
        }
        if can_manage && (!is_work || self.new_session.is_some()) {
            let new_session = if self.new_session.is_some() {
                icon_button("new-session", IconName::Close, "새 세션 닫기").xsmall()
            } else {
                Button::new("new-session").xsmall().ghost().icon(IconName::Plus).label("새 세션")
            };
            row = row.child(div().flex_1()).child(new_session.on_click(cx.listener(|this, _, window, cx| {
                this.show_versions = false;
                this.show_sessions = false;
                this.toggle_new_session(window, cx);
            })));
        }
        let mut b = v_flex().px_3().py_2().gap_1().border_b_1().border_color(border).child(row);
        if let Some(s) = &self.session {
            let mut status = h_flex().gap_1().items_center().flex_wrap()
                .child(div().text_xs().text_color(muted).child(s.id.clone()))
                .child(chip(status_label(&s.status), cx));
            if meeting.as_ref() == Some(&s.id) {
                status = status.child(chip("회의 세션", cx));
            } else if can_manage && self.session_open() {
                status = status.child(Button::new("meeting").xsmall().ghost().label("회의 세션으로 지정").tooltip("모든 구성원의 기본 세션으로 설정").on_click(cx.listener(|this, _, _, cx| this.make_meeting_session(cx))));
            }
            b = b.child(div().text_sm().font_semibold().child(s.title.clone())).child(status);
        } else if has_sessions && !self.show_sessions {
            b = b.child(div().text_xs().text_color(muted).child("세션 없이 보기"));
        }
        if self.show_sessions {
            // 세션은 버전에 묶이므로 고른 버전의 세션만 보인다. 회의 세션에는 표시를 붙인다
            let of_version = state.map(|s| s.sessions.as_slice()).unwrap_or(&[]).iter().filter(|s| Some(&s.version_id) == self.version.as_ref());
            let rows = of_version.enumerate().map(|(ix, s)| {
                let id = s.id.clone();
                let is_current = self.session.as_ref().is_some_and(|cur| cur.id == s.id);
                let mark = if meeting.as_ref() == Some(&s.id) { "회의 · " } else { "" };
                div()
                    .id(("session", ix))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_current, |d| d.bg(accent))
                    .hover(move |st| st.bg(accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_session(Some(id.clone()), cx)))
                    .child(div().text_sm().child(format!("{mark}{} · {}", s.id, s.title)))
                    .child(div().text_xs().text_color(muted).child(format!("{} · 코멘트 {}건", status_label(&s.status), s.count)))
            });
            b = b.child(
                div()
                    .id("sessions")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(div().id("session-none").px_2().py_1().rounded(px(4.)).cursor_pointer().hover(move |st| st.bg(accent)).text_sm().child("세션 없이 보기").on_click(cx.listener(|this, _, _, cx| this.select_session(None, cx))))
                    .children(rows),
            );
        }
        if can_manage && is_work {
            b = b.child(note("새 세션을 열려면 고정된 버전을 고르세요.", cx));
        }
        if let Some(form) = &self.new_session {
            b = b
                .child(field("세션 이름", Input::new(&form.title), cx))
                .child(field("회의 일자", Input::new(&form.date), cx))
                .child(field("참석자", Input::new(&form.attendees), cx))
                .child(field("검토·확정 담당자", Input::new(&form.owner), cx))
                .child(note("모두 이 세션으로 시작합니다. 검토 후 확정하면 피드백이 공유됩니다.", cx))
                .children(self.error.as_ref().map(|e| ui::error_banner(e, cx)))
                .child(ui::row().child(Button::new("create-session").small().primary().label("세션 시작").disabled(self.busy || is_work || !can_manage).on_click(cx.listener(|this, _, _, cx| this.create_session_from_form(cx)))));
        }
        b
    }

    fn process_list(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut list = v_flex().gap_1();
        let Some(model) = &self.model else { return list };
        let can_comment = self.can_comment();
        let mut ix = 0usize;
        let mut shown_any = false;
        for p in &model.processes {
            let p_match = filter_matches(query, &[&p.id, &p.name]);
            let matching_steps: Vec<&Step> = p.steps.iter().filter(|st| p_match || filter_matches(query, &[&st.id, &st.text, &st.actor, &st.screen, &st.branch])).collect();
            if matching_steps.is_empty() {
                continue;
            }
            shown_any = true;
            list = list.child(div().px_2().pt_2().pb_1().text_xs().font_semibold().text_color(muted).child(format!("{} {}", p.id, p.name)));
            for st in matching_steps {
                let system = st.screen.is_empty();
                // 화면이 없는 단계(시스템이 하는 처리)는 누르면 가운데에 그 처리의 설명과 호출 흐름을 보인다
                let current = if system { self.step.as_ref() == Some(&st.id) } else { self.showing_screen() && self.screen.as_ref() == Some(&st.screen) };
                let n = self.count(|c| c.target.id == st.id || (!system && c.target.screen == st.screen));
                let (id, screen) = (st.id.clone(), st.screen.clone());
                let place = if system { format!("{} · 화면 없음", st.id) } else { format!("{} · {}", st.id, st.screen) };
                let text = if st.branch.is_empty() { st.text.clone() } else { format!("{} · {}", st.text, st.branch) };
                let mut row = nav_row(("step", ix), current, cx)
                    .on_click(cx.listener(move |this, _, _, cx| if screen.is_empty() { this.open_step(id.clone(), cx) } else { this.go_screen(screen.clone(), String::new(), cx) }))
                    .child(actor_badge(&st.actor, cx))
                    .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(text)).child(div().text_xs().text_color(muted).child(place)))
                    .children(count_pill(n, cx));
                if can_comment {
                    let target = Target { screen: st.screen.clone(), ..self.target_of("step", st.id.clone(), st.text.clone(), "") };
                    row = row.child(icon_button(("step-add", ix), IconName::Plus, "이 단계에 코멘트").xsmall().on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_target(target.clone(), None, window, cx);
                    })));
                }
                list = list.child(row);
                ix += 1;
            }
        }
        if model.processes.is_empty() {
            list = list.child(div().p_2().child(note("이 버전에는 프로세스가 없습니다", cx)));
        } else if !shown_any {
            list = list.child(div().p_2().child(note("검색 조건에 맞는 프로세스 단계가 없습니다", cx)));
        }
        list
    }

    fn screen_list(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut list = v_flex().gap_1();
        let Some(model) = &self.model else { return list };
        let built = model.screens.len();
        let planned = model.planned.iter().filter(|p| p.status == "예정").count();
        let hold = model.planned.iter().filter(|p| p.status == "보류").count();
        let hold_text = if hold > 0 { format!(" · 보류 {hold}개") } else { String::new() };
        list = list.child(div().px_2().py_1().child(note(format!("화면 {}개 중 {built}개 작성{hold_text}", built + planned), cx)));
        let can_comment = self.can_comment();
        let (mut ix, mut px_ix) = (0usize, 0usize);
        let mut shown_any = false;
        // 기존 코드의 화면 경로로도 찾는다. 경로는 내부용 보기에서만 보이므로 찾기도 내부용 보기에서만 한다
        let as_is = |s: &Screen| if self.internal_view { s.as_is_source.clone() } else { String::new() };
        for app in &model.apps {
            let built_screens: Vec<&Screen> = model.screens.iter().filter(|s| s.app == app.id && filter_matches(query, &[&s.id, &s.title, &s.desc, &as_is(s), &app.label])).collect();
            let planned_screens: Vec<_> = model.planned.iter().filter(|s| s.app == app.id && filter_matches(query, &[&s.id, &s.title, &s.desc, &s.status, &app.label])).collect();
            if built_screens.is_empty() && planned_screens.is_empty() {
                continue;
            }
            shown_any = true;
            list = list.child(div().px_2().pt_2().pb_1().text_xs().font_semibold().text_color(muted).child(format!("{} 화면", app.label)));
            for screen in built_screens {
                let id = screen.id.clone();
                let current = self.showing_screen() && self.screen.as_ref() == Some(&screen.id);
                let n = self.count(|c| c.target.screen == screen.id);
                let mut meta = h_flex().gap_1().items_center().child(div().text_xs().text_color(muted).child(screen.id.clone()));
                if !screen.as_is_source.is_empty() && self.internal_view {
                    meta = meta.child(tone_badge("AS-IS", Tone::Indigo, cx));
                }
                list = list.child(
                    nav_row(("screen", ix), current, cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.go_screen(id.clone(), String::new(), cx)))
                        .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(screen.title.clone())).child(meta))
                        .children(count_pill(n, cx)),
                );
                ix += 1;
            }
            // 아직 만들지 않은 화면(화면 목록에만 있다). 누를 수는 없고 코멘트는 달 수 있다
            for screen in planned_screens {
                let n = self.count(|c| c.target.id == screen.id);
                let ask = if screen.status == "보류" && !screen.ask.is_empty() { format!(" 협의 필요: {}", screen.ask) } else { String::new() };
                let mut row = h_flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().text_color(muted).child(screen.title.clone()))
                            .child(div().text_xs().text_color(muted).child(screen.id.clone()))
                            .child(div().text_xs().text_color(muted).child(format!("{}{ask}", screen.desc))),
                    )
                    .children(count_pill(n, cx))
                    .child(kind_badge(&screen.status, cx));
                if can_comment {
                    let target = self.target_of("screen", screen.id.clone(), screen.title.clone(), format!("화면 목록 · {}", screen.status));
                    row = row.child(icon_button(("planned-add", px_ix), IconName::Plus, "이 화면에 코멘트").xsmall().on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_target(target.clone(), None, window, cx);
                    })));
                }
                list = list.child(row);
                px_ix += 1;
            }
        }
        if !shown_any && !query.is_empty() {
            list = list.child(div().p_2().child(note("검색 조건에 맞는 화면이 없습니다", cx)));
        }
        list
    }

    fn doc_list(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut list = v_flex().gap_1().child(div().px_2().pt_2().pb_1().text_xs().font_semibold().text_color(muted).child("설계 문서"));
        if self.docs.is_empty() {
            return list.child(div().p_2().child(note(if self.page_ready { "이 버전에는 문서가 없습니다" } else { "문서 목록을 불러오는 중" }, cx)));
        }
        let mut shown_any = false;
        for (ix, doc) in self.docs.iter().enumerate() {
            if !filter_matches(query, &[&doc.no, &doc.title, &doc.size]) {
                continue;
            }
            shown_any = true;
            let id = doc.id.clone();
            let current = self.doc.as_ref() == Some(&doc.id);
            let n = self.count(|c| doc.targets.contains(&c.target.id));
            list = list.child(
                nav_row(("doc", ix), current, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_doc(id.clone(), cx)))
                    .child(div().flex_shrink_0().text_xs().font_semibold().text_color(muted).child(doc.no.clone()))
                    .child(v_flex().flex_1().min_w_0().child(div().text_sm().child(doc.title.clone())).child(div().text_xs().text_color(muted).child(doc.size.clone())))
                    .children(count_pill(n, cx)),
            );
        }
        if !shown_any && !query.is_empty() {
            return list.child(div().p_2().child(note("검색 조건에 맞는 문서가 없습니다", cx)));
        }
        list
    }
}
