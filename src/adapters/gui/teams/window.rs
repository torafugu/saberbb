use super::super::locale::{Language, bilingual, language};
use super::{DetailTab, ErrorPanel, blocking, player_view, tr, viewing};
use dioxus::prelude::*;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;

#[derive(Clone)]
struct Selection {
    team: u16,
    id: i64,
    name: String,
    lang: Language,
}

#[derive(Clone, Default)]
struct PlayerWindow(Rc<RefCell<Option<watch::Sender<Selection>>>>);

pub(in crate::adapters::gui) fn provide_player_window() {
    let slot = use_context_provider(PlayerWindow::default);
    use_drop(move || {
        slot.0.borrow_mut().take();
    });
}

// Notify the child even when the selected player did not change.
pub(in crate::adapters::gui) fn refresh_on_change(team: Signal<Option<u16>>, refresh: Signal<u32>) {
    let slot = consume_context::<PlayerWindow>();
    use_effect(move || {
        let _ = (team(), refresh());
        if let Some(tx) = slot.0.borrow().as_ref() {
            tx.send_modify(|_| {});
        }
    });
}

// The headless harness hosts the same independent VirtualDom as the desktop window.
#[cfg(feature = "gui-tests")]
#[derive(Clone, Default)]
pub(in crate::adapters::gui) struct WindowCapture(pub Rc<RefCell<Option<VirtualDom>>>);

pub(in crate::adapters::gui) fn available() -> bool {
    #[cfg(feature = "gui-tests")]
    if try_consume_context::<WindowCapture>().is_some() {
        return true;
    }
    cfg!(feature = "desktop")
}

pub(in crate::adapters::gui) fn open(team: u16, id: i64, name: &str) {
    let slot = consume_context::<PlayerWindow>();
    let selection = Selection {
        team,
        id,
        name: name.into(),
        lang: language(),
    };
    // The child DOM owns all receivers, including while the WebView is opening.
    // A failed send means the previous window has closed.
    if slot
        .0
        .borrow()
        .as_ref()
        .is_some_and(|tx| tx.send(selection.clone()).is_ok())
    {
        return;
    }
    let (tx, rx) = watch::channel(selection);
    slot.0.replace(Some(tx));
    let dom = VirtualDom::new_with_props(player_window, rx);
    #[cfg(feature = "gui-tests")]
    if let Some(capture) = try_consume_context::<WindowCapture>() {
        capture.0.replace(Some(dom));
        return;
    }
    #[cfg(feature = "desktop")]
    {
        use dioxus::desktop::{Config, LogicalSize, window};
        let builder = super::super::branding::window_builder()
            .with_title(format!("SABERBB — {name}"))
            .with_inner_size(LogicalSize::new(1040.0, 820.0));
        let config = Config::new().with_window(builder).with_menu(None);
        let pending = window().new_window(dom, config);
        spawn(async move {
            if pending.try_resolve().await.is_err() {
                tracing::warn!("Failed to open player window for {id}");
            }
        });
    }
}

fn player_window(rx: watch::Receiver<Selection>) -> Element {
    let mut selected = use_signal(|| rx.borrow().clone());
    let mut revision = use_signal(|| 0u32);
    let mut detail = use_signal(|| DetailTab::Abilities);
    let mut lang = use_context_provider(|| Signal::new(selected.peek().lang));
    use_future(move || {
        let mut rx = rx.clone();
        async move {
            while rx.changed().await.is_ok() {
                let next = rx.borrow_and_update().clone();
                #[cfg(feature = "desktop")]
                if let Some(window) = try_consume_context::<dioxus::desktop::DesktopContext>() {
                    window.set_title(&format!("SABERBB — {}", next.name));
                    if window.is_minimized() {
                        window.set_minimized(false);
                    }
                    window.set_focus();
                }
                revision += 1;
                let current = selected.peek();
                if (current.team, current.id, current.lang) != (next.team, next.id, next.lang) {
                    drop(current);
                    lang.set(next.lang);
                    detail.set(DetailTab::Abilities);
                    selected.set(next);
                }
            }
            // The main window owns the sender. Its teardown closes this child as well.
            #[cfg(feature = "desktop")]
            if let Some(window) = try_consume_context::<dioxus::desktop::DesktopContext>() {
                window.close();
            }
        }
    });
    let player = use_resource(move || {
        let Selection { team, id, .. } = selected();
        let rev = revision();
        async move {
            let result = blocking(move || {
                let player = viewing::players(team)?
                    .into_iter()
                    .find(|p| p.info.id == id);
                Ok((player, viewing::roster_status(team)?))
            })
            .await;
            (team, id, rev, result)
        }
    });
    let Selection { team, id, name, .. } = selected();
    // A resource may still hold the previous player's result during a switch.
    let data = player.read();
    let current = data
        .as_ref()
        .filter(|(t, p, rev, _)| (*t, *p, *rev) == (team, id, revision()))
        .map(|(_, _, _, result)| result);
    rsx! {
        style { {include_str!("../style.css")} }
        div { class: "player-window", aria_label: name,
            match current {
                None => rsx! {p {class:"loading",{tr("選手を読み込み中…")}}},
                Some(Err(e)) => rsx! {ErrorPanel {message:e.clone()}},
                Some(Ok((None, _))) => rsx! {p {class:"empty",{bilingual("選手が見つかりません。".into(), "Player not found.".into())}}},
                Some(Ok((Some(p), status))) => player_view(p, status, revision(), detail, None),
            }
        }
    }
}

#[cfg(all(test, feature = "gui-tests"))]
mod tests {
    use super::*;

    #[test]
    fn player_details_lose_their_selection_sender_when_the_main_window_closes() {
        type OwnerCapture = Rc<RefCell<Option<PlayerWindow>>>;

        fn main_window() -> Element {
            provide_player_window();
            use_context_provider(|| Signal::new(Language::English));
            open(1, 2, "Player");
            consume_context::<OwnerCapture>().replace(Some(consume_context::<PlayerWindow>()));
            rsx! {}
        }

        let owner = OwnerCapture::default();
        let mut main = VirtualDom::new(main_window)
            .with_root_context(WindowCapture::default())
            .with_root_context(owner.clone());
        main.rebuild_to_vec();
        let slot = owner.borrow_mut().take().unwrap();
        let receiver = slot.0.borrow().as_ref().unwrap().subscribe();
        assert!(receiver.has_changed().is_ok());

        drop(main);
        assert!(receiver.has_changed().is_err());
    }
}
