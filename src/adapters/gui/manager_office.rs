use super::{
    blocking,
    locale::{bilingual, tr},
    management::Controller,
    tables::ErrorPanel,
    teams::{RosterTab, farm_summary},
};
use crate::{
    application::management::{
        change_registration,
        manager_office::{self, Change, Office, Records},
    },
    domain::{
        registration::LIMIT,
        shared::{injury::PlayerInjury, player::Position},
        strategy::manager_office::{
            BattingOrder, PINCH_HITTERS,
        },
    },
};
use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Rotation,
    Order,
    Registration,
}

mod fielders;
mod fielders_policy;
mod pitching;
mod player_picker;
use player_picker::{OpenPlayerPicker, PlayerPicker};

#[component]
pub(super) fn ManagerOffice(team: u16) -> Element {
    let mut tab = use_signal(|| Tab::Rotation);
    let mut open_picker = use_context_provider(|| OpenPlayerPicker(Signal::new(None))).0;
    rsx! {
        div { onmousedown: move |_| open_picker.set(None),
            div { class: "tabs", role: "group", aria_label: tr("監督室"),
                for (choice, id, label) in [
                    (Tab::Rotation, "office-rotation", "投手起用"),
                    (Tab::Order, "office-batting-order", "野手起用"),
                    (Tab::Registration, "office-registration", "一軍・二軍の入れ替え"),
                ] {
                    button { id, class: if tab() == choice { "active" } else { "" },
                        aria_pressed: tab() == choice, onclick: move |_| {
                            open_picker.set(None);
                            tab.set(choice);
                        }, {tr(label)}
                    }
                }
            }
            OfficeEditor { team, tab: tab() }
        }
    }
}

#[component]
fn OfficeEditor(team: u16, tab: Tab) -> Element {
    let controller = use_context::<Controller>();
    let mode = use_context::<super::app::GameMode>();
    let mut data =
        use_resource(
            move || async move { blocking(move || manager_office::load(team, true)).await },
        );
    let mut pitching = use_signal(|| None::<pitching::Draft>);
    let mut batting = use_signal(|| None::<BattingOrder>);
    let mut pinch_draft = use_signal(|| None::<[Option<i64>; PINCH_HITTERS]>);
    let mut fielders_draft = use_signal(|| None::<fielders_policy::Draft>);
    let mut position_tab = use_signal(|| RosterTab::Pitchers);
    let mut first_team = use_signal(|| true);
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut saved = use_signal(|| None::<Tab>);
    let edit_order = use_callback(move |order: BattingOrder| {
        batting.set(Some(order));
        saved.set(None);
    });
    let disabled = controller.state.read().busy || (mode.saving)() || saving() || data.pending();
    let mut save = move |change: Change| {
        if disabled || saving() {
            return;
        }
        saving.set(true);
        saved.set(None);
        error.set(None);
        let save_policy = matches!(&change, Change::Fielders { policy: Some(_), .. });
        spawn(async move {
            match blocking(move || manager_office::save(team, change)).await {
                Ok(()) => {
                    match tab {
                        Tab::Rotation => pitching.set(None),
                        Tab::Order => {
                            batting.set(None);
                            pinch_draft.set(None);
                            if save_policy {
                                fielders_draft.set(None);
                            }
                        }
                        Tab::Registration => {}
                    }
                    saved.set(Some(tab));
                    data.restart();
                }
                Err(message) => error.set(Some(message)),
            }
            saving.set(false);
        });
    };
    let mut transfer = move |id, promote| {
        if disabled || saving() {
            return;
        }
        saving.set(true);
        error.set(None);
        spawn(async move {
            error.set(
                blocking(move || change_registration(team, id, promote))
                    .await
                    .err(),
            );
            data.restart();
            saving.set(false);
        });
    };
    let state = data.read();
    let office = match state.as_ref() {
        None => return rsx! { p { class: "loading", {tr("選手を読み込み中…")} } },
        Some(Err(message)) => return rsx! { ErrorPanel { message: message.clone() } },
        Some(Ok(value)) => value,
    };

    rsx! {
        if saving() || data.pending() { span { class: "loading", {tr("選手を読み込み中…")} } }
        if let Some(message) = error() { ErrorPanel { message } }
        if saved() == Some(tab) {
            p { role: "status", {tr("設定を保存しました")} }
        }
        match tab {
            Tab::Rotation => rsx! {
                pitching::Editor {
                    team, draft: pitching, disabled,
                    roster: candidates(office, Position::P, None, std::iter::empty()),
                    rotation: office.plan.rotation.clone(),
                    settings: office.bullpen,
                    on_save: move |change| save(change),
                    on_edit: move |_| saved.set(None),
                }
            },
            Tab::Order => {
                let initial_policy = office.fielders;
                let draft = fielders_draft().unwrap_or_else(|| fielders_policy::Draft::new(initial_policy));
                let policy = draft.policy;
                let valid_policy = draft.valid();
                let edit_policy = Callback::new(move |change: fielders_policy::Change| {
                    let mut next = fielders_draft.peek().clone().unwrap_or_else(|| fielders_policy::Draft::new(initial_policy));
                    change(&mut next);
                    fielders_draft.set(Some(next));
                    saved.set(None);
                });
                let selected_order = batting().or_else(|| office.plan.order.clone());
                let has_order = selected_order.is_some();
                let mut order = selected_order.unwrap_or_default();
                for slot in &mut order.0 {
                    slot.player = slot.player.filter(|id| office.players.iter().any(|p| p.info.id == *id && p.can_play(slot.position)));
                }
                let pinch_hitters = pinch_draft().unwrap_or_else(|| {
                    let mut slots = [None; PINCH_HITTERS];
                    for (slot, &id) in slots.iter_mut().zip(&office.plan.pinch_hitters) {
                        *slot = office.players.iter().any(|p| p.info.id == id && p.can_play(Position::PH)).then_some(id);
                    }
                    slots
                });
                rsx! {
                    section { class: "panel manager-office-fielders",
                        div { class: "toolbar",
                            button { id: format!("office-auto-order"), disabled: disabled || !valid_policy,
                                onclick: move |_| {
                                    saving.set(true);
                                    error.set(None);
                                    saved.set(None);
                                    spawn(async move {
                                        match blocking(move || manager_office::recommend_order(team, policy)).await {
                                            Ok(order) => batting.set(Some(order)),
                                            Err(message) => error.set(Some(message)),
                                        }
                                        saving.set(false);
                                    });
                                }, {tr("自動設定")} }
                            button { id: format!("office-reset-order"), disabled, onclick: move |_| save(Change::Fielders {
                                order: None,
                                pinch_hitters: pinch_hitters.into_iter().flatten().collect(),
                                policy: None,
                            }), {tr("デフォルトに戻す")} }
                        }
                        {fielders::lineup(team, office, &order, disabled, edit_order)}
                        fieldset { class: "manager-office-pinch",
                            legend { {tr("代打の優先順位")} }
                            for index in 0..PINCH_HITTERS {
                                div { class: "manager-office-pick", key: "{index}",
                                    span { "{index + 1}" }
                                    PlayerPicker {
                                        id: "office-pinch-{index}", team, disabled, selected: pinch_hitters[index], empty: tr("未指定"),
                                        label: format!("{} {}", tr("代打の優先順位"), index + 1),
                                        candidates: candidates(office, Position::PH, pinch_hitters[index], pinch_hitters.iter().flatten().copied()),
                                        on_select: move |player| {
                                            let mut next = pinch_hitters;
                                            next[index] = player;
                                            pinch_draft.set(Some(next));
                                            saved.set(None);
                                        },
                                    }
                                }
                            }
                        }
                    }
                    {fielders_policy::parameters(&draft, disabled, edit_policy)}
                    div { class: "manager-office-actions",
                        button { id: format!("office-save-order"), disabled: disabled || !valid_policy,
                            onclick: move |_| save(Change::Fielders {
                                order: has_order.then(|| order.clone()),
                                pinch_hitters: pinch_hitters.into_iter().flatten().collect(),
                                policy: fielders_draft.peek().as_ref().map(|draft| draft.policy),
                            }), {tr("保存")} }
                    }
                }
            }
            Tab::Registration => {
                let first = first_team();
                let board = &office.board;
                let count = board.active.len();
                rsx! {
                    section { class: "panel",
                        div { class: "tabs roster-tabs",
                            div { class: "roster-positions", role: "group", aria_label: tr("守備位置"),
                                for (group, id, label) in RosterTab::PLAYERS {
                                    button { id: "office-position-{id}", class: if position_tab() == group { "active" } else { "" },
                                        aria_pressed: position_tab() == group, onclick: move |_| position_tab.set(group), {tr(label)} }
                                }
                            }
                            div { class: "roster-tiers", role: "group", aria_label: tr("登録"),
                            button { id: format!("office-first"), aria_pressed: first, class: if first { "active" } else { "" },
                                onclick: move |_| first_team.set(true), {tr("一軍")} " {count} / {LIMIT}" }
                            button { id: format!("office-farm"), aria_pressed: !first, class: if !first { "active" } else { "" },
                                onclick: move |_| first_team.set(false), {tr("二軍")} }
                            }
                        }
                        if !board.missing.is_empty() {
                            p { role: "alert", {tr("試合に必要な選手を一軍に登録してください")}
                                for position in &board.missing { "　" {position.long().to_string()} }
                            }
                        }
                        div { class: "table-scroll", table {
                            thead { tr {
                                th { {tr("選手")} }
                                th { {tr("守備位置")} }
                                th {
                                    {tr("今季の一軍成績")}
                                    if let Some(records) = &office.records { " ({records.season})" }
                                }
                                if !first { th { {tr("二軍成績")} } }
                                th { {tr("備考")} }
                                th { {tr("登録")} }
                            } }
                            tbody {
                                for player in &office.players {
                                    {
                                        let id = player.info.id;
                                        let eligible_on = board.locked.get(&id);
                                        let full = !first && count >= LIMIT;
                                        let protected = first && board.protected.contains(&id);
                                        rsx! {
                                            if position_tab().includes(player.defense_skills.position) && board.active.contains(&id) == first && eligible_on != Some(&PlayerInjury::NEVER) {
                                                tr { key: "{id}", id: "office-player-{id}",
                                                    th { scope: "row", {player.info.full_name()} }
                                                    td { {player.defense_skills.position.long().to_string()} }
                                                    td { {official_summary(office.records.as_ref(), id, player.defense_skills.position)} }
                                                    if !first {
                                                        td { {office.records.as_ref().and_then(|r| r.farm.get(&id)).copied().map_or_else(|| "—".into(), farm_summary)} }
                                                    }
                                                    td {
                                                        if let Some(date) = eligible_on { {tr("再登録可能日")} " {date}" }
                                                        if protected { {tr("交代要員なし")} }
                                                    }
                                                    td {
                                                        button { id: "roster-move-{id}", class: "roster-move",
                                                            title: if full { tr("一軍の登録枠が満員です") } else { String::new() },
                                                            disabled: disabled || protected || full || (!first && eligible_on.is_some()),
                                                            onclick: move |_| transfer(id, !first),
                                                            {tr(if first { "二軍へ" } else { "一軍へ" })}
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } }
                    }
                }
            }
        }
    }
}

fn policy_field(
    id: String,
    label: String,
    value: String,
    step: &'static str,
    disabled: bool,
    invalid: bool,
    mut changed: impl FnMut(String) + 'static,
) -> Element {
    rsx! {
        label { class: "policy-field",
            "{label}"
            input { id, r#type: "number", value, step, disabled, aria_invalid: invalid,
                oninput: move |event| changed(event.value()),
            }
        }
    }
}

fn official_summary(records: Option<&Records>, id: i64, position: Position) -> String {
    let Some(records) = records else {
        return "—".into();
    };
    if position == Position::P {
        let Some(s) = records.pitching.get(&id) else {
            return "—".into();
        };
        let innings = crate::application::viewing::format_innings(s.outs);
        let era = s.earned_runs.filter(|_| s.outs > 0).map_or_else(
            || "—".into(),
            |runs| format!("{:.2}", 27.0 * f64::from(runs) / f64::from(s.outs)),
        );
        return bilingual(
            format!(
                "{}登板 {innings}回 防御率 {era} {}勝{}敗 {}S",
                s.games, s.wins, s.losses, s.saves
            ),
            format!(
                "{} G {innings} IP {era} ERA {}–{} {} SV",
                s.games, s.wins, s.losses, s.saves
            ),
        );
    }
    if let Some(s) = records.batting.get(&id) {
        let average = if s.ab == 0 {
            "—".into()
        } else {
            crate::application::viewing::decimal_rate(f64::from(s.ba))
        };
        return bilingual(
            format!(
                "{}試合 {}打席 打率 {average} {}本 {}打点",
                s.games, s.pa, s.homerun, s.rbi
            ),
            format!(
                "{} G {} PA {average} AVG {} HR {} RBI",
                s.games, s.pa, s.homerun, s.rbi
            ),
        );
    }
    "—".into()
}

fn candidates(
    office: &Office,
    position: Position,
    current: Option<i64>,
    selected: impl Iterator<Item = i64>,
) -> Vec<(i64, String)> {
    let selected: std::collections::HashSet<_> = selected.collect();
    office
        .players
        .iter()
        .filter_map(|player| {
            let id = player.info.id;
            let active = office.board.active.contains(&id);
            (player.can_play(position)
                && (current == Some(id) || (active && !selected.contains(&id))))
            .then(|| {
                let name = player.info.full_name();
                (
                    id,
                    if active {
                        name
                    } else {
                        format!("{name} ({})", tr("二軍"))
                    },
                )
            })
        })
        .collect()
}
