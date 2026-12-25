#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backend;
mod monitor;
mod preferences;
mod updater;
mod views;

use app::DeskMeshApp;
use gpui_kit::*;

gpui_kit::actions!(deskmesh, [Quit]);

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new(
                if cfg!(target_os = "macos") {
                    "cmd-q"
                } else {
                    "ctrl-q"
                },
                Quit,
                None,
            )]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let mut initial = size(px(1160.), px(764.));
            if let Some(display) = cx.primary_display() {
                let area = display.visible_bounds().size;
                initial.width = initial.width.min(area.width);
                initial.height = initial.height.min(area.height - px(40.));
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, initial, cx))),
                window_min_size: Some(size(px(760.), px(520.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("DeskMesh".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos")
                        .then_some(point(px(18.), px(16.))),
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| DeskMeshApp::new(window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
