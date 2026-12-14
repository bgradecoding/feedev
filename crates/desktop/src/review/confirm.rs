//! 검토 · 확정. 회의에서 적은 코멘트를 한 표로 보고, 공유하지 않을 것을 빼고, 확정해 공유한다.
//! 기존 도구에서는 화면 위에 뜨는 넓은 대화상자였다. 여기서는 웹뷰를 감추고 가운데에 그린다.

use gpui_kit::component::{input::Input, switch::Switch};

use super::*;
use crate::ui::error_banner;

impl ReviewView {
    pub(super) fn review_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let Some(s) = &self.session else {
            return div().flex_1().p_6().child(note("검토할 세션을 선택하세요.", cx)).into_any_element();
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
                    None => "반영을 시작하기 전까지 공유를 취소할 수 있습니다.".into(),
                };
                format!("{at} 공유 완료 · 읽기 전용. {work}")
            }
            "discarded" => {
                if s.discard_reason.is_empty() {
                    "폐기한 세션입니다.".into()
                } else {
                    format!("폐기한 세션입니다. 사유: {}", s.discard_reason)
                }
            }
            _ => "공유할 코멘트를 확인하세요. 확정하면 작업자에게 전달됩니다.".into(),
        };

        let mut body = v_flex().gap_3().p_4();
        body = body.child(
            v_flex().gap_1()
                .child(div().text_lg().font_semibold().child(s.title.clone()))
                .child(div().text_xs().text_color(muted).child(format!("{} · {} · {} · 참석 {attendees} · 담당 {}", s.id, s.version_id, s.date, s.owner)))
                .child(div().text_sm().child(banner)),
        );
        // 확정·공유한 뒤의 다음 단계: [설계 작업]에서 이 세션을 에이전트에게 맡긴다 → 화면 확인 뒤 새 버전 → 처리 결과
        if s.status == "shared" {
            if self.can(perm::DESIGN_WORK) {
                let id = s.id.clone();
                body = body.child(
                    ui::row().flex_wrap()
                        .child(Button::new("go-work").small().primary().label("설계 작업에서 반영하기").on_click(cx.listener(move |this, _, _, cx| this.go_work_with(id.clone(), cx))))
                        .child(note("반영 후 새 버전과 처리 결과를 남기세요. 고객에게도 보입니다.", cx)),
                );
            } else {
                body = body.child(note("설계 작업 담당자가 반영합니다.", cx));
            }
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
        }
        // 양옆 패널이 열린 좁은 창에서도 본문이 읽히도록 대상과 코멘트에 가로폭을 모두 준다.
        for (ix, c) in rows.into_iter().enumerate() {
            let author = c.author.as_ref().and_then(|a| a.name.clone()).unwrap_or_default();
            let (target_id, target_rest) = target_line(&c.target, None);
            let id_inc = c.id.clone();
            let editable = self.can_edit(c);
            let armed = editable && self.delete_armed.as_deref() == Some(c.id.as_str());
            let expanded = editable && self.review_meta.as_deref() == Some(c.id.as_str());
            let mut meta = h_flex().gap_2().items_center().flex_wrap()
                .child(div().text_xs().font_semibold().child(c.id.clone()))
                .children((!author.is_empty()).then(|| div().text_xs().text_color(muted).child(author)))
                .children(c.internal.then(|| kind_badge("내부", cx)))
                .children((!c.include).then(|| kind_badge("공유 제외", cx)));
            if editable {
                let id = c.id.clone();
                meta = meta.child(
                    disclosure(("rv-meta", ix), expanded)
                        .label(format!("{} · {}", c.kind, c.speaker))
                        .tooltip(if self.internal_permission() { "종류 및 발언자 변경" } else { "종류 변경" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review_meta = (!expanded).then(|| id.clone());
                            cx.notify();
                        })),
                );
            } else {
                meta = meta.child(kind_badge(&c.kind, cx)).child(div().text_xs().text_color(muted).child(c.speaker.clone()));
            }
            meta = meta.child(div().flex_1()).child(
                Switch::new(("rv-inc", ix))
                    .small()
                    .label("공유")
                    .accessibility_label(format!("{} 공유 대상", c.id))
                    .checked(c.include)
                    .disabled(!(open && self.can(perm::COMMENT_MODERATE)))
                    .on_change(cx.listener(move |this, value: &bool, _, cx| this.set_include(id_inc.clone(), *value, cx))),
            );
            let mut row = v_flex().gap_1().py_3().border_t_1().border_color(border).child(meta);
            if expanded {
                let mut choices = ui::row().flex_wrap()
                    .child(ButtonGroup::new(("rv-kinds", ix)).xsmall().children(KINDS.iter().enumerate().map(|(ki, k)| {
                        let id = c.id.clone();
                        let value = (*k).to_string();
                        Button::new(("rv-k", ix * 10 + ki)).label(*k).selected(c.kind == *k).on_click(cx.listener(move |this, _, _, cx| this.set_comment_meta(id.clone(), Some(value.clone()), None, cx)))
                    })));
                // 발언자는 내부용 보기 권한이 있는 사람만 바꾼다.
                if self.internal_permission() {
                    choices = choices.child(ButtonGroup::new(("rv-speakers", ix)).xsmall().children(SPEAKERS.iter().enumerate().map(|(si, sp)| {
                        let id = c.id.clone();
                        let value = (*sp).to_string();
                        Button::new(("rv-sp", ix * 10 + si)).label(*sp).selected(c.speaker == *sp).on_click(cx.listener(move |this, _, _, cx| this.set_comment_meta(id.clone(), None, Some(value.clone()), cx)))
                    })));
                }
                row = row.child(choices);
            }
            row = row
                .child(div().text_xs().text_color(muted).child(format!("{target_id} · {target_rest}")))
                .child(div().text_sm().child(c.text.clone()));
            if editable {
                let for_edit = c.clone();
                let id = c.id.clone();
                let del = Button::new(("rv-del", ix)).xsmall().label(self.delete_label(&c.id)).tooltip("지운 코멘트는 되돌릴 수 없습니다").on_click(cx.listener(move |this, _, _, cx| this.delete(id.clone(), cx)));
                row = row.child(
                    h_flex().gap_1().flex_wrap()
                        .child(Button::new(("rv-edit", ix)).xsmall().ghost().label("수정").on_click(cx.listener(move |this, _, window, cx| this.edit(&for_edit, window, cx))))
                        .child(if armed { del.danger() } else { del.ghost() }),
                );
                if armed {
                    row = row.child(div().text_xs().text_color(cx.theme().danger).child(delete_warning(&c.id)));
                }
            }
            body = body.child(row);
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
                b = b.child(note("세션 기록과 확정본으로 병합 요청을 만듭니다. 저장소에서 승인해야 병합됩니다.", cx));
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
