mod chat;
mod commands;
mod connection;
mod runtime;
mod session;
mod store;
mod workspace;

use gpui_kit::*;

actions!(zedpilot, [Quit]);

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,zedpilot=debug".into()),
        )
        .init();
    // Start the IO runtime before any window exists.
    runtime::rt();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::sync_system_appearance(None, cx);

            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
            cx.set_menus(vec![Menu {
                name: "Zedpilot".into(),
                items: vec![MenuItem::action("Quit Zedpilot", Quit)],
                disabled: false,
            }]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1240.), px(820.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Zedpilot".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(760.), px(480.))),
                ..Default::default()
            };
            if let Err(err) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| workspace::Workspace::new(window, cx))
            }) {
                tracing::error!("failed to open window: {err:#}");
                cx.quit();
            }
            cx.activate(true);
        });
}
