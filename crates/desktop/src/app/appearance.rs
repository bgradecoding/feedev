//! 제목 표시줄에서 로그인 전후 같은 방식으로 외관을 바꾼다.
use super::AppView;
use crate::local_settings::{self, ThemePreference};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex,
};
use gpui_kit::*;

#[cfg(target_os = "macos")]
mod macos;

impl AppView {
    pub(super) fn theme_title_bar(&self, cx: &mut Context<Self>) -> TitleBar {
        let dark = cx.theme().is_dark();
        let (icon, label) = if dark {
            (IconName::Sun, "라이트 모드로 전환")
        } else {
            (IconName::Moon, "다크 모드로 전환")
        };
        let toggle = Button::new("theme-toggle")
            .ghost()
            .small()
            .rounded(px(20.))
            .icon(icon)
            .accessibility_label(label)
            .tooltip(label)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let mode = if cx.theme().is_dark() {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                };
                let origin = match event {
                    ClickEvent::Keyboard(key) => key.bounds.center(),
                    _ => event.position(),
                };
                this.set_theme(mode, Some(origin), window, cx);
            }));
        TitleBar::new().child(
            h_flex()
                .flex_1()
                .justify_between()
                .pr_3()
                .child(div().text_sm().font_semibold().child("FEEDEV"))
                .child(toggle),
        )
    }

    pub fn follow_system_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_theme(ThemePreference::System, None, window, cx);
    }

    fn set_theme(&mut self, mode: ThemePreference, origin: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme == mode {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            self.reveal = origin.and_then(|center| macos::reveal(window, center, cx));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = origin;
        self.theme = mode;
        self.apply_theme(window, cx);
        if let Err(reason) = local_settings::save_theme(mode) {
            let _ = window.prompt(PromptLevel::Warning, "이번 실행에만 테마를 적용했습니다.", Some(&reason), &["확인"], cx);
        }
    }

    pub(super) fn apply_theme(&self, window: &Window, cx: &mut Context<Self>) {
        let mut settings = local_settings::load();
        settings.ui.theme = self.theme;
        local_settings::apply_appearance(&settings, Some(window.appearance()), cx);
        cx.notify();
    }
}
