use super::{ErrorPanel, bilingual, blocking, tr, viewing};
use crate::domain::shared::game::{TeamGameScheduleView as Fixture, Weather};
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;
use std::collections::BTreeSet;

#[component]
pub(super) fn TeamSchedule(
    team: u16,
    season: Signal<Option<u16>>,
    month: Signal<Option<u32>>,
    onopen: EventHandler<u32>,
) -> Element {
    let data = use_resource(move || {
        let selected = season();
        async move { blocking(move || viewing::team_calendar(team, selected)).await }
    });
    let loaded = data.read();
    match loaded.as_ref() {
        None => rsx! { p { class: "loading", {tr("日程を読み込み中…")} } },
        Some(Err(e)) => rsx! { ErrorPanel { message: e.clone() } },
        Some(Ok(None)) => rsx! { p { class: "empty", {tr("日程がありません。")} } },
        Some(Ok(Some(schedule))) => calendar(schedule, team, season, month, onopen),
    }
}

fn calendar(
    schedule: &viewing::TeamCalendar,
    team: u16,
    mut season: Signal<Option<u16>>,
    mut month: Signal<Option<u32>>,
    onopen: EventHandler<u32>,
) -> Element {
    let months: BTreeSet<_> = schedule
        .games
        .iter()
        .map(|g| g.planned_date.month())
        .collect();
    let Some(&first) = months.first() else {
        return rsx! { p { class: "empty", {tr("日程がありません。")} } };
    };
    let current = month().filter(|m| months.contains(m)).unwrap_or(first);
    let year = schedule.season;
    let start = NaiveDate::from_ymd_opt(year.into(), current, 1).unwrap();
    let offset = start.weekday().num_days_from_monday();
    let days = start
        .checked_add_months(chrono::Months::new(1))
        .unwrap()
        .pred_opt()
        .unwrap()
        .day();
    let weekdays = [
        ("月", "Mon"),
        ("火", "Tue"),
        ("水", "Wed"),
        ("木", "Thu"),
        ("金", "Fri"),
        ("土", "Sat"),
        ("日", "Sun"),
    ];
    rsx! {
        div { class: "team-calendar",
            div { class: "calendar-nav",
                label { {tr("シーズン")}
                    select { id: format!("schedule-season"), value: year.to_string(),
                        onchange: move |event| {
                            if let Ok(value) = event.value().parse() {
                                season.set(Some(value));
                                month.set(None);
                            }
                        },
                        for &value in &schedule.seasons {
                            option { value: value.to_string(), selected: value == year, "{value}" }
                        }
                    }
                }
                for m in months {
                    button { id: format!("schedule-month-{m:02}"), class: if current == m { "selected" } else { "" },
                        aria_pressed: (current == m).to_string(),
                        onclick: move |_| month.set(Some(m)),
                        {bilingual(format!("{m}月"), start.with_month(m).unwrap().format("%b").to_string())}
                    }
                }
            }
            div { class: "calendar-scroll",
                table { class: "calendar-grid",
                    thead { tr { for (ja,en) in weekdays { th { scope: "col", {bilingual(ja.into(),en.into())} } } } }
                    tbody {
                        for week in 0..(offset+days).div_ceil(7) {
                            tr {
                                for index in week*7..week*7+7 {
                                    if index < offset || index >= offset+days {
                                        td { class: "outside" }
                                    } else {
                                        {day_cell(start.with_day(index-offset+1).unwrap(), &schedule.games, team, onopen)}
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

fn day_cell(date: NaiveDate, games: &[Fixture], team: u16, onopen: EventHandler<u32>) -> Element {
    // Older schedules may share the same planned year across season IDs.
    let mut fixtures = games
        .iter()
        .filter(|g| g.planned_date.day() == date.day() && g.planned_date.month() == date.month())
        .peekable();
    let off = fixtures.peek().is_none();
    rsx! {
        td {
            time { datetime: date.to_string(), "{date.day()}" }
            if off { div { class: "calendar-off", {tr("試合なし")} } }
            for game in fixtures { {fixture(game,team,onopen)} }
        }
    }
}

fn fixture(game: &Fixture, team: u16, onopen: EventHandler<u32>) -> Element {
    let id = game.id;
    let home = game.home_team.id == team;
    let opponent = if home {
        &game.away_team
    } else {
        &game.home_team
    };
    let rain = game.weather == Some(Weather::Rain);
    let finished = !rain && game.actual_date.is_some();
    let status = if rain {
        "雨天中止"
    } else if finished {
        "試合終了"
    } else {
        "試合前"
    };
    let mut pitcher = None;
    let mut save = None;
    let mut score = rsx! { "—" };
    if let (true, Some(away), Some(host)) = (finished, game.away_points, game.home_points) {
        let mark = if away == host {
            "△"
        } else if (host > away) == home {
            pitcher = game.winning_pitcher.as_deref().map(|name| ("勝", name));
            save = game.saving_pitcher.as_deref();
            "○"
        } else {
            pitcher = game.losing_pitcher.as_deref().map(|name| ("敗", name));
            "●"
        };
        score = rsx! { "{mark} "
            if home { "{away} - " b { "{host}" } }
            else { b { "{away}" } " - {host}" }
        };
    }
    rsx! {
        button { class: "calendar-game", id: format!("calendar-game-{id}"),
            disabled: !finished, onclick: move |_| onopen.call(id),
            strong { "vs. {opponent.name}" }
            span { class: "calendar-score", {score} }
            span { class: "calendar-status", {tr(status)} }
            small { {game.stadium_name.as_deref().unwrap_or("—")} }
            div { class: "calendar-decisions",
                if let Some((label,name)) = pitcher { span { {tr(label)} "：{name}" } }
                if let Some(name) = save { span { "S：{name}" } }
                if let Some(date) = game.makeup_date { span { {tr("振替")} " " {date.format("%-m/%-d").to_string()} } }
            }
        }
    }
}
