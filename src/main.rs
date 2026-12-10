use termicrab::assets::TermicrabAssets;
use termicrab::settings::Settings;
use termicrab::ui;

use gpui_kit::component::Theme;
use gpui_kit::gpui::*;
use ui::root::RootView;

fn main() {
    // Opt-in logging for development: `RUST_LOG=warn cargo run`. Without
    // RUST_LOG the logger stays off, so release runs are unaffected.
    if std::env::var_os("RUST_LOG").is_some() {
        env_logger::init();
    }

    // russh and the file dialogs need a Tokio reactor. GPUI polls its own
    // tasks on the main thread, so SSH work is `tokio::spawn`ed from those
    // tasks. Entering the runtime here makes `tokio::spawn` available.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio");
    let _guard = runtime.enter();
    let settings = Settings::load();

    gpui_kit::application()
        .with_assets(TermicrabAssets)
        .run(move |cx: &mut App| {
            // gpui-kit must be initialised before anything else touches a
            // window: it installs the component globals and the Root view.
            gpui_kit::init(cx);
            // gpui-component follows the system appearance by default; apply
            // the saved choice explicitly so the first frame is already dark.
            Theme::change(settings.theme, None, cx);

            let bounds = WindowBounds::centered(None, size(px(1100.), px(700.)), cx);
            gpui_kit::open_window(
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
        });
}
