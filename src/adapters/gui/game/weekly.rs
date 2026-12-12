use super::super::locale::weather_label;
use super::{bilingual, tr};
use crate::domain::shared::game::GameHeader;
use chrono::{Datelike, Duration, NaiveDate};
use dioxus::prelude::*;
use std::collections::BTreeMap;

fn monday(date: NaiveDate) -> NaiveDate {
    date - Duration::days(date.weekday().num_days_from_monday().into())
}

fn day_label(date: NaiveDate) -> String {
    let weekday =
        ["月", "火", "水", "木", "金", "土", "日"][date.weekday().num_days_from_monday() as usize];
    bilingual(
        format!("{}月{}日（{weekday}）", date.month(), date.day()),
        date.format("%a, %b %-d").to_string(),
    )
}

pub(super) fn results(
    games: &[GameHeader],
    query: &str,
    date: Option<NaiveDate>,
    ondate: EventHandler<NaiveDate>,
    onselect: EventHandler<Option<u32>>,
) -> Element {
    let query = query.trim().to_lowercase();
    let mut days = BTreeMap::<NaiveDate, Vec<&GameHeader>>::new();
    for game in games {
        if query.is_empty()
            || format!(
                "{} {} {}",
                game.actual_date, game.away_team.name, game.home_team.name
            )
            .to_lowercase()
            .contains(&query)
        {
            days.entry(game.actual_date).or_default().push(game);
        }
    }
    let Some((&first, _)) = days.first_key_value() else {
        return rsx! { p { class: "empty", {tr("条件に一致する完了試合はありません。")} } };
    };
    let last = *days.last_key_value().unwrap().0;
    let anchor = date.unwrap_or(first).clamp(first, last);
    let start = monday(anchor);
    let end = start + Duration::days(6);
    let mut months = Vec::new();
    for &day in days.keys() {
        if months.last().is_none_or(|prev: &NaiveDate| {
            prev.month0() != day.month0() || prev.year() != day.year()
        }) {
            months.push(day);
        }
    }
    // When a week spans two months, keep the month the user clicked active.
    let active = days
        .range(anchor..=end)
        .next()
        .map(|(&day, _)| day)
        .unwrap_or(anchor);
    rsx! {
        div { class: "results-nav",
            div { class: "result-months", role: "group", aria_label: tr("試合月"),
                for month in months {
                    button {
                        id: format!("result-month-{}", month.format("%Y-%m")),
                        aria_pressed: month.year() == active.year() && month.month() == active.month(),
                        onclick: move |_| ondate.call(month),
                        {bilingual(format!("{}月", month.month()), month.format("%b").to_string())}
                    }
                }
            }
            div { class: "result-weeks",
                button { id: format!("results-prev"), disabled: start <= first,
                    onclick: move |_| ondate.call(start - Duration::days(7)),
                    "‹‹ " {tr("前の週")}
                }
                strong { aria_live: "polite", {day_label(start)} " ～ " {day_label(end)} }
                button { id: format!("results-next"), disabled: end >= last,
                    onclick: move |_| ondate.call(start + Duration::days(7)),
                    {tr("次の週")} " ››"
                }
            }
        }
        div { class: "weekly-results",
            for offset in 0..7 {
                {day_group(start + Duration::days(offset), &days, onselect)}
            }
        }
    }
}

fn day_group(
    day: NaiveDate,
    days: &BTreeMap<NaiveDate, Vec<&GameHeader>>,
    onselect: EventHandler<Option<u32>>,
) -> Element {
    rsx! {
        section { class: "result-day",
            h3 { time { datetime: day.to_string(), {day_label(day)} } }
            div {
                if let Some(games) = days.get(&day) {
                    for game in games {
                        if let (Some(away), Some(home)) = (game.away_points, game.home_points) {
                            button { class: "result-match", id: format!("game-card-{}", game.id),
                                onclick: { let id = game.id; move |_| onselect.call(Some(id)) },
                                {club(&game.away_team.name, away, home, game)}
                                strong { class: "result-score", "{away} - {home}" }
                                {club(&game.home_team.name, home, away, game)}
                                span { class: "result-venue",
                                    {game.stadium_name.as_deref().unwrap_or("—")}
                                    if let Some(weather) = game.weather {
                                        small { {weather_label(weather)} }
                                    }
                                }
                            }
                        } else {
                            div { class: "result-match rainout",
                                span { class: "result-club", "{game.away_team.name}" }
                                strong { class: "result-score",
                                    if game.weather == Some(crate::domain::shared::game::Weather::Rain) { {tr("雨天中止")} }
                                    else { "—" }
                                }
                                span { class: "result-club", "{game.home_team.name}" }
                                span { class: "result-venue",
                                    {game.stadium_name.as_deref().unwrap_or("—")}
                                    if let Some(date) = game.makeup_date {
                                        small { {tr("振替")} " " {date.format("%-m/%-d").to_string()} }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    p { class: "result-off", {tr("試合はありません")} }
                }
            }
        }
    }
}

fn club(name: &str, points: u8, opponent: u8, game: &GameHeader) -> Element {
    rsx! {
        span { class: "result-club",
            strong { "{name}" }
            if points > opponent {
                if let Some(winner) = &game.winning_pitcher {
                    small { {bilingual("（勝）".into(), "W · ".into())} "{winner}" }
                }
                if let Some(save) = &game.saving_pitcher {
                    small { {bilingual("（S）".into(), "S · ".into())} "{save}" }
                }
            } else if points < opponent {
                if let Some(loser) = &game.losing_pitcher {
                    small { {bilingual("（敗）".into(), "L · ".into())} "{loser}" }
                }
            }
        }
    }
}
