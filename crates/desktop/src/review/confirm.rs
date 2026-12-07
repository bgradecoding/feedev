//! 검토 · 확정. 회의에서 적은 코멘트를 한 표로 보고, 공유하지 않을 것을 빼고, 확정해 공유한다.
//! 기존 도구에서는 화면 위에 뜨는 넓은 대화상자였다. 여기서는 웹뷰를 감추고 가운데에 그린다.

use gpui_kit::component::{input::Input, switch::Switch};

use super::*;
use crate::ui::{chip, error_banner};

impl ReviewView {
    pub(super) fn review_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let Some(s) = &self.session else {
            return div().flex_1().p_6().child(note("세션을 고르면 검토할 수 있습니다", cx)).into_any_element();
        };
        let open = s.status == "open";
        let included = s.comments.iter().filter(|c| c.include).count();
        let attendees = if s.attendees.is_empty() { "(적지 않음)" } else { s.attendees.as_str() };

        let banner = match s.status.as_str() {
            "shared" => {
                let at = s.shared_at.as_deref().and_then(|iso| chrono::DateTime::parse_from_rfc3339(iso).ok()).map(|t| t.with_timezone(&chrono::Local).format("%-m. %-d. %H:%M").to_string()).unwrap_or_default();
                let work = match &s.responses {
                    Some(r) => {
                        let plan = r.get("plan").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).unwrap_or("진행 중");
                        let version = r.get("resultVersion").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(|v| format!(" · 결과 버전 {v}")).unwrap_or_default();
                        format!("반영 작업: {plan}{version}")
                    }
                    None => "반영 작업을 시작하기 전이라면 [공유 취소]로 되돌릴 수 있습니다.".into(),
                };
                format!("{at}에 확정해 공유한 세션입니다. 공유한 내용은 고칠 수 없습니다. {work}")
            }
            "discarded" => {
                if s.discard_reason.is_empty() {
                    "폐기한 세션입니다.".into()
                } else {
                    format!("폐기한 세션입니다. 사유: {}", s.discard_reason)
                }
            }
            _ => "회의에서 적은 코멘트를 검토합니다. 내용을 고치거나 공유에서 뺀 뒤 [피드백 확정 및 공유]를 누르면 이 버전 기준의 확정본이 작업자에게 전달됩니다. 그 전에는 전달되지 않습니다.".into(),
        };

        let mut body = v_flex().gap_3().p_4();
        body = body
            .child(v_flex().gap_1().child(div().text_lg().font_semibold().child(format!("{} · {}", s.id, s.title))).child(div().text_sm().text_color(muted).child(format!("기준 버전 {} · 회의 일자 {} · 참석 {attendees} · 검토·확정 담당 {}", s.version_id, s.date, s.owner))))
            .child(div().px_3().py_2().rounded(px(4.)).border_1().border_color(if s.status == "shared" { cx.theme().success } else { border }).text_sm().child(banner));
        // 확정·공유한 뒤의 다음 단계: [설계 작업]에서 이 세션을 에이전트에게 맡긴다 → 화면 확인 뒤 새 버전 → 처리 결과
        if s.status == "shared" {
            let mut next = v_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(4.))
                .border_1()
                .border_color(border)
                .child(div().text_sm().font_semibold().child(if self.just_shared.as_deref() == Some(s.id.as_str()) { "확정해 공유했습니다. 다음 단계" } else { "다음 단계" }))
                .child(div().text_sm().child(format!("1) [설계 작업]에서 {} 를 에이전트에게 맡겨 설계에 반영 → 2) [설계 검토]에서 작업본을 확인한 뒤 새 버전 만들기 → 3) 코멘트마다 처리 결과 적기(고객에게 보입니다)", s.id)));
            if self.can(perm::DESIGN_WORK) {
                let id = s.id.clone();
                next = next.child(ui::row().child(Button::new("go-work").small().primary().label(format!("[설계 작업]에서 {} 맡기기", s.id)).on_click(cx.listener(move |this, _, _, cx| this.go_work_with(id.clone(), cx)))));
            } else {
                next = next.child(note("반영은 설계 작업 권한이 있는 담당자가 합니다.", cx));
            }
            body = body.child(next);
        }
        if let Some(err) = &self.error {
            body = body.child(error_banner(err, cx));
        }
        // 내부 메모 · 공유 제외 코멘트가 가려져 있으면 확정 전에 알린다(가려진 채로 확정하면 검토하지 않은 것이 전달되거나 빠진다)
        if !self.internal_view
            && let Some(hidden) = hidden_in_meeting_note(&s.comments)
        {
            body = body.child(note(hidden, cx));
        }
        if s.hidden_internal > 0 {
            body = body.child(note(format!("내부 메모 {}건은 이 계정의 권한으로는 보이지 않습니다.", s.hidden_internal), cx));
        }

        let rows: Vec<&Comment> = self.comments().collect();
        let (count_line, empty_text) = review_counts(self.internal_view, &s.comments);
        if rows.is_empty() {
            body = body.child(note(empty_text, cx));
        } else {
            let head = |label: &'static str, w: f32| div().w(px(w)).flex_shrink_0().text_xs().text_color(muted).child(label);
            body = body.child(h_flex().gap_3().px_2().pb_1().border_b_1().border_color(border).child(head("공유", 56.)).child(head("번호", 96.)).child(head("대상", 210.)).child(head("종류 · 발언", 180.)).child(div().flex_1().text_xs().text_color(muted).child("내용")).child(head("", 150.)));
        }
        for (ix, c) in rows.into_iter().enumerate() {
            let author = c.author.as_ref().and_then(|a| a.name.clone()).unwrap_or_default();
            let (target_id, target_rest) = target_line(&c.target, None);
            let (id_inc, id_del, for_edit) = (c.id.clone(), c.id.clone(), c.clone());
            let editable = self.can_edit(c);
            let armed = editable && self.delete_armed.as_deref() == Some(c.id.as_str());
            // [삭제]를 한 번 누르면 '한 번 더 눌러 지우기'로 길어지므로 자리를 넉넉히 둔다
            let mut actions = v_flex().w(px(150.)).flex_shrink_0().gap_1();
            if editable {
                actions = actions.child(
                    h_flex().gap_1().child(Button::new(("rv-edit", ix)).xsmall().ghost().label("수정").on_click(cx.listener(move |this, _, window, cx| this.edit(&for_edit, window, cx)))).child({
                        let del = Button::new(("rv-del", ix)).xsmall().label(self.delete_label(&c.id)).tooltip("지운 코멘트는 되돌릴 수 없습니다").on_click(cx.listener(move |this, _, _, cx| this.delete(id_del.clone(), cx)));
                        if armed { del.danger() } else { del.ghost() }
                    }),
                );
                // 한 번 누른 뒤: 웹의 확인 창과 같은 경고(5초 안에 한 번 더 누르면 지운다)
                if armed {
                    actions = actions.child(div().text_xs().text_color(cx.theme().danger).child(delete_warning(&c.id)));
                }
            }
            // 발언자는 내부용 보기 권한이 있는 사람만 바꾼다(없는 사람의 코멘트는 서버가 늘 '고객'으로 적는다)
            let kind_speaker = if editable {
                let id_k = c.id.clone();
                let id_sp = c.id.clone();
                let speakers = if self.internal_permission() {
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .children(SPEAKERS.iter().enumerate().map(|(si, sp)| {
                            let cid = id_sp.clone();
                            let val = (*sp).to_string();
                            Button::new(("rv-sp", ix * 10 + si)).xsmall().label(*sp).selected(c.speaker == *sp).on_click(cx.listener(move |this, _, _, cx| this.set_comment_meta(cid.clone(), None, Some(val.clone()), cx)))
                        }))
                        .into_any_element()
                } else {
                    chip(c.speaker.clone(), cx).into_any_element()
                };
                v_flex()
                    .w(px(180.))
                    .flex_shrink_0()
                    .gap_1()
                    .child(h_flex().gap_1().flex_wrap().children(KINDS.iter().enumerate().map(|(ki, k)| {
                        let cid = id_k.clone();
                        let val = (*k).to_string();
                        Button::new(("rv-k", ix * 10 + ki)).xsmall().label(*k).selected(c.kind == *k).on_click(cx.listener(move |this, _, _, cx| this.set_comment_meta(cid.clone(), Some(val.clone()), None, cx)))
                    })))
                    .child(speakers)
            } else {
                v_flex().w(px(180.)).flex_shrink_0().gap_1().child(kind_badge(&c.kind, cx)).child(chip(c.speaker.clone(), cx))
            };
            body = body.child(
                h_flex()
                    .gap_3()
                    .px_2()
                    .py_2()
                    .items_start()
                    .border_b_1()
                    .border_color(border)
                    .when(!c.include, |d| d.opacity(0.55))
                    .child(div().w(px(56.)).flex_shrink_0().child(Switch::new(("rv-inc", ix)).checked(c.include).disabled(!(open && self.can(perm::COMMENT_MODERATE))).on_change(cx.listener(move |this, value: &bool, _, cx| this.set_include(id_inc.clone(), *value, cx)))))
                    .child(v_flex().w(px(96.)).flex_shrink_0().gap_1().child(div().text_xs().font_semibold().child(c.id.clone())).children((!author.is_empty()).then(|| div().text_xs().text_color(muted).child(author))).children(c.internal.then(|| kind_badge("내부", cx))))
                    .child(v_flex().w(px(210.)).flex_shrink_0().child(div().text_xs().text_color(muted).child(target_id)).child(div().text_xs().child(target_rest)))
                    .child(kind_speaker)
                    .child(div().flex_1().min_w_0().text_sm().child(c.text.clone()))
                    .child(actions),
            );
        }

        body = body.child(div().text_sm().text_color(muted).child(count_line));
        body = body.child(self.session_actions(s, included, cx));
        div().id("review-table").flex_1().min_h_0().overflow_y_scroll().child(body).into_any_element()
    }

    /// 확정·공유, 공유 취소, 폐기, 저장소에 올리기. 되돌리기 어려운 것은 한 번 더 묻는다
    fn session_actions(&self, s: &Session, included: usize, cx: &mut Context<Self>) -> Div {
        let mut b = v_flex().gap_2();
        if let Some(action) = self.confirm {
            let (text, ok) = match action {
                "share" => (format!("기준 버전 {} · 코멘트 {}건 중 {included}건을 확정해 공유합니다. 공유한 뒤에는 이 세션의 코멘트를 고칠 수 없습니다.", s.version_id, s.comments.len()), "확정 및 공유"),
                "unshare" => ("공유를 취소하고 세션을 다시 엽니다. 코멘트를 고친 뒤 다시 확정할 수 있습니다.".to_string(), "공유 취소"),
                _ => ("이 세션의 피드백을 없던 것으로 합니다. 코멘트 기록은 남지만 반영 대상에서 빠집니다. 되돌릴 수 없습니다.".to_string(), "세션 폐기"),
            };
            b = b.child(div().text_sm().child(text));
            if action == "discard" {
                b = b.child(div().max_w(px(420.)).child(Input::new(&self.reason)));
            }
            return b.child(ui::row().child(Button::new("confirm-ok").small().primary().label(ok).disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| this.session_action(action, cx)))).child(Button::new("confirm-cancel").small().ghost().label("그만두기").on_click(cx.listener(|this, _, _, cx| {
                this.confirm = None;
                cx.notify();
            }))));
        }
        let ask = |id: &'static str, label: &'static str, action: &'static str, primary: bool, disabled: bool, cx: &mut Context<Self>| {
            let button = Button::new(id).small().label(label).disabled(disabled).on_click(cx.listener(move |this, _, _, cx| {
                this.confirm = Some(action);
                cx.notify();
            }));
            if primary { button.primary() } else { button }
        };
        let mut row = h_flex().gap_2().flex_wrap();
        if s.status == "open" {
            row = row.child(ask("share", "피드백 확정 및 공유", "share", true, included == 0 || self.busy, cx));
        }
        if s.status == "shared" && s.responses.is_none() {
            row = row.child(ask("unshare", "공유 취소", "unshare", false, self.busy, cx));
        }
        if s.status != "discarded" {
            row = row.child(ask("discard", "세션 폐기", "discard", false, self.busy, cx));
        }
        b = b.child(row);
        if s.status == "open" && included == 0 {
            b = b.child(note("공유할 코멘트가 없으면 확정할 수 없습니다", cx));
        }

        // 저장소에 올리기: 확정했거나, 확정했다가 폐기한 세션. 기준 가지에 바로 올리지 않고 병합 요청을 만든다
        if self.from_git && s.status != "open" {
            let published = s.publication.as_ref();
            if let Some(p) = published {
                let done = if p.change_url.is_empty() { format!("가지 {} 에 올림", p.branch) } else { format!("가지 {} 에 올리고 병합 요청 {} 을 만듦", p.branch, p.change_number) };
                b = b.child(note(format!("{done} · {}", p.published_by), cx));
                if !p.error.is_empty() {
                    b = b.child(div().text_xs().text_color(cx.theme().danger).child(p.error.clone()));
                }
            }
            let label = match published {
                None => "저장소에 올리기",
                Some(p) if p.change_url.is_empty() => "병합 요청 다시 만들기",
                Some(_) => "바뀐 내용 다시 올리기",
            };
            let mut actions = h_flex().gap_2().flex_wrap().child(Button::new("publish").small().label(if self.busy { "올리는 중" } else { label }).disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.publish(cx))));
            if let Some(url) = published.map(|p| p.change_url.clone()).filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
                actions = actions.child(Button::new("open-change").small().ghost().label("병합 요청 열기").on_click(move |_, _, cx| cx.open_url(&url)));
            }
            b = b.child(actions);
            if published.is_none() {
                b = b.child(note("저장소의 새 가지에 세션 기록과 확정본을 올리고 병합 요청을 만듭니다. 합치는 것은 호스트에서 사람이 승인합니다.", cx));
            }
        }
        b
    }
}

/// 검토·확정 표 아래의 건수 줄과, 보일 코멘트가 없을 때의 글. 웹 검토 표(shell.js renderReview)와 같은 셈이다:
/// 내부용 보기는 전체 · 공유 대상 · 제외를 세고, 회의용 보기는 보이는 코멘트만 세고 숨긴 것(내부 메모 · 공유 제외)은 그 수만 적는다
pub(super) fn review_counts(internal_view: bool, comments: &[Comment]) -> (String, &'static str) {
    let included = comments.iter().filter(|c| c.include).count();
    if internal_view {
        return (format!("코멘트 {}건 · 공유 대상 {included}건 · 제외 {}건", comments.len(), comments.len() - included), "이 세션에는 코멘트가 없습니다.");
    }
    let shown = comments.iter().filter(|c| super::shown_in_view(false, c)).count();
    let hidden = comments.len() - shown;
    let line = if hidden > 0 { format!("코멘트 {shown}건 · 회의용 보기에서 숨김 {hidden}건") } else { format!("코멘트 {shown}건") };
    (line, if hidden > 0 { "회의용 보기에 보일 코멘트가 없습니다." } else { "이 세션에는 코멘트가 없습니다." })
}
