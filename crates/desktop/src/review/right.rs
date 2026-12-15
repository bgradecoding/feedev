//! 오른쪽 패널: 코멘트 · 호출 흐름 · 화면 항목.

use feedev_core::review::API_COMMENT_PRESETS;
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

/// 인터페이스의 기존 코드 대응 한 줄: `GET /api/customers (src/…/CustomerController.java:11 · list) · 현행 유지`.
/// 새 초안은 코드 위치를 `asIs.internal.file·line·handler` 에 두고, 예전 원본은 `asIs.file`(더 예전은 `source`)에 둔다.
/// 글 한 줄로 적은 `asIs` 는 그대로 쓴다. 보일 것이 없으면 None
pub(super) fn as_is_summary(as_is: &Value) -> Option<String> {
    if let Some(text) = as_is.as_str() {
        let text = text.trim();
        return (!text.is_empty()).then(|| text.to_string());
    }
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let inner = as_is.get("internal");
    // 안쪽(internal)을 먼저 보고, 없으면 바깥 칸을 본다
    let pick = |key: &str| text(inner.and_then(|i| i.get(key))).or_else(|| text(as_is.get(key)));
    let joined = [text(as_is.get("method")), text(as_is.get("path"))].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let file = pick("file").or_else(|| text(as_is.get("source")));
    let line = inner.and_then(|i| i.get("line")).or_else(|| as_is.get("line")).and_then(Value::as_u64).filter(|n| *n > 0);
    let handler = pick("handler");
    let place = file.map(|f| match line {
        Some(n) => format!("{f}:{n}"),
        None => f,
    });
    let place = match (place, handler) {
        (Some(p), Some(h)) => Some(format!("{p} · {h}")),
        (Some(p), None) => Some(p),
        (None, Some(h)) => Some(h),
        (None, None) => None,
    };
    let disposition = text(as_is.get("disposition"));
    if joined.is_empty() && place.is_none() {
        return None;
    }
    let mut out = joined;
    if let Some(p) = place {
        out = if out.is_empty() { format!("({p})") } else { format!("{out} ({p})") };
    }
    if let Some(d) = disposition {
        out = format!("{out} · {d}");
    }
    Some(out)
}

impl ReviewView {
    pub(super) fn right(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let total = self.comments().count();
        let tab = |id: &'static str, label: String, which: RightTab, cx: &mut Context<Self>| {
            Button::new(id).label(label).selected(self.right_tab == which).on_click(cx.listener(move |this, _, _, cx| {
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
                div().px_2().py_2().border_b_1().border_color(border).child(
                    ButtonGroup::new("review-details").small().ghost()
                        .child(tab("right-comments", if total > 0 { format!("코멘트 {total}") } else { "코멘트".into() }, RightTab::Comments, cx))
                        .child(tab("right-flow", "호출 흐름".into(), RightTab::Flow, cx))
                        .child(tab("right-items", "화면 항목".into(), RightTab::Items, cx)),
                ),
            )
            .child(div().id("right-pane").flex_1().min_h_0().overflow_y_scroll().child(pane))
    }

    /// 그 항목에 코멘트를 다는 단추. 코멘트를 달 수 있을 때만 있다
    fn comment_button(&self, id: impl Into<ElementId>, label: &'static str, target: Target, cx: &mut Context<Self>) -> Option<Button> {
        self.can_comment().then(|| {
            let button = if label == "코멘트" {
                icon_button(id, IconName::Plus, "이 항목에 코멘트").xsmall().accessibility_label(format!("{} 코멘트 추가", target.label))
            } else {
                Button::new(id).xsmall().ghost().icon(IconName::Plus).label(label)
            };
            button.on_click(cx.listener(move |this, _, window, cx| {
                this.pick_target(target.clone(), None, window, cx);
            }))
        })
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
        // 다른 버전을 보는 중(진행 중 세션): 고른 세션의 코멘트는 읽기만 한다(작업본을 보며 확정한 코멘트를 참고할 수 있게). 그 버전으로 돌아가는 단추를 둔다
        if let Some(session) = self.session.as_ref().filter(|s| s.status == "open" && !self.session_on_version() && self.can_write_comments()) {
            let id = session.id.clone();
            return card()
                .child(div().text_sm().child(format!("{} 세션입니다. 현재 버전에서는 읽기만 할 수 있습니다.", session.version_id)))
                .child(ui::row().child(Button::new("back-to-session-version").xsmall().label(format!("{}에서 코멘트 달기", session.version_id)).on_click(cx.listener(move |this, _, _, cx| this.select_session(Some(id.clone()), cx)))));
        }
        // 코멘트를 달 수 없으면 할 일을 보인다(웹 검토 화면의 안내와 같은 문구)
        if let Some(hint) = self.comment_hint() {
            let mut b = card().child(div().text_sm().text_color(muted).child(hint));
            if let Some(session) = self.session.as_ref().filter(|s| s.status == "shared")
                && self.can(perm::DESIGN_WORK)
            {
                let id = session.id.clone();
                b = b.child(ui::row().child(Button::new("next-work").xsmall().primary().label(format!("{}에서 반영하기", menu_label("work"))).on_click(cx.listener(move |this, _, _, cx| this.go_work_with(id.clone(), cx)))));
            }
            return b;
        }
        let Some(target) = &self.target else {
            let mut row = h_flex().gap_2().flex_wrap();
            if self.showing_screen()
                && let Some(t) = self.target_screen() {
                    row = row.children(self.comment_button("comment-screen", "화면 전체", t, cx));
                }
            let general = self.target_of("general", "GENERAL", "화면에 속하지 않는 의견", "");
            row = row.children(self.comment_button("comment-general", "전체 의견", general, cx));
            return card()
                .when(self.mode == ReviewMode::Demo, |el| el.child(div().text_sm().text_color(muted).child("코멘트 모드(2)에서 대상을 선택하세요.")))
                .child(row);
        };

        let choice = |prefix: &'static str, options: &[&'static str], current: usize, set: fn(&mut Self, usize), cx: &mut Context<Self>| {
            ButtonGroup::new(prefix).xsmall().children(options.iter().enumerate().map(|(ix, label)| {
                Button::new((prefix, ix)).label(*label).selected(ix == current).on_click(cx.listener(move |this, _, _, cx| {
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
        let is_api_target = matches!(target.kind.as_str(), "interface" | "api-field" | "entity") || self.mode == ReviewMode::Backend;
        let mut b = card()
            .child(div().text_xs().font_semibold().child(match &self.editing {
                Some(e) => format!("{} 수정", e.comment),
                None => "새 코멘트".into(),
            }))
            .child(self.target_row(target, cx))
            // 고치던 글을 저장하지 않은 채 다른 대상을 골랐을 때: 버리고 옮길지 묻는다(같은 대상을 한 번 더 눌러도 옮긴다)
            .children(self.pending_target.as_ref().map(|(t, _)| {
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child(format!("새로 고른 대상 {} · 고치던 글은 아직 저장하지 않았습니다", t.id)))
                    .child(Button::new("take-pending-target").xsmall().label("고치던 글 버리고 옮기기").on_click(cx.listener(|this, _, window, cx| this.take_pending_target(window, cx))))
            }))
            .children(about.map(|a| div().text_xs().text_color(muted).child(a)))
            .child(Textarea::new(&self.text))
            .child(ui::row().flex_wrap()
                .child(choice("kind", KINDS, self.kind, |this, ix| this.kind = ix, cx))
                // 내부용 보기 권한이 없으면 발언자는 늘 고객이다.
                .children(self.internal_permission().then(|| choice("speaker", SPEAKERS, self.speaker, |this, ix| this.speaker = ix, cx))))
            // API·필드·데이터 모델 빠른 문구. 웹 검토 화면과 같은 목록(core)을 쓴다
            .children((is_api_target && self.show_presets).then(|| {
                h_flex().gap_1().flex_wrap().children(API_COMMENT_PRESETS.iter().enumerate().map(|(ix, preset)| {
                    Button::new(("api-preset", ix)).xsmall().ghost().label(preset.label).on_click(cx.listener(move |this, _, window, cx| {
                        this.show_presets = false;
                        this.kind = KINDS.iter().position(|k| *k == preset.kind).unwrap_or(0);
                        // 빠른 문구는 우리 쪽이 쓰는 글이다(내부용 보기 권한이 있는 사람)
                        this.speaker = this.speaker_default();
                        // 쓰던 글이 있으면 줄을 바꿔 덧붙인다
                        let cur = this.text.read(cx).value().trim().to_string();
                        let next = if cur.is_empty() { preset.text.to_string() } else { format!("{cur}\n{}", preset.text) };
                        this.text.update(cx, |state, cx| state.set_value(next, window, cx));
                        cx.notify();
                    }))
                }))
            }));
        // 내부 메모 표시도 발언자 고르기와 같은 기준(내부용 보기 권한)으로 둔다. 보낼 때도 이 권한이 있을 때만 싣는다
        if self.internal_permission() {
            b = b.child(Switch::new("internal").label("내부 메모 · 회의용에서 숨김").checked(self.internal).on_change(cx.listener(|this, value: &bool, _, cx| {
                this.internal = *value;
                cx.notify();
            })));
        }
        b.children(self.error.as_ref().map(|e| error_banner(e, cx))).child(
            ui::row()
                .child(Button::new("submit-comment").small().primary().label(if self.editing.is_some() { "저장" } else { "등록" }).tooltip("⌘ Enter").disabled(self.busy).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
                .child(Button::new("cancel-comment").small().ghost().label("취소").on_click(cx.listener(|this, _, window, cx| this.cancel_draft(window, cx))))
                .child(div().flex_1())
                .children(is_api_target.then(|| disclosure("api-presets", self.show_presets).label("빠른 문구").on_click(cx.listener(|this, _, _, cx| {
                    this.show_presets = !this.show_presets;
                    cx.notify();
                })))),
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
                    .child(kind_badge(&c.kind, cx))
                    .child(chip(c.speaker.clone(), cx))
                    .children((!author.is_empty()).then(|| div().text_xs().text_color(muted).child(author)))
                    .children(c.internal.then(|| kind_badge("내부", cx)))
                    .children((!c.include).then(|| kind_badge("공유 제외", cx)))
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
            let status = field("status");
            let refs: Vec<String> = r.get("refs").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let mut reply_box = v_flex()
                .mt_1()
                .gap_1()
                .p_2()
                .rounded(px(4.))
                .border_1()
                .border_color(cx.theme().border)
                .child(h_flex().gap_2().items_center().child(kind_badge(&status, cx)).children((!version.is_empty()).then(|| div().text_xs().text_color(muted).child(format!("반영 버전 {version}")))))
                .child(div().text_xs().child(field("note")));
            if !refs.is_empty() {
                reply_box = reply_box.child(h_flex().gap_1().flex_wrap().children(refs.into_iter().map(|rf| tone_badge(rf, Tone::Blue, cx))));
            }
            card = card.child(reply_box);
        }
        // 확정 세션의 API·필드·데이터 모델 코멘트: 그 코멘트를 근거로 작업본 계약을 고친다(내부용 보기의 설계 작업자).
        // 버전을 바꿔도 세션은 읽기 전용으로 남으므로, 작업본에서 코멘트를 보며 고칠 수 있다
        if self.internal_view && self.can(perm::DESIGN_WORK) && self.session.as_ref().is_some_and(|s| basis_ready(&s.status, c)) {
            let for_basis = c.clone();
            card = card.child(
                h_flex().gap_1().child(
                    Button::new(("c-basis", ix))
                        .xsmall()
                        .label("근거로 계약 편집")
                        .tooltip("작업본 계약을 고치고 이 코멘트를 근거로 기록합니다.")
                        .on_click(cx.listener(move |this, _, _, cx| this.edit_contract_with(&for_basis, cx))),
                ),
            );
        }
        if self.can_edit(c) {
            let (for_edit, id) = (c.clone(), c.id.clone());
            let armed = self.delete_armed.as_deref() == Some(c.id.as_str());
            card = card.child(
                h_flex()
                    .gap_1()
                    .child(Button::new(("c-edit", ix)).xsmall().ghost().label("수정").on_click(cx.listener(move |this, _, window, cx| this.edit(&for_edit, window, cx))))
                    .child({
                        let del = Button::new(("c-del", ix)).xsmall().label(self.delete_label(&c.id)).tooltip("지운 코멘트는 되돌릴 수 없습니다").on_click(cx.listener(move |this, _, _, cx| this.delete(id.clone(), cx)));
                        if armed { del.danger() } else { del.ghost() }
                    }),
            );
            // 한 번 누른 뒤: 웹의 확인 창과 같은 경고를 보인다(5초 안에 한 번 더 누르면 지운다)
            if armed {
                card = card.child(div().text_xs().text_color(cx.theme().danger).child(delete_warning(&c.id)));
            }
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
        // 읽을 세션이 없을 때는 위의 안내만 남긴다.
        if self.session.is_none() {
            return pane;
        }
        let screen = self.screen.clone().unwrap_or_default();
        let kind_filter = self.comment_kind_filter.map(|ix| KINDS[ix]);
        let list: Vec<&Comment> = self
            .comments()
            .filter(|c| self.all_screens || c.target.screen == screen)
            .filter(|c| kind_filter.is_none_or(|k| c.kind == k))
            .collect();
        if self.comments().next().is_some() {
            pane = pane.child(
                ui::row().px_3().py_2().flex_wrap()
                    .child(ButtonGroup::new("comment-scope").xsmall()
                        .child(Button::new("scope-screen").label("이 화면").selected(!self.all_screens).on_click(cx.listener(|this, _, _, cx| {
                            this.all_screens = false;
                            cx.notify();
                        })))
                        .child(Button::new("scope-all").label("전체").selected(self.all_screens).on_click(cx.listener(|this, _, _, cx| {
                            this.all_screens = true;
                            cx.notify();
                        }))))
                    .child(div().text_xs().text_color(muted).child(format!("{}건", list.len())))
                    .child(div().flex_1())
                    .child(disclosure("comment-kind-filter", self.show_kind_filter).label(kind_filter.unwrap_or("모든 종류")).tooltip("코멘트 종류 필터").on_click(cx.listener(|this, _, _, cx| {
                        this.show_kind_filter = !this.show_kind_filter;
                        cx.notify();
                    }))),
            );
            if self.show_kind_filter {
                let kinds = std::iter::once(None).chain((0..KINDS.len()).map(Some));
                pane = pane.child(h_flex().gap_1().flex_wrap().px_3().pb_2().children(kinds.enumerate().map(|(ix, kind)| {
                    let label = kind.map(|i| KINDS[i]).unwrap_or("모든 종류");
                    Button::new(("kf", ix)).xsmall().ghost().label(label).selected(self.comment_kind_filter == kind).on_click(cx.listener(move |this, _, _, cx| {
                        this.comment_kind_filter = kind;
                        this.show_kind_filter = false;
                        cx.notify();
                    }))
                })));
            }
        }
        if list.is_empty() {
            let text = if self.comments().next().is_none() {
                "아직 코멘트가 없습니다."
            } else if kind_filter.is_some() {
                "선택한 종류의 코멘트가 없습니다."
            } else {
                "이 화면에는 코멘트가 없습니다."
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
            .child(div().p_3().child(note("설계상 호출 순서입니다. 실제 서버 기록과 다를 수 있습니다.", cx)))
            .child(div().px_3().child(Switch::new("follow-flow").label("화면 조작 시 자동으로 열기").checked(self.follow_flow).on_change(cx.listener(|this, value: &bool, _, cx| {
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
        let dark = cx.theme().background.l < 0.5;
        let done_bg: Hsla = if dark { rgb(0x431c0d).into() } else { rgb(0xfff3ea).into() };
        let done_border: Hsla = if dark { rgb(0x9a3412).into() } else { rgb(0xf3c6a8).into() };
        let done_fg: Hsla = if dark { rgb(0xfdba74).into() } else { rgb(0xc2410c).into() };
        let on_bg: Hsla = rgb(0xc2410c).into();
        let on_fg: Hsla = rgb(0xffffff).into();
        let on_sub: Hsla = rgb(0xffe1cf).into();

        let mut diagram = v_flex().gap_1().m_3().p_2().rounded(px(8.)).border_1().border_color(border);
        let mut ix = 0usize;
        for (group, nodes) in model.diagram() {
            diagram = diagram.child(div().pt_1().text_xs().font_semibold().text_color(muted).child(group));
            let mut row = h_flex().gap_1().flex_wrap();
            for node in nodes {
                let hit = reached.iter().find(|(n, _, _)| *n == node.id);
                let is_on = hit.is_some_and(|h| h.2);
                let is_done = hit.is_some() && !is_on;
                let target = self.target_of(node.kind, node.id.clone(), format!("{} {}", node.label, node.sub).trim().to_string(), "");
                let can_comment = self.can_comment();
                let mut head_row = h_flex().gap_1().items_center().child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .when(is_on, |d| d.text_color(on_fg))
                        .when(is_done, |d| d.text_color(done_fg))
                        .child(node.label.clone()),
                );
                if let Some(h) = hit {
                    head_row = head_row.child(
                        div()
                            .flex_shrink_0()
                            .min_w(px(16.))
                            .h(px(16.))
                            .px(px(4.))
                            .rounded(px(999.))
                            .bg(rgb(0x1c2632))
                            .text_xs()
                            .font_semibold()
                            .text_color(rgb(0xffffff))
                            .text_center()
                            .child(h.1.to_string()),
                    );
                }
                let mut cell = v_flex()
                    .id(("node", ix))
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_on { on_bg } else if is_done { done_border } else { border })
                    .when(is_done, |d| d.bg(done_bg))
                    .when(is_on, |d| d.bg(on_bg))
                    .child(head_row);
                if !node.sub.is_empty() {
                    cell = cell.child(div().text_xs().text_color(if is_on { on_sub } else { muted }).child(node.sub.clone()));
                }
                if can_comment {
                    cell = cell.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_target(target.clone(), None, window, cx);
                    }));
                }
                row = row.child(cell);
                ix += 1;
            }
            diagram = diagram.child(row);
        }
        pane = pane.child(diagram);

        match current {
            Some(a) => pane = pane.child(self.action_card(a, cx)),
            None => pane = pane.child(div().p_3().child(note("화면에서 서버 호출이 필요한 동작을 실행하세요.", cx))),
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
        let act_id_for_src = a.id.clone();
        let can_open_src = self.internal_view && self.can(perm::DESIGN_INTERNAL);
        let mut card = v_flex().gap_2().p_3().border_t_1().border_color(border).child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().flex_1().min_w_0().text_sm().font_semibold().child(a.label.clone()))
                .children(can_open_src.then(|| {
                    Button::new("flow-action-src")
                        .xsmall()
                        .ghost()
                        .icon(IconName::FileText)
                        .label("영역 코드")
                        .tooltip("이 호출 동작과 연결된 API·스크립트 영역을 엽니다")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.emit(OpenSourceModal(this.source_context_for_item(act_id_for_src.clone(), true)));
                        }))
                }))
                .child(icon_button("replay-flow", IconName::RotateCw, "다시 재생").xsmall().on_click(cx.listener(|this, _, _, cx| this.replay_flow(cx)))),
        );
        if !a.trigger.is_empty() {
            card = card.child(div().text_xs().text_color(muted).child(a.trigger.clone()));
        }
        if !a.access.is_empty() {
            card = card.child(h_flex().gap_2().items_start().child(mono("권한", cx)).child(div().flex_1().min_w_0().text_xs().child(a.access.clone())));
        }
        if let Some(f) = function {
            let target = self.target_of("function", f.id.clone(), f.name.clone(), "");
            card = card.child(h_flex().gap_2().items_center().child(mono("기능", cx)).child(div().flex_1().min_w_0().text_xs().child(format!("{} {}", f.id, f.name))).children(self.comment_button("flow-function", "코멘트", target, cx)));
        }
        match interface {
            Some(i) => {
                let if_id_for_src = i.id.clone();
                let target = self.target_of("interface", i.id.clone(), format!("{} {}", i.method, i.path), "");
                card = card
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(mono("인터페이스", cx))
                            .child(div().flex_1().min_w_0().text_xs().child(format!("{} {}", i.id, i.name)))
                            .children(can_open_src.then(|| {
                                icon_button("flow-if-src", IconName::FileText, "이 API 계약 영역 코드 열기")
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.emit(OpenSourceModal(this.source_context_for_item(if_id_for_src.clone(), true)));
                                    }))
                            }))
                            .children(self.comment_button("flow-interface", "코멘트", target, cx)),
                    )
                    .child(div().px_2().py_1().rounded(px(4.)).border_1().border_color(border).text_xs().font_semibold().child(format!("{} {}", i.method, i.path)));
                // 기존 코드의 대응(방식·경로와 코드 위치)은 내부용 보기에서만 보인다(회의용 보기에는 서버도 위치를 보내지 않는다)
                if let Some(summary) = i.as_is.as_ref().filter(|_| self.internal_view).and_then(as_is_summary) {
                    card = card.child(h_flex().gap_1().items_center().child(tone_badge("AS-IS", Tone::Indigo, cx)).child(div().flex_1().min_w_0().text_xs().text_color(muted).child(summary)));
                }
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
                body = body.child(h_flex().gap_1().flex_wrap().children(st.rules.iter().map(|id| {
                    let status = model.rules.iter().find(|r| &r.id == id).map(|r| r.status.as_str()).unwrap_or("");
                    tone_badge(id.clone(), tone_for_label(status), cx)
                })));
            }
            // 내부용 보기: 다루는 데이터, 감사 기록, 설계 메모
            if self.internal_view
                && let Some(inner) = &st.internal {
                    let lines: Vec<String> = [(!inner.data.is_empty()).then(|| format!("데이터: {}", inner.data.join(", "))), (!inner.audit.is_empty()).then(|| format!("감사 기록: {}", inner.audit)), (!inner.note.is_empty()).then(|| inner.note.clone())].into_iter().flatten().collect();
                    if !lines.is_empty() {
                        body = body.child(internal_box(lines.join("\n")));
                    }
                }
            let target = self.target_of("flow-step", format!("{}#{}", a.id, i + 1), format!("{} {}단계 {}", a.label, i + 1, node.map(|n| n.label).unwrap_or_default()), st.text.clone());
            card = card.child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .p_1()
                    .rounded(px(6.))
                    .when(on, |d| d.bg(accent))
                    .when(!shown, |d| d.opacity(0.4))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(20.))
                            .h(px(20.))
                            .rounded(px(999.))
                            .bg(if on { rgb(0xc2410c) } else { rgb(0x1c2632) })
                            .text_xs()
                            .font_semibold()
                            .text_color(rgb(0xffffff))
                            .text_center()
                            .child((i + 1).to_string()),
                    )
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
        let (Some(model), Some(screen)) = (&self.model, self.current_screen().filter(|_| self.showing_screen())) else {
            return v_flex().child(div().p_3().child(note("왼쪽에서 화면을 선택하세요.", cx)));
        };
        let mut pane = v_flex();

        // 화면
        let mut head = v_flex()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(border)
            .child(h_flex().gap_2().items_center().child(mono(screen.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().font_semibold().child(screen.title.clone())).children(self.target_screen().and_then(|t| self.comment_button("items-screen", "코멘트", t, cx))))
            .child(div().text_sm().child(screen.desc.clone()));
        if !screen.as_is_source.is_empty() && self.internal_view {
            head = head.child(h_flex().gap_1().items_center().child(tone_badge("AS-IS", Tone::Indigo, cx)).child(div().text_xs().text_color(muted).child(screen.as_is_source.clone())));
        }
        // 미리보기의 상태 선택과 중복하지 않는다. 검토표를 열어 미리보기가 가려진 경우에만 여기서 바꾼다.
        if self.reviewing && screen.states.len() > 1 {
            head = head.child(h_flex().gap_1().flex_wrap().children(screen.states.iter().enumerate().map(|(ix, st)| {
                let id = st.id.clone();
                let current = self.screen_state == st.id || (self.screen_state.is_empty() && ix == 0);
                Button::new(("state", ix)).xsmall().label(st.label.clone()).selected(current).on_click(cx.listener(move |this, _, _, cx| this.set_screen_state(id.clone(), cx)))
            })));
        }
        pane = pane.child(head).child(section_title(format!("화면 항목 {}개", screen.elements.len()), cx));

        let screen_id = screen.id.clone();
        let can_open_src = self.internal_view && self.can(perm::DESIGN_INTERNAL);
        for (ix, e) in screen.elements.iter().enumerate() {
            let hover_id = e.id.clone();
            let el_id_for_src = e.id.clone();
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
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(mono(e.id.clone(), cx))
                        .child(div().flex_1().min_w_0().text_sm().font_semibold().child(e.label.clone()))
                        .child(chip(e.kind.clone(), cx))
                        .children(can_open_src.then(|| {
                            icon_button(("e-src", ix), IconName::FileText, "이 항목의 마크업·명세 영역 열기")
                                .xsmall()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.emit(OpenSourceModal(this.source_context_for_item(el_id_for_src.clone(), false)));
                                }))
                        }))
                        .children(self.comment_button(("e-comment", ix), "코멘트", target, cx)),
                )
                .child(div().text_sm().child(e.desc.clone()));
            if self.internal_view
                && let Some(memo) = memo {
                    item = item.child(internal_box(format!("내부 메모: {memo}")));
                }
            let mut links = h_flex().gap_1().flex_wrap().items_center();
            if !e.function.is_empty() {
                links = links.child(chip(e.function.clone(), cx));
            }
            if !e.action.is_empty() {
                let act_id = e.action.clone();
                let sc_id = screen_id.clone();
                links = links.child(Button::new(("e-act", ix)).xsmall().ghost().icon(IconName::Play).label(e.action.clone()).tooltip("호출 흐름 보기").on_click(cx.listener(move |this, _, _, cx| this.play(act_id.clone(), sc_id.clone(), true, cx))));
            }
            links = links.children(e.rules.iter().map(|id| {
                let status = model.rules.iter().find(|r| &r.id == id).map(|r| r.status.as_str()).unwrap_or("");
                tone_badge(id.clone(), tone_for_label(status), cx)
            }));
            if !e.function.is_empty() || !e.rules.is_empty() || !e.action.is_empty() {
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
                    .child(h_flex().gap_2().items_center().child(kind_badge(&r.status, cx)).child(mono(r.id.clone(), cx)).child(div().flex_1().min_w_0().text_sm().font_semibold().child(r.name.clone())).children(self.comment_button(("rule-comment", ix), "코멘트", target, cx)))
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
