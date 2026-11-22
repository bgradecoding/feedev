//! 오른쪽 패널: 코멘트 · 호출 흐름 · 화면 항목.

use gpui_kit::component::{input::Textarea, switch::Switch};

use super::*;
use crate::ui::{chip, error_banner};

/// `2026-11-17T09:18:32.403Z` → `11. 17. 18:18`(이 컴퓨터의 시각)
fn when(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso).map(|t| t.with_timezone(&chrono::Local).format("%-m. %-d. %H:%M").to_string()).unwrap_or_default()
}

fn section_title(text: impl Into<SharedString>, cx: &App) -> Div {
    div().px_3().pt_3().pb_1().text_xs().font_semibold().text_color(cx.theme().muted_foreground).child(text.into())
}

fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div().flex_shrink_0().text_xs().text_color(cx.theme().muted_foreground).child(text.into())
}

impl ReviewView {
    pub(super) fn right(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let total = self.comments().count();
        let tab = |id: &'static str, label: String, which: RightTab, cx: &mut Context<Self>| {
            Button::new(id).small().label(label).selected(self.right_tab == which).on_click(cx.listener(move |this, _, _, cx| {
                this.right_tab = which;
                cx.notify();
            }))
        };
        let pane = match self.right_tab {
            RightTab::Comments => self.comments_pane(cx),
            RightTab::Flow => self.flow_pane(cx),
            RightTab::Items => self.items_pane(cx),
        };
        v_flex()
            .w(px(RIGHT_W))
            .h_full()
            .flex_shrink_0()
            .border_l_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(tab("right-comments", if total > 0 { format!("코멘트 {total}") } else { "코멘트".into() }, RightTab::Comments, cx))
                    .child(tab("right-flow", "호출 흐름".into(), RightTab::Flow, cx))
                    .child(tab("right-items", "화면 항목".into(), RightTab::Items, cx)),
            )
            .child(div().id("right-pane").flex_1().min_h_0().overflow_y_scroll().child(pane))
    }

    /// 그 항목에 코멘트를 다는 단추. 코멘트를 달 수 있을 때만 있다
    fn comment_button(&self, id: impl Into<ElementId>, label: &'static str, target: Target, cx: &mut Context<Self>) -> Option<Button> {
        self.can_comment().then(|| Button::new(id).xsmall().ghost().label(label).tooltip("이 항목에 코멘트").on_click(cx.listener(move |this, _, _, cx| this.set_target(target.clone(), cx))))
    }

    fn state_label(&self, t: &Target) -> Option<String> {
        if t.state.is_empty() {
            return None;
        }
        let label = self.model.as_ref().and_then(|m| m.screens.iter().find(|s| s.id == t.screen)).and_then(|s| s.states.iter().find(|st| st.id == t.state)).map(|st| st.label.clone());
        Some(label.unwrap_or_else(|| t.state.clone()))
    }

    fn target_row(&self, t: &Target, cx: &App) -> Div {
        let (id, rest) = target_line(t, self.state_label(t).as_deref());
        h_flex().gap_2().items_start().child(mono(id, cx)).child(div().flex_1().min_w_0().text_xs().child(rest))
    }

    // ---- 코멘트 ------------------------------------------------------------

    fn composer(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let card = || v_flex().gap_2().p_3().border_b_1().border_color(border);
        let Some(session) = &self.session else {
            return card().child(div().text_sm().text_color(muted).child("피드백 세션을 고르거나 새로 시작하면 코멘트를 달 수 있습니다."));
        };
        if session.status != "open" {
            return card().child(div().text_sm().text_color(muted).child(if session.status == "shared" { "확정해 공유한 세션입니다. 코멘트는 읽기만 할 수 있습니다." } else { "폐기한 세션입니다. 코멘트는 읽기만 할 수 있습니다." }));
        }
        if !self.can(perm::COMMENT_WRITE) {
            return card().child(div().text_sm().text_color(muted).child("코멘트를 달 권한이 없습니다."));
        }
        let Some(target) = &self.target else {
            let mut row = h_flex().gap_2().flex_wrap();
            if self.showing_screen()
                && let Some(t) = self.target_screen() {
                    row = row.children(self.comment_button("comment-screen", "이 화면 전체에 코멘트", t, cx));
                }
            let general = self.target_of("general", "GENERAL", "화면에 속하지 않는 의견", "");
            row = row.children(self.comment_button("comment-general", "전체 의견", general, cx));
            return card().child(div().text_sm().text_color(muted).child("코멘트 모드에서 화면 요소나 문서의 행을 누르거나, 프로세스 · 호출 흐름 · 화면 항목의 [코멘트]를 누르십시오.")).child(row);
        };

        let choice = |prefix: &'static str, options: &[&'static str], current: usize, set: fn(&mut Self, usize), cx: &mut Context<Self>| {
            h_flex().gap_1().flex_wrap().children(options.iter().enumerate().map(|(ix, label)| {
                Button::new((prefix, ix)).xsmall().label(*label).selected(ix == current).on_click(cx.listener(move |this, _, _, cx| {
                    set(this, ix);
                    cx.notify();
                }))
            }))
        };
        // 화면 항목이면 그 항목의 설명을, 아니면 대상이 놓인 맥락을 함께 보인다
        let about = if target.kind == "element" {
            self.model.as_ref().and_then(|m| m.screens.iter().flat_map(|s| &s.elements).find(|e| e.id == target.id)).map(|e| e.desc.clone())
        } else {
            Some(target.context.clone())
        }
        .filter(|a| !a.is_empty());
        let mut b = card()
            .child(div().text_xs().font_semibold().child(match &self.editing {
                Some(id) => format!("{id} 수정"),
                None => "새 코멘트".into(),
            }))
            .child(self.target_row(target, cx))
            .children(about.map(|a| div().text_xs().text_color(muted).child(a)))
            .child(choice("kind", KINDS, self.kind, |this, ix| this.kind = ix, cx))
            .child(choice("speaker", SPEAKERS, self.speaker, |this, ix| this.speaker = ix, cx))
            .child(Textarea::new(&self.text));
        if self.can(perm::DESIGN_INTERNAL) {
            b = b.child(Switch::new("internal").label("내부 메모(회의용 보기에서 숨김)").checked(self.internal).on_change(cx.listener(|this, value: &bool, _, cx| {
                this.internal = *value;
                cx.notify();
            })));
        }
        b.children(self.error.as_ref().map(|e| error_banner(e, cx))).child(
            ui::row()
                .child(Button::new("submit-comment").small().primary().label(if self.editing.is_some() { "저장" } else { "등록" }).disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
                .child(Button::new("cancel-comment").small().ghost().label("취소").on_click(cx.listener(|this, _, _, cx| this.cancel_draft(cx)))),
        )
    }

    fn comment_card(&self, ix: usize, c: &Comment, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let focused = self.focus.as_ref() == Some(&c.target.id);
        let author = c.author.as_ref().and_then(|a| a.name.clone()).unwrap_or_default();
        let target = c.target.clone();
        let mut card = v_flex()
            .gap_1()
            .p_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .when(focused, |d| d.bg(accent))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .child(div().text_xs().font_semibold().child(c.id.clone()))
                    .child(chip(c.kind.clone(), cx))
                    .child(chip(c.speaker.clone(), cx))
                    .children((!author.is_empty()).then(|| div().text_xs().text_color(muted).child(author)))
                    .children(c.internal.then(|| chip("내부", cx)))
                    .children((!c.include).then(|| chip("공유 제외", cx)))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(muted).child(when(c.updated_at.as_deref().unwrap_or(&c.created_at)))),
            )
            // 대상을 누르면 그 화면·문서·단계로 간다
            .child(div().id(("c-target", ix)).cursor_pointer().child(self.target_row(&c.target, cx)).on_click(cx.listener(move |this, _, _, cx| this.focus_target(target.clone(), cx))))
            .child(div().text_sm().child(c.text.clone()));
        // 처리 결과(작업자가 반영한 뒤에 적는다)
        let reply = self.session.as_ref().and_then(|s| s.responses.as_ref()).and_then(|r| r.get("items")).and_then(|items| items.get(&c.id));
        if let Some(r) = reply {
            let field = |key: &str| r.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let version = field("version");
            card = card.child(
                v_flex()
                    .mt_1()
                    .gap_1()
                    .p_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(h_flex().gap_2().items_center().child(chip(field("status"), cx)).children((!version.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("반영 버전 {version}")))))
                    .child(div().text_xs().child(field("note"))),
            );
        }
        if self.can_edit(c) {
            let (for_edit, id) = (c.clone(), c.id.clone());
            card = card.child(
                h_flex()
                    .gap_1()
                    .child(Button::new(("c-edit", ix)).xsmall().ghost().label("수정").on_click(cx.listener(move |this, _, window, cx| this.edit(&for_edit, window, cx))))
                    .child(Button::new(("c-del", ix)).xsmall().ghost().label("삭제").on_click(cx.listener(move |this, _, _, cx| this.delete(id.clone(), cx)))),
            );
        }
        card
    }

    fn comments_pane(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let mut pane = v_flex();
        // 코멘트를 쓰는 중이 아닐 때의 오류(불러오기 실패 등)는 맨 위에 보인다
        if self.target.is_none()
            && let Some(err) = &self.error {
                pane = pane.child(div().p_3().child(error_banner(err, cx)));
            }
        pane = pane.child(self.composer(cx));
        let screen = self.screen.clone().unwrap_or_default();
        let list: Vec<&Comment> = self.comments().filter(|c| self.all_screens || c.target.screen == screen).collect();
        pane = pane.child(
            h_flex()
                .gap_2()
                .items_center()
                .px_3()
                .pt_3()
                .pb_1()
                .child(div().text_xs().text_color(muted).child(format!("{}건", list.len())))
                .child(div().flex_1())
                .child(Button::new("scope-screen").xsmall().label("이 화면").selected(!self.all_screens).on_click(cx.listener(|this, _, _, cx| {
                    this.all_screens = false;
                    cx.notify();
                })))
                .child(Button::new("scope-all").xsmall().label("전체").selected(self.all_screens).on_click(cx.listener(|this, _, _, cx| {
                    this.all_screens = true;
                    cx.notify();
                }))),
        );
        if list.is_empty() {
            let text = match (&self.session, self.all_screens) {
                (None, _) => "세션을 고르면 코멘트가 보입니다.",
                (Some(_), false) => "이 화면에는 아직 코멘트가 없습니다.",
                (Some(_), true) => "아직 코멘트가 없습니다.",
            };
            pane = pane.child(div().p_3().child(note(text, cx)));
        }
        if let Some(hidden) = self.session.as_ref().map(|s| s.hidden_internal).filter(|n| *n > 0) {
            pane = pane.child(div().px_3().child(note(format!("내부 메모 {hidden}건은 이 보기에서 보이지 않습니다"), cx)));
        }
        for (ix, c) in list.into_iter().enumerate() {
            pane = pane.child(self.comment_card(ix, c, cx));
        }
        pane
    }

    // ---- 호출 흐름 ----------------------------------------------------------

    fn flow_pane(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let accent = cx.theme().accent;
        let mut pane = v_flex()
            .child(div().p_3().child(note("화면 동작에 맞춰 설계 기준의 호출 순서를 표시합니다. 실제 서버 실행 기록이 아닙니다.", cx)))
            .child(div().px_3().child(Switch::new("follow-flow").label("동작이 일어나면 이 탭으로 이동").checked(self.follow_flow).on_change(cx.listener(|this, value: &bool, _, cx| {
                this.follow_flow = *value;
                cx.notify();
            }))));
        let Some(model) = &self.model else { return pane };
        let current = self.flow.current.as_deref().and_then(|id| self.action(id));

        // 구성도: 지금 단계의 구성 요소를 밝히고, 지난 단계에는 차례 번호를 붙인다
        let mut reached: Vec<(String, usize, bool)> = Vec::new(); // (구성 요소, 처음 나온 단계, 지금 단계인지)
        if let Some(a) = current {
            for (i, st) in a.steps.iter().enumerate().take(self.flow.upto + 1) {
                for id in std::iter::once(&st.node).chain(&st.with) {
                    let on = i == self.flow.upto;
                    match reached.iter_mut().find(|(n, _, _)| n == id) {
                        Some(entry) => entry.2 = entry.2 || on,
                        None => reached.push((id.clone(), i + 1, on)),
                    }
                }
            }
        }
        let mut diagram = v_flex().gap_1().p_3();
        let mut ix = 0usize;
        for (group, nodes) in model.diagram() {
            diagram = diagram.child(div().text_xs().text_color(muted).child(group));
            let mut row = h_flex().gap_1().flex_wrap();
            for node in nodes {
                let hit = reached.iter().find(|(n, _, _)| *n == node.id);
                let target = self.target_of(node.kind, node.id.clone(), format!("{} {}", node.label, node.sub).trim().to_string(), "");
                let can_comment = self.can_comment();
                let mut cell = v_flex()
                    .id(("node", ix))
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border)
                    .when(hit.is_some(), |d| d.bg(accent))
                    .when(hit.is_some_and(|h| h.2), |d| d.border_2().border_color(cx.theme().foreground))
                    .child(h_flex().gap_1().items_center().child(div().text_xs().font_semibold().child(node.label.clone())).children(hit.map(|h| div().text_xs().text_color(muted).child(h.1.to_string()))));
                if !node.sub.is_empty() {
                    cell = cell.child(div().text_xs().text_color(muted).child(node.sub.clone()));
                }
                if can_comment {
                    cell = cell.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.set_target(target.clone(), cx)));
                }
                row = row.child(cell);
                ix += 1;
            }
            diagram = diagram.child(row);
        }
        pane = pane.child(diagram);

        match current {
            Some(a) => pane = pane.child(self.action_card(a, cx)),
            None => pane = pane.child(div().p_3().child(note("화면에서 서버를 부르는 동작이 일어나면 여기에 그 호출 순서가 보입니다", cx))),
        }

        // 앞선 동작
        if self.flow.log.len() > 1 {
            pane = pane.child(section_title("앞선 동작", cx));
            for (ix, entry) in self.flow.log.iter().enumerate().skip(1) {
                let Some(a) = self.action(&entry.action) else { continue };
                let (id, steps) = (a.id.clone(), a.steps.len());
                pane = pane.child(
                    h_flex()
                        .id(("flow-log", ix))
                        .gap_2()
                        .px_3()
                        .py_1()
                        .cursor_pointer()
                        .hover(move |s| s.bg(accent))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_action(id.clone(), steps, false, cx)))
                        .child(mono(entry.screen.clone(), cx))
                        .child(div().flex_1().min_w_0().truncate().text_sm().child(a.label.clone()))
                        .child(div().text_xs().text_color(muted).child(entry.at.clone())),
                );
            }
        }
        pane
    }

    fn action_card(&self, a: &Action, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let accent = cx.theme().accent;
        let Some(model) = &self.model else { return div() };
        let function = model.functions.iter().find(|f| f.id == a.function);
        let interface = model.interfaces.iter().find(|i| i.id == a.interface);
        let mut card = v_flex().gap_2().p_3().border_t_1().border_color(border).child(h_flex().gap_2().items_start().child(div().flex_1().min_w_0().text_sm().font_semibold().child(a.label.clone())).child(div().text_xs().text_color(muted).child(a.trigger.clone())));
        if !a.access.is_empty() {
            card = card.child(h_flex().gap_2().items_start().child(mono("권한", cx)).child(div().flex_1().min_w_0().text_xs().child(a.access.clone())));
        }
        if let Some(f) = function {
            let target = self.target_of("function", f.id.clone(), f.name.clone(), "");
            card = card.child(h_flex().gap_2().items_center().child(mono("기능", cx)).child(div().flex_1().min_w_0().text_xs().child(format!("{} {}", f.id, f.name))).children(self.comment_button("flow-function", "코멘트", target, cx)));
        }
        match interface {
            Some(i) => {
                let target = self.target_of("interface", i.id.clone(), format!("{} {}", i.method, i.path), "");
                card = card
                    .child(h_flex().gap_2().items_center().child(mono("인터페이스", cx)).child(div().flex_1().min_w_0().text_xs().child(format!("{} {}", i.id, i.name))).children(self.comment_button("flow-interface", "코멘트", target, cx)))
                    .child(div().px_2().py_1().rounded(px(4.)).border_1().border_color(border).text_xs().child(format!("{} {}", i.method, i.path)));
            }
            None => card = card.child(div().px_2().py_1().rounded(px(4.)).border_1().border_color(border).text_xs().child("화면이 부르지 않는 처리(시스템)")),
        }
        for (i, st) in a.steps.iter().enumerate() {
            let node = model.node(&st.node);
            let node_label = node.as_ref().map(|n| if n.kind == "service" { format!("{} · {}", n.label, n.sub) } else { n.label.clone() }).unwrap_or_else(|| st.node.clone());
            let with: Vec<String> = st.with.iter().map(|w| model.node(w).map(|n| n.label).unwrap_or_else(|| w.clone())).collect();
            let place = format!("{node_label}{}{}", if with.is_empty() { String::new() } else { format!(" + {}", with.join(", ")) }, if st.after { " (응답 후 처리)" } else { "" });
            let shown = i <= self.flow.upto;
            let on = i == self.flow.upto;
            let mut body = v_flex().flex_1().min_w_0().gap_1().child(div().text_xs().font_semibold().child(place)).child(div().text_xs().child(st.text.clone()));
            if !st.rules.is_empty() {
                body = body.child(h_flex().gap_1().flex_wrap().children(st.rules.iter().map(|id| chip(id.clone(), cx))));
            }
            // 내부용 보기: 다루는 데이터, 감사 기록, 설계 메모
            if self.internal_view
                && let Some(inner) = &st.internal {
                    let lines = [(!inner.data.is_empty()).then(|| format!("데이터: {}", inner.data.join(", "))), (!inner.audit.is_empty()).then(|| format!("감사 기록: {}", inner.audit)), (!inner.note.is_empty()).then(|| inner.note.clone())];
                    body = body.children(lines.into_iter().flatten().map(|line| div().text_xs().text_color(muted).child(line)));
                }
            let target = self.target_of("flow-step", format!("{}#{}", a.id, i + 1), format!("{} {}단계 {}", a.label, i + 1, node.map(|n| n.label).unwrap_or_default()), st.text.clone());
            card = card.child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .p_1()
                    .rounded(px(4.))
                    .when(on, |d| d.bg(accent))
                    .when(!shown, |d| d.opacity(0.45))
                    .child(div().flex_shrink_0().w(px(18.)).text_xs().text_color(muted).child((i + 1).to_string()))
                    .child(body)
                    .children(self.comment_button(("flow-step", i), "코멘트", target, cx)),
            );
        }
        card.child(div().text_xs().text_color(muted).child(format!("결과: {}", a.result)))
    }

    // ---- 화면 항목 ----------------------------------------------------------

    fn items_pane(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let (Some(model), Some(screen)) = (&self.model, self.current_screen()) else {
            return v_flex().child(div().p_3().child(note("화면을 고르면 그 화면의 항목이 보입니다", cx)));
        };
        if !self.showing_screen() {
            return v_flex().child(div().p_3().child(note("문서나 시스템 단계를 보는 중입니다. 화면을 고르면 그 화면의 항목이 보입니다", cx)));
        }
        let mut pane = v_flex();

        // 화면
        let mut head = v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(border)
            .child(h_flex().gap_2().items_center().child(mono(screen.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().font_semibold().child(screen.title.clone())).children(self.target_screen().and_then(|t| self.comment_button("items-screen", "코멘트", t, cx))))
            .child(div().text_sm().child(screen.desc.clone()));
        head = head.child(h_flex().gap_1().flex_wrap().children(screen.states.iter().enumerate().map(|(ix, st)| {
            let id = st.id.clone();
            let current = self.screen_state == st.id || (self.screen_state.is_empty() && ix == 0);
            Button::new(("state", ix)).xsmall().label(st.label.clone()).selected(current).on_click(cx.listener(move |this, _, _, cx| this.set_screen_state(id.clone(), cx)))
        })));
        pane = pane.child(head).child(section_title(format!("화면 항목 {}개", screen.elements.len()), cx));

        for (ix, e) in screen.elements.iter().enumerate() {
            let hover_id = e.id.clone();
            let memo = e.internal.as_ref().and_then(|i| i.get("note")).and_then(|n| n.as_str()).map(str::to_string);
            let target = self.target_on_screen("element", e.id.clone(), e.label.clone(), "");
            let mut item = v_flex()
                .id(("item", ix))
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(border)
                // 항목 위에 마우스를 올리면 화면에서 그 요소를 강조한다
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.page(json!({ "type": "hover", "id": hovered.then(|| hover_id.clone()) }), cx)))
                .child(h_flex().gap_2().items_center().child(mono(e.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().font_semibold().child(e.label.clone())).child(chip(e.kind.clone(), cx)).children(self.comment_button(("e-comment", ix), "코멘트", target, cx)))
                .child(div().text_sm().child(e.desc.clone()));
            if self.internal_view
                && let Some(memo) = memo {
                    item = item.child(div().text_xs().text_color(muted).child(format!("내부 메모: {memo}")));
                }
            let mut links = h_flex().gap_1().flex_wrap();
            if !e.function.is_empty() {
                links = links.child(chip(e.function.clone(), cx));
            }
            links = links.children(e.rules.iter().map(|id| chip(id.clone(), cx)));
            if !e.function.is_empty() || !e.rules.is_empty() {
                item = item.child(links);
            }
            pane = pane.child(item);
        }

        // 이 화면의 항목이 따르는 동작 조건
        let mut rule_ids: Vec<&String> = Vec::new();
        for id in screen.elements.iter().flat_map(|e| &e.rules) {
            if !rule_ids.contains(&id) {
                rule_ids.push(id);
            }
        }
        if !rule_ids.is_empty() {
            pane = pane.child(section_title("동작 조건", cx));
        }
        for (ix, id) in rule_ids.iter().enumerate() {
            let Some(r) = model.rules.iter().find(|r| &&r.id == id) else { continue };
            let target = self.target_on_screen("rule", r.id.clone(), r.name.clone(), r.text.clone());
            let ask = if r.status == "기본안" && !r.ask.is_empty() { Some(format!("협의 필요: {}", r.ask)) } else { None };
            pane = pane.child(
                v_flex()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(h_flex().gap_2().items_center().child(chip(r.status.clone(), cx)).child(mono(r.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().font_semibold().child(r.name.clone())).children(self.comment_button(("rule-comment", ix), "코멘트", target, cx)))
                    .child(div().text_sm().child(r.text.clone()))
                    .children(ask.map(|a| div().text_xs().text_color(muted).child(a))),
            );
        }

        // 그 기능들의 근거가 되는 요구사항
        let mut requirement_ids: Vec<&String> = Vec::new();
        for f in screen.elements.iter().filter(|e| !e.function.is_empty()).filter_map(|e| model.functions.iter().find(|f| f.id == e.function)) {
            for id in &f.requirements {
                if !requirement_ids.contains(&id) {
                    requirement_ids.push(id);
                }
            }
        }
        if !requirement_ids.is_empty() {
            pane = pane.child(section_title("관련 요구사항", cx));
        }
        for (ix, id) in requirement_ids.iter().enumerate() {
            let Some(r) = model.requirements.iter().find(|r| &&r.id == id) else { continue };
            let label: String = r.text.chars().take(40).collect();
            let target = self.target_of("requirement", r.id.clone(), label, "");
            pane = pane.child(h_flex().gap_2().items_start().px_3().py_2().border_b_1().border_color(border).child(mono(r.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().child(r.text.clone())).children(self.comment_button(("req-comment", ix), "코멘트", target, cx)));
        }
        pane
    }
}
