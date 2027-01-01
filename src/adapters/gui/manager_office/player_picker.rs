use super::super::teams::window;
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct OpenPlayerPicker(pub Signal<Option<String>>);

#[component]
pub(super) fn PlayerPicker(
    id: String,
    team: u16,
    label: String,
    empty: String,
    selected: Option<i64>,
    disabled: bool,
    candidates: Vec<(i64, String)>,
    on_select: EventHandler<Option<i64>>,
) -> Element {
    let mut open = use_context::<OpenPlayerPicker>().0;
    let mut active = use_signal(|| 0);
    let selected_candidate = candidates
        .iter()
        .enumerate()
        .find(|(_, (player, _))| Some(*player) == selected);
    let selected_index = selected_candidate.map_or(0, |(index, _)| index + 1);
    let value = selected_candidate.map_or(empty.as_str(), |(_, (_, name))| name.as_str());
    let list_id = format!("choices-{id}");
    let last = candidates.len();
    let current = (!disabled && open.read().as_deref() == Some(id.as_str())).then(|| active());
    let choices = std::iter::once((None, empty.as_str()))
        .chain(
            candidates
                .iter()
                .map(|(id, name)| (Some(*id), name.as_str())),
        )
        .collect::<Vec<_>>();
    let keyboard_choices: Vec<_> = choices.iter().map(|(id, _)| *id).collect();
    let key_trigger = id.clone();
    let click_trigger = id.clone();
    let select_trigger = id.clone();
    let select = use_callback(move |player| {
        if open.peek().as_deref() != Some(select_trigger.as_str()) {
            return;
        }
        open.set(None);
        if player != selected {
            on_select.call(player);
        }
    });
    let active_id = current
        .and_then(|index| choices.get(index))
        .map(|(player, _)| option_id(&id, *player));
    rsx! {
        div { class: "office-player-picker",
            onmousedown: move |event| event.stop_propagation(),
            onkeydown: move |event| {
                if disabled {
                    return;
                }
                let current = (open.peek().as_deref() == Some(key_trigger.as_str())).then(|| *active.peek());
                let key = event.key();
                if let Some(index) = current {
                    if matches!(key, Key::Escape | Key::Tab) {
                        if key == Key::Escape {
                            event.prevent_default();
                        }
                        open.set(None);
                        return;
                    }
                    if key == Key::Enter || matches!(&key, Key::Character(text) if text == " ") {
                        event.prevent_default();
                        if let Some(&player) = keyboard_choices.get(index) {
                            select.call(player);
                        }
                        return;
                    }
                }
                let next = match key {
                    Key::ArrowDown => current.map_or(selected_index, |index| (index + 1).min(last)),
                    Key::ArrowUp => current.map_or(selected_index, |index| index.saturating_sub(1)),
                    Key::Home if current.is_some() => 0,
                    Key::End if current.is_some() => last,
                    _ => return,
                };
                event.prevent_default();
                active.set(next);
                if current.is_none() {
                    open.set(Some(key_trigger.clone()));
                }
            },
            button {
                id: id.clone(), r#type: "button", class: "office-player-trigger", disabled,
                role: "combobox", aria_label: "{label} {value}", aria_haspopup: "listbox",
                aria_expanded: current.is_some(), aria_controls: list_id.clone(),
                aria_activedescendant: active_id.clone(),
                onclick: move |_| {
                    if open.peek().as_deref() == Some(click_trigger.as_str()) {
                        open.set(None);
                    } else {
                        active.set(selected_index);
                        open.set(Some(click_trigger.clone()));
                    }
                },
                span { class: "office-player-value", "{value}" }
            }
            if let Some(current) = current {
                div { id: list_id.clone(), class: "office-player-options", role: "listbox", aria_label: label.clone(),
                    tabindex: "-1", aria_activedescendant: active_id.clone(),
                    for (index, (player, name)) in choices.into_iter().enumerate() {
                        {
                            let choice_id = option_id(&id, player);
                            let name = name.to_owned();
                            let detail_name = name.clone();
                            rsx! {
                                div {
                                    id: choice_id.clone(), key: "{choice_id}", role: "option",
                                    class: if index == current { "office-player-option active" } else { "office-player-option" },
                                    aria_label: "{name}", aria_selected: index == selected_index,
                                    onmousedown: move |event| event.prevent_default(),
                                    onclick: move |event| {
                                        if event.trigger_button().is_none_or(|button| button == MouseButton::Primary)
                                        {
                                            select.call(player);
                                        }
                                    },
                                    oncontextmenu: move |event| {
                                        if let Some(player) = player.filter(|_| window::available()) {
                                            event.prevent_default();
                                            open.set(None);
                                            window::open(team, player, &detail_name);
                                        }
                                    },
                                    "{name}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn option_id(id: &str, player: Option<i64>) -> String {
    let option = player.map_or_else(|| "empty".into(), |player| player.to_string());
    format!("choice-{id}-{option}")
}
