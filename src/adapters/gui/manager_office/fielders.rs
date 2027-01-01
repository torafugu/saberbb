use super::{Office, candidates, player_picker::PlayerPicker, tr};
use crate::domain::{
    shared::player::Position,
    strategy::manager_office::{BattingOrder, BenchRole, BenchRoles},
};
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

pub(super) fn bench_preferences(
    team: u16,
    office: &Office,
    order: &BattingOrder,
    bench: &BenchRoles,
    disabled: bool,
    on_change: Callback<BenchRoles>,
) -> Element {
    rsx! {
        h2 { {tr("控え選手の優先順位")} }
        div { class: "manager-office-reserves",
            for (role, name, id) in [
                (BenchRole::LeftHitter, "代打（左打ち）", "pinch-left"),
                (BenchRole::RightHitter, "代打（右打ち）", "pinch-right"),
                (BenchRole::Runner, "代走", "runner"),
                (BenchRole::Catcher, "守備固め（捕手）", "catcher"),
                (BenchRole::Infielder, "守備固め（内野手）", "infield"),
                (BenchRole::Outfielder, "守備固め（外野手）", "outfield"),
            ] {
                fieldset { key: "{id}",
                    legend { {tr(name)} }
                    for index in 0..role.limit() {
                        {
                            let slots = bench.slots(role);
                            let selected = slots.get(index).copied().flatten();
                            let selection = bench.clone();
                            let choices = candidates(office, Position::PH, selected,
                                slots.iter().flatten().copied().chain(order.0.iter().filter_map(|slot| slot.player)))
                                .into_iter()
                                .filter(|(id, _)| office.players.iter().any(|p| p.info.id == *id && role.eligible(p)))
                                .collect();
                            rsx! {
                                div { class: "manager-office-pick", key: "{index}",
                                    span { "{index + 1}" }
                                    PlayerPicker {
                                        id: "office-{id}-{index}", team, disabled, selected, empty: tr("未指定"),
                                        label: format!("{} {}", tr(name), index + 1), candidates: choices,
                                        on_select: move |player| {
                                            let mut next = selection.clone();
                                            next.set(role, index, player);
                                            on_change.call(next);
                                        },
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

pub(super) fn lineup(
    team: u16,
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
                                    div { class: "manager-office-fielder", key: "{position:?}", style: "grid-area: {area};",
                                        span { "{label}" }
                                        PlayerPicker {
                                            id: "office-fielder-{position:?}", team, disabled, label, selected: slot.player, empty: tr("自動"),
                                            candidates: candidates(office, position, slot.player, order.0.iter().filter_map(|slot| slot.player)),
                                            on_select: move |player| {
                                                let mut next = selection.clone();
                                                next.0[index].player = player;
                                                on_change.call(next);
                                            },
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
                p { class: "muted", {tr("候補リストで選手名を右クリックすると、選手の詳細情報が別ウィンドウに表示されます。")} }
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
