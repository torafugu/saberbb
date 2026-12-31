use super::{
    blocking,
    locale::{bilingual, tr},
    management::Controller,
    tables::ErrorPanel,
    tactics::roles::TeamPitching,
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
            BattingOrder, PINCH_HITTERS, ROTATION_SIZE, Rotation, SPOT_STARTERS,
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

const PITCHING_SLOTS: usize = ROTATION_SIZE + SPOT_STARTERS;

#[component]
pub(super) fn ManagerOffice(team: u16) -> Element {
    let mut tab = use_signal(|| Tab::Rotation);
    rsx! {
        div { class: "tabs", role: "group", aria_label: tr("監督室"),
            for (choice, id, label) in [
                (Tab::Rotation, "office-rotation", "投手起用"),
                (Tab::Order, "office-batting-order", "野手起用"),
                (Tab::Registration, "office-registration", "一軍・二軍の入れ替え"),
            ] {
                button { id, class: if tab() == choice { "active" } else { "" },
                    aria_pressed: tab() == choice, onclick: move |_| tab.set(choice), {tr(label)} }
            }
        }
        OfficeEditor { team, tab: tab() }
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
    let mut pitching = use_signal(|| None::<[Option<i64>; PITCHING_SLOTS]>);
    let mut batting = use_signal(|| None::<BattingOrder>);
    let mut pinch_draft = use_signal(|| None::<[Option<i64>; PINCH_HITTERS]>);
    let mut position_tab = use_signal(|| RosterTab::Pitchers);
    let mut first_team = use_signal(|| true);
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut saved = use_signal(|| None::<Tab>);
    let disabled = controller.state.read().busy || (mode.saving)() || saving() || data.pending();
    let mut save = move |change: Change| {
        if disabled || saving() {
            return;
        }
        saving.set(true);
        saved.set(None);
        error.set(None);
        spawn(async move {
            match blocking(move || manager_office::save(team, change)).await {
                Ok(()) => {
                    match tab {
                        Tab::Rotation => pitching.set(None),
                        Tab::Order => {
                            batting.set(None);
                            pinch_draft.set(None);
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
            Tab::Rotation => {
                let slots = pitching().unwrap_or_else(|| rotation_slots(&office.plan.rotation, office));
                rsx! {
                    section { class: "panel",
                        p { {tr("先発は登録順に回します。順番の投手が出場できないか、前回先発から中4日未満の場合は補欠を上から確認します。")} }
                        div { class: "manager-office-rotation",
                            for (label, span) in [("先発ローテーション", 0..ROTATION_SIZE), ("補欠（谷間の先発）", ROTATION_SIZE..PITCHING_SLOTS)] {
                                fieldset {
                                    legend { {tr(label)} }
                                    for index in span.clone() {
                                        label { class: "manager-office-pick", key: "{index}",
                                            span { "{index - span.start + 1}" }
                                            select { id: "office-pitcher-{index}", disabled, value: selection_value(slots[index]),
                                                onchange: move |event| {
                                                    let mut next = slots;
                                                    next[index] = event.value().parse().ok();
                                                    pitching.set(Some(next));
                                                    saved.set(None);
                                                },
                                                option { value: "", {tr("未指定")} }
                                                for (id, name) in candidates(office, Position::P, slots[index], slots.iter().flatten().copied()) {
                                                    option { key: "{id}", value: "{id}", selected: slots[index] == Some(id), "{name}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "manager-office-actions",
                            button { id: format!("office-auto-rotation"), disabled,
                                onclick: move |_| {
                                    saving.set(true);
                                    error.set(None);
                                    saved.set(None);
                                    spawn(async move {
                                        match blocking(move || manager_office::recommend_rotation(team)).await {
                                            Ok(rotation) => {
                                                if let Some(Ok(office)) = data.read().as_ref() {
                                                    pitching.set(Some(rotation_slots(&rotation, office)));
                                                }
                                            }
                                            Err(message) => error.set(Some(message)),
                                        }
                                        saving.set(false);
                                    });
                                }, {tr("自動設定")} }
                            button { id: format!("office-save-rotation"), disabled, onclick: move |_| save(Change::Rotation(Rotation {
                                starters: slots[..ROTATION_SIZE].iter().flatten().copied().collect(),
                                reserves: slots[ROTATION_SIZE..].iter().flatten().copied().collect(),
                            })), {tr("保存")} }
                            button { id: format!("office-reset-rotation"), disabled, onclick: move |_| save(Change::Rotation(Rotation::default())), {tr("自動に戻す")} }
                        }
                    }
                    TeamPitching { team, disabled }
                }
            }
            Tab::Order => {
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
                    section { class: "panel",
                        h2 { {tr("スタメン打順")} }
                        p { {tr("選手を指定しない枠や指定選手が欠場する枠には、守備位置に合う選手を自動で起用します。")} }
                        div { class: "table-scroll", table {
                            thead { tr { for label in ["打順", "守備位置", "選手", "並べ替え"] { th { {tr(label)} } } } }
                            tbody {
                                for (index, slot) in order.0.into_iter().enumerate() {
                                    {
                                        let mut selection = order.clone();
                                        let mut earlier = order.clone();
                                        let mut later = order.clone();
                                        rsx! {
                                            tr { key: "{slot.position:?}",
                                                th { scope: "row", "{index + 1}" }
                                                td { {slot.position.long().to_string()} }
                                                td { select { id: "office-hitter-{index}", disabled, value: selection_value(slot.player),
                                                    aria_label: slot.position.long().to_string(),
                                                    onchange: move |event| {
                                                        selection.0[index].player = event.value().parse().ok();
                                                        batting.set(Some(selection.clone()));
                                                        saved.set(None);
                                                    },
                                                    option { value: "", {tr("自動")} }
                                                    for (id, name) in candidates(office, slot.position, slot.player, order.0.iter().filter_map(|s| s.player)) {
                                                        option { key: "{id}", value: "{id}", selected: slot.player == Some(id), "{name}" }
                                                    }
                                                } }
                                                td { class: "manager-office-actions",
                                                    button { id: "office-batting-up-{index}", disabled: disabled || index == 0,
                                                        onclick: move |_| {
                                                            earlier.0.swap(index, index - 1);
                                                            batting.set(Some(earlier.clone()));
                                                            saved.set(None);
                                                        }, {tr("上へ")} }
                                                    button { id: "office-batting-down-{index}", disabled: disabled || index == 8,
                                                        onclick: move |_| {
                                                            later.0.swap(index, index + 1);
                                                            batting.set(Some(later.clone()));
                                                            saved.set(None);
                                                        }, {tr("下へ")} }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } }
                        div { class: "manager-office-actions",
                            button { id: format!("office-auto-order"), disabled,
                                onclick: move |_| {
                                    saving.set(true);
                                    error.set(None);
                                    saved.set(None);
                                    spawn(async move {
                                        match blocking(move || manager_office::recommend_order(team)).await {
                                            Ok(order) => batting.set(Some(order)),
                                            Err(message) => error.set(Some(message)),
                                        }
                                        saving.set(false);
                                    });
                                }, {tr("自動設定")} }
                            button { id: format!("office-reset-order"), disabled, onclick: move |_| save(Change::Fielders {
                                order: None,
                                pinch_hitters: pinch_hitters.into_iter().flatten().collect(),
                            }), {tr("自動に戻す")} }
                        }
                        fieldset { class: "manager-office-pinch",
                            legend { {tr("代打の優先順位")} }
                            for index in 0..PINCH_HITTERS {
                                label { class: "manager-office-pick", key: "{index}",
                                    span { "{index + 1}" }
                                    select { id: "office-pinch-{index}", disabled, value: selection_value(pinch_hitters[index]),
                                        onchange: move |event| {
                                            let mut next = pinch_hitters;
                                            next[index] = event.value().parse().ok();
                                            pinch_draft.set(Some(next));
                                            saved.set(None);
                                        },
                                        option { value: "", {tr("未指定")} }
                                        for (id, name) in candidates(office, Position::PH, pinch_hitters[index], pinch_hitters.iter().flatten().copied()) {
                                            option { key: "{id}", value: "{id}", selected: pinch_hitters[index] == Some(id), "{name}" }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "manager-office-actions",
                            button { id: format!("office-save-order"), disabled, onclick: move |_| save(Change::Fielders {
                                order: has_order.then(|| order.clone()),
                                pinch_hitters: pinch_hitters.into_iter().flatten().collect(),
                            }), {tr("保存")} }
                        }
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

fn rotation_slots(rotation: &Rotation, office: &Office) -> [Option<i64>; PITCHING_SLOTS] {
    let mut slots = [None; PITCHING_SLOTS];
    let (starters, reserves) = slots.split_at_mut(ROTATION_SIZE);
    for (target, &id) in starters
        .iter_mut()
        .zip(&rotation.starters)
        .chain(reserves.iter_mut().zip(&rotation.reserves))
    {
        *target = office
            .players
            .iter()
            .any(|p| p.info.id == id && p.can_play(Position::P))
            .then_some(id);
    }
    slots
}

fn selection_value(id: Option<i64>) -> String {
    id.map(|id| id.to_string()).unwrap_or_default()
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
