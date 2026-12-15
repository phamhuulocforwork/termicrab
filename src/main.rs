#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use termicrab::assets::TermicrabAssets;
use termicrab::singleton::{self, Instance};
use termicrab::theme;
use termicrab::ui;

use gpui_kit::gpui::*;
use ui::root::RootView;

fn main() {
    // Opt-in logging for development: `RUST_LOG=warn cargo run`. Without
    // RUST_LOG the logger stays off, so release runs are unaffected.
    if std::env::var_os("RUST_LOG").is_some() {
        env_logger::init();
    }

    // A second launch asks the running instance to focus and exits.
    let focus_requests = match singleton::acquire() {
        Instance::Secondary => return,
        Instance::Primary(rx) => Some(rx),
        Instance::Unavailable => None,
    };

    // russh and the file dialogs need a Tokio reactor. GPUI polls its own
    // tasks on the main thread, so SSH work is `tokio::spawn`ed from those
    // tasks. Entering the runtime here makes `tokio::spawn` available.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio");
    let _guard = runtime.enter();

    gpui_kit::application()
        .with_assets(TermicrabAssets)
        .run(move |cx: &mut App| {
            // gpui-kit must be initialised before anything else touches a
            // window: it installs the component globals and the Root view.
            gpui_kit::init(cx);
            theme::apply_saved_theme(cx);
            termicrab::update::cleanup_old();
            ui::update_status::init(cx);

            let bounds = WindowBounds::centered(None, size(px(1100.), px(700.)), cx);
            let (window, _root) = gpui_kit::open_window(
                WindowOptions {
                    app_id: Some("termicrab".to_string()),
                    window_bounds: Some(bounds),
                    icon: termicrab::assets::window_icon(),
                    titlebar: Some(TitlebarOptions {
                        title: Some(SharedString::from("Termicrab")),
                        ..TitlebarOptions::default()
                    }),
                    ..WindowOptions::default()
                },
                cx,
                |window, cx| cx.new(|cx| RootView::new(window, cx)),
            )
            .expect("failed to open window");

            if let Some(mut focus_requests) = focus_requests {
                cx.spawn(async move |cx| {
                    while focus_requests.recv().await.is_some() {
                        cx.update(|cx| {
                            cx.activate(true);
                            let _ = window.update(cx, |_, window, _| window.activate_window());
                        });
                    }
                })
                .detach();
            }
        });
    singleton::release();
}
