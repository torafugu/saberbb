use super::{Office, candidates, selection_value, tr};
use crate::domain::{shared::player::Position, strategy::manager_office::BattingOrder};
use dioxus::prelude::*;

const FIELD_POSITIONS: [(Position, &str); 9] = [
    (Position::CF, "center"),
    (Position::LF, "left"),
    (Position::RF, "right"),
    (Position::SS, "shortstop"),
    (Position::SB, "second"),
    (Position::TB, "third"),
    (Position::FB, "first"),
    (Position::DH, "hitter"),
    (Position::C, "catcher"),
];

pub(super) fn lineup(
    office: &Office,
    order: &BattingOrder,
    disabled: bool,
    on_change: Callback<BattingOrder>,
) -> Element {
    rsx! {
        div { class: "manager-office-lineup",
            section {
                h2 { {tr("守備位置")} }
                div { class: "manager-office-diamond",
                    div { class: "manager-office-infield", aria_hidden: true }
                    for (position, area) in FIELD_POSITIONS {
                        if let Some((index, slot)) = order.0.iter().copied().enumerate().find(|(_, slot)| slot.position == position) {
                            {
                                let selection = order.clone();
                                let label = position.long().to_string();
                                rsx! {
                                    label { class: "manager-office-fielder", key: "{position:?}", style: "grid-area: {area};",
                                        span { "{label}" }
                                        select { id: "office-fielder-{position:?}", disabled, value: selection_value(slot.player),
                                            onchange: move |event| {
                                                let mut next = selection.clone();
                                                next.0[index].player = event.value().parse().ok();
                                                on_change.call(next);
                                            },
                                            option { value: "", selected: slot.player.is_none(), {tr("自動")} }
                                            for (id, name) in candidates(office, position, slot.player, order.0.iter().filter_map(|slot| slot.player)) {
                                                option { key: "{id}", value: "{id}", selected: slot.player == Some(id), "{name}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                p { class: "muted",
                    {tr("選手を指定しない枠や指定選手が欠場する枠には、守備位置に合う選手を自動で起用します。")}
                }
            }
            section {
                h2 { {tr("スタメン打順")} }
                table { id: "office-order-table",
                    thead { tr {
                        for label in ["打順", "守備位置", "選手", "並べ替え"] {
                            th { scope: "col", {tr(label)} }
                        }
                    } }
                    tbody {
                        for (index, slot) in order.0.iter().copied().enumerate() {
                            tr { key: "{slot.position:?}",
                                th { scope: "row", "{index + 1}" }
                                td { {slot.position.to_string()} }
                                td {
                                    {slot.player.and_then(|id| office.players.iter().find(|player| player.info.id == id))
                                        .map_or_else(|| tr("自動"), |player| player.info.full_name())}
                                }
                                td { class: "manager-office-reorder",
                                    for (direction, label, target) in [
                                        ("up", "上へ", index.checked_sub(1)),
                                        ("down", "下へ", (index + 1 < order.0.len()).then_some(index + 1)),
                                    ] {
                                        {
                                            let selection = order.clone();
                                            rsx! {
                                                button { id: "office-batting-{direction}-{index}", disabled: disabled || target.is_none(),
                                                    onclick: move |_| {
                                                        if let Some(target) = target {
                                                            let mut next = selection.clone();
                                                            next.0.swap(index, target);
                                                            on_change.call(next);
                                                        }
                                                    },
                                                    {tr(label)}
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
