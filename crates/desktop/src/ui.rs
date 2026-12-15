//! 화면들이 함께 쓰는 조각.

use std::collections::BTreeSet;

use gpui_kit::component::{ActiveTheme as _, IconName, button::{Button, ButtonVariants as _}, h_flex, v_flex};
use gpui_kit::*;
#[allow(unused_imports)]
use gpui_kit::component::{Sizable as _, StyledExt as _};

use crate::client::Res;

/// 서버 요청처럼 기다리는 일을 뒤쪽에서 하고, 끝나면 화면 상태를 고친다.
pub fn run<V: 'static, T: Send + 'static>(cx: &mut Context<V>, job: impl FnOnce() -> Res<T> + Send + 'static, done: impl FnOnce(&mut V, Res<T>, &mut Context<V>) + 'static) {
    let task = cx.background_executor().spawn(async move { job() });
    cx.spawn(async move |this, cx| {
        let res = task.await;
        this.update(cx, |this, cx| {
            done(this, res, cx);
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// `run` 과 같되, 끝난 뒤에 창이 필요한 일(입력 칸 비우기 등)을 할 때 쓴다.
pub fn run_in<V: 'static, T: Send + 'static>(window: &mut Window, cx: &mut Context<V>, job: impl FnOnce() -> Res<T> + Send + 'static, done: impl FnOnce(&mut V, Res<T>, &mut Window, &mut Context<V>) + 'static) {
    let task = cx.background_executor().spawn(async move { job() });
    cx.spawn_in(window, async move |this, cx| {
        let res = task.await;
        this.update_in(cx, |this, window, cx| {
            done(this, res, window, cx);
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// 이름표가 위에 붙은 입력 칸
pub fn field(label: &str, input: impl IntoElement, cx: &App) -> Div {
    v_flex().gap_1().child(div().text_sm().text_color(cx.theme().muted_foreground).child(label.to_string())).child(input)
}

pub fn error_banner(message: &str, cx: &App) -> Div {
    div().px_3().py_2().rounded(cx.theme().radius).border_1().border_color(cx.theme().danger).text_sm().text_color(cx.theme().danger).child(message.to_string())
}

pub fn note(message: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(message.into())
}

/// 섹션 제목과 현재 펼침 상태를 읽어 주는 단추. 열린 섹션은 각 화면의 집합에 보관한다.
pub fn disclosure<V: 'static>(key: &'static str, label: impl Into<SharedString>, open: bool, cx: &Context<V>, sections: fn(&mut V) -> &mut BTreeSet<&'static str>) -> Button {
    let label = label.into();
    let (icon, state) = if open { (IconName::ChevronDown, "펼쳐짐") } else { (IconName::ChevronRight, "접힘") };
    Button::new(key).small().ghost().icon(icon).accessibility_label(format!("{label}, {state}")).label(label).on_click(cx.listener(move |this, _, _, cx| {
        let expanded = sections(this);
        if !expanded.remove(key) {
            expanded.insert(key);
        }
        cx.notify();
    }))
}

/// 작은 표식(역할, 상태)
pub fn chip(label: impl Into<SharedString>, cx: &App) -> Div {
    div().px_2().py_0p5().rounded(px(999.)).border_1().border_color(cx.theme().border).text_xs().text_color(cx.theme().muted_foreground).child(label.into())
}

/// 강조 표식(활성 상태, 추천, 세션 오버라이드 표시)
pub fn accent_chip(label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded(px(999.))
        .bg(cx.theme().accent)
        .border_1()
        .border_color(cx.theme().primary)
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(label.into())
}

/// 단축키 배지(`⌘K`, `⌘,`, `⌘B`, `⌥M` 등)
pub fn shortcut_badge(keys: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.))
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(keys.into())
}

/// 성공·안내 배너
pub fn info_banner(message: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(cx.theme().radius)
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
        .text_sm()
        .text_color(cx.theme().foreground)
        .child(message.into())
}

/// 제목이 있는 한 쪽. 내용이 길면 세로로 민다.
pub fn page(id: &'static str, title: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll().p_6().flex().flex_col().gap_4().child(div().text_xl().font_semibold().child(title.into())).text_color(cx.theme().foreground)
}

pub fn row() -> Div {
    h_flex().gap_2().items_center()
}

/// 표의 한 줄처럼 쓰는 칸막이 줄
pub fn list_row(cx: &App) -> Div {
    h_flex().gap_3().items_center().px_3().py_2().border_b_1().border_color(cx.theme().border)
}
