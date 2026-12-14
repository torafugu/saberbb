use super::super::locale::{Language, bilingual, language};
use super::{DetailTab, ErrorPanel, blocking, player_view, tr, viewing};
use dioxus::prelude::*;

// The headless harness hosts the same independent VirtualDom as the desktop window.
#[cfg(feature = "gui-tests")]
#[derive(Clone, Default)]
pub(in crate::adapters::gui) struct WindowCapture(
    pub std::rc::Rc<std::cell::RefCell<Option<VirtualDom>>>,
);

pub(in crate::adapters::gui) fn available() -> bool {
    #[cfg(feature = "gui-tests")]
    if try_consume_context::<WindowCapture>().is_some() {
        return true;
    }
    cfg!(feature = "desktop")
}

pub(in crate::adapters::gui) fn open(team: u16, id: i64, _name: &str) {
    let dom = VirtualDom::new_with_props(player_window, (team, id, language()));
    #[cfg(feature = "gui-tests")]
    if let Some(capture) = try_consume_context::<WindowCapture>() {
        capture.0.replace(Some(dom));
        return;
    }
    #[cfg(feature = "desktop")]
    {
        use dioxus::desktop::{Config, LogicalSize, WindowBuilder, window};
        let builder = WindowBuilder::new()
            .with_title(format!("SABERBB — {_name}"))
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

fn player_window((team, id, lang): (u16, i64, Language)) -> Element {
    use_context_provider(|| Signal::new(lang));
    let detail = use_signal(|| DetailTab::Abilities);
    let player = use_resource(move || {
        blocking(move || {
            let player = viewing::players(team)?
                .into_iter()
                .find(|p| p.info.id == id);
            Ok((player, viewing::roster_status(team)?))
        })
    });
    rsx! {
        style { {include_str!("../style.css")} }
        div { class: "player-window",
            match player.read().as_ref() {
                None => rsx! {p {class:"loading",{tr("選手を読み込み中…")}}},
                Some(Err(e)) => rsx! {ErrorPanel {message:e.clone()}},
                Some(Ok((None, _))) => rsx! {p {class:"empty",{bilingual("選手が見つかりません。".into(), "Player not found.".into())}}},
                Some(Ok((Some(p), status))) => player_view(p, status, 0, detail, None),
            }
        }
    }
}
