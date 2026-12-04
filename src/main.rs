use termicrab::ui;

use gpui::*;
use gpui_component::Root;
use ui::root::RootView;

fn main() {
    // russh and the file dialogs need a Tokio reactor. GPUI polls its own
    // tasks on the main thread, so SSH work is `tokio::spawn`ed from those
    // tasks. Entering the runtime here makes `tokio::spawn` available.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start tokio");
    let _guard = runtime.enter();

    Application::new().run(|cx: &mut App| {
        gpui_component::init(cx);

        let bounds = WindowBounds::centered(size(px(1100.), px(700.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("termicrab")),
                    ..TitlebarOptions::default()
                }),
                ..WindowOptions::default()
            },
            |window, cx| {
                let view = cx.new(|cx| RootView::new(window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .unwrap();
    });
}
