mod ui;

use termicrab::{host, ssh, vault};

use gpui::*;
use gpui_component::Root;
use ui::unlock::UnlockEvent;
use ui::{HostListView, UnlockView};

enum AppState {
    Locked(Entity<UnlockView>),
    Unlocked(Entity<HostListView>),
}

struct RootView {
    state: AppState,
}

impl RootView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let unlock_view = cx.new(|cx| UnlockView::new(window, cx));
        cx.subscribe_in(&unlock_view, window, Self::on_unlock_event)
            .detach();
        Self {
            state: AppState::Locked(unlock_view),
        }
    }

    fn on_unlock_event(
        &mut self,
        _emitter: &Entity<UnlockView>,
        event: &UnlockEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let UnlockEvent::Unlocked(vault) = event;
        let host_list = cx.new(|cx| HostListView::new(vault.clone(), window, cx));
        self.state = AppState::Unlocked(host_list);
        cx.notify();
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let child = match &self.state {
            AppState::Locked(view) => view.clone().into_any_element(),
            AppState::Unlocked(view) => view.clone().into_any_element(),
        };
        div().size_full().child(child)
    }
}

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
