//! FEEDEV 데스크톱 앱. 바깥(메뉴, 목록, 코멘트)은 네이티브이고, 가운데의 화면 시연만 웹뷰다.

mod agents;
mod analysis_page;
mod app;
mod client;
mod code_runner;
mod develop_page;
mod git_pages;
mod infra_page;
mod llm_client;
mod local_server;
mod local_settings;
mod model_picker;
mod pages;
mod review;
mod settings_pages;
mod source_modal;
mod ui;
mod work_page;
mod workspace;

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::*;

gpui_kit::actions!(feedev, [Quit, FollowSystemTheme]);

/// 앱 메뉴. 편집 메뉴의 항목은 시스템의 동작에 이어져 있어 가운데 웹뷰 안에서도 복사·붙여넣기가 된다
fn menus() -> Vec<Menu> {
    vec![
        Menu::new("FEEDEV").items([MenuItem::action("시스템 테마 따르기", FollowSystemTheme), MenuItem::separator(), MenuItem::action("FEEDEV 종료", Quit)]),
        Menu::new("편집").items([
            MenuItem::os_action("실행 취소", Undo, OsAction::Undo),
            MenuItem::os_action("다시 실행", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("오려 두기", Cut, OsAction::Cut),
            MenuItem::os_action("복사", Copy, OsAction::Copy),
            MenuItem::os_action("붙여넣기", Paste, OsAction::Paste),
            MenuItem::os_action("전체 선택", SelectAll, OsAction::SelectAll),
        ]),
    ]
}

fn main() {
    // Finder로 연 앱도 Homebrew·Docker Desktop 등의 도구를 찾게 PATH를 넓힌다(다른 줄기를 띄우기 전에)
    app::widen_path_for_tools();
    // Windows에서 웹뷰가 그려지려면 필요하다
    #[cfg(target_os = "windows")]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true");
    }
    // Linux의 웹뷰(WebKitGTK)는 X11 창에만 붙는다
    #[cfg(target_os = "linux")]
    let app = gpui_kit::platform::linux(WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    let app = gpui_kit::application();

    app.with_assets(gpui_kit::assets::Assets).run(|cx| {
        gpui_kit::init(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.set_menus(menus());
        // 창을 닫으면 앱을 끝낸다. 끝낼 때 이 앱이 띄운 서버도 함께 끈다
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.on_app_quit(|_| {
            // 도는 에이전트·구현 명령의 프로세스 묶음을 끝내고(앱이 닫힌 뒤에 남아 파일을 고치지 않게), 마치지 않은 실행 기록을 '멈춤'으로 마친다.
            // 기록을 먼저 닫아 두어 끝나는 도구가 '실패'로 덮지 않게 하고, 이 컴퓨터의 서버로 보내는 기록이 있으니 서버를 끄기 전에 한다
            let unfinished = client::close_open_runs();
            agents::stop_all_children();
            unfinished.finish(client::QUIT_SUMMARY, client::QUIT_WAIT);
            local_server::stop();
            async {}
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1440.), px(900.)), cx)),
            window_min_size: Some(size(px(1100.), px(700.))),
            titlebar: Some(TitlebarOptions { title: Some("FEEDEV".into()), ..component::TitleBar::title_bar_options() }),
            ..component::TitleBar::window_options()
        };
        let (window, app) = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::AppView::new(window, cx))).expect("창을 열지 못했습니다");
        let app = app.downgrade();
        cx.on_action(move |_: &FollowSystemTheme, cx| {
            // 메뉴 이벤트를 전달하는 동안에는 GPUI가 창을 빌려 쓰므로 반환한 뒤 적용한다.
            let app = app.clone();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = app.update(cx, |app, cx| app.follow_system_theme(window, cx));
                });
            });
        });
        cx.activate(true);
    });
}
