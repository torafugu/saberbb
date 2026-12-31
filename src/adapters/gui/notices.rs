use super::{blocking, locale::tr, tables::ErrorPanel};
use crate::{I18nManager, application::viewing};
use dioxus::prelude::*;

fn reason(code: &str) -> String {
    tr(match code {
        "rookie" => "新人入団",
        "release" => "戦力外",
        "voluntary" => "現役引退",
        "retirement" => "負傷引退",
        "coverage" => "守備位置の補充",
        "injury" => "負傷による入れ替え",
        "performance" => "成績による入れ替え",
        "fatigue" => "疲労による入れ替え",
        "vacancy" => "空き枠の補充",
        "manual" => "手動操作",
        other => other,
    })
}

use super::locale::{Language, bilingual, language};
use crate::domain::shared::{
    injury::{InjuryRegion, InjurySeverity},
    player::Position,
};
use crate::repositories::registration::notices::Notice;
use chrono::{Datelike, NaiveDate};
use std::collections::BTreeSet;

fn heading(date: NaiveDate) -> String {
    let weekday =
        ["月", "火", "水", "木", "金", "土", "日"][date.weekday().num_days_from_monday() as usize];
    bilingual(
        format!(
            "{}年{}月{}日（{}）",
            date.year(),
            date.month(),
            date.day(),
            weekday
        ),
        date.format("%A, %B %-d, %Y").to_string(),
    )
}

fn entry(row: &Notice) -> Element {
    let name = I18nManager::global().full_name(&row.first, &row.last);
    let pos = row.position.map(|p| {
        if language() == Language::English {
            return p.to_string();
        }
        match p {
            Position::P => "投",
            Position::C => "捕",
            Position::DH => "指",
            p if p.is_outfielder() => "外",
            _ => "内",
        }
        .to_string()
    });
    let mut detail = vec![reason(&row.reason)];
    if let Some(injury) = &row.injury {
        let region = tr(match injury.region {
            InjuryRegion::Shoulder => "肩",
            InjuryRegion::Elbow => "肘",
            InjuryRegion::WristHand => "手首・手",
            InjuryRegion::Back => "背中・腰",
            InjuryRegion::Knee => "膝",
            InjuryRegion::Hamstring => "ハムストリング",
            InjuryRegion::AnkleFoot => "足首・足",
        });
        detail.push(region);
        if injury.severity != InjurySeverity::CareerEnding {
            detail.push(super::teams::injury_text(injury.severity));
            let earliest = row
                .eligible
                .map_or(injury.playable_on(), |d| d.max(injury.playable_on()));
            detail.push(format!("{} {}", tr("一軍復帰見込み"), earliest));
        }
    } else if let Some(date) = row.eligible {
        detail.push(format!("{} {}", tr("再登録可能日"), date));
    }
    let description = detail.join(" · ");
    #[cfg(any(feature = "desktop", feature = "gui-tests"))]
    let link = if super::teams::window::available()
        && !matches!(row.reason.as_str(), "voluntary" | "release" | "retirement")
    {
        let (team, id, label) = (row.team_id, row.player_id, name.clone());
        rsx! {button {class:"roster-button",onclick:move |_|super::teams::window::open(team,id,&label),"{name}"}}
    } else {
        rsx! {"{name}"}
    };
    #[cfg(not(any(feature = "desktop", feature = "gui-tests")))]
    let link = rsx! {"{name}"};
    rsx! {
        div { key:"{row.id}", class:if row.active {"notice-up"} else {"notice-down"},
            {link}
            if let Some(p) = pos { "（{p}）" }
            small {"{description}"}
        }
    }
}

fn club_rows(rows: &[&Notice]) -> Element {
    let (up, down): (Vec<_>, Vec<_>) = rows.iter().copied().partition(|r| r.active);
    let count = up.len().max(down.len());
    let team = &rows[0].team;
    rsx! {
        tbody {key:"{rows[0].team_id}",
            for i in 0..count {
                tr {
                    if i==0 {th {scope:"rowgroup",rowspan:"{count}","{team}"}}
                    td {if let Some(row)=up.get(i) { {entry(row)} }}
                    td {if let Some(row)=down.get(i) { {entry(row)} }}
                }
            }
        }
    }
}

fn offseason(row: &Notice) -> bool {
    matches!(row.reason.as_str(), "voluntary" | "release" | "rookie")
}

fn day_table(rows: &[&Notice]) -> Element {
    let date = rows[0].date;
    let labels = if rows.iter().all(|r| offseason(r)) {
        ["チーム名", "入団", "退団"]
    } else {
        ["チーム名", "登録選手", "抹消選手"]
    };
    rsx! {
        section {key:"{date}",
            h2 { {heading(date)} }
            div {class:"panel",
                table {class:"notice-table",
                    thead {tr { for label in labels {th {{tr(label)}}} }}
                    for team in rows.chunk_by(|a,b|a.team_id==b.team_id) { {club_rows(team)} }
                }
            }
        }
    }
}

#[component]
pub(super) fn Notices(
    leagues: Vec<viewing::Choice>,
    teams: Vec<viewing::Choice>,
    processed_seasons: Vec<u16>,
) -> Element {
    let notices = use_resource(|| async { blocking(viewing::notices).await });
    let mut season = use_signal(|| None::<i32>);
    let mut league = use_signal(|| 0u16);
    let mut team = use_signal(|| 0u16);
    let mut kind = use_signal(String::new);
    let data = notices.read();
    let rows = match data.as_ref() {
        None => return rsx! { p {class:"loading", {tr("公示を読み込み中…")}} },
        Some(Err(e)) => return rsx! { ErrorPanel {message:e.clone()} },
        Some(Ok(rows)) => rows,
    };
    let seasons: BTreeSet<_> = processed_seasons
        .into_iter()
        .map(i32::from)
        .chain(rows.iter().map(|row| row.season))
        .collect();
    let year = season()
        .filter(|year| seasons.contains(year))
        .or_else(|| seasons.last().copied());
    let selected_league = league();
    let selected_team = team();
    let filter = kind();
    let league_teams: Vec<_> = teams
        .iter()
        .filter(|club| selected_league == 0 || club.league == selected_league)
        .collect();
    let visible: Vec<_> = rows
        .iter()
        .filter(|r| {
            year == Some(r.season)
                && (selected_league == 0 || league_teams.iter().any(|club| club.id == r.team_id))
                && (selected_team == 0 || r.team_id == selected_team)
                && (filter.is_empty()
                    || if offseason(r) {
                        filter == "offseason"
                    } else {
                        r.active == (filter == "up") && filter != "offseason"
                    })
        })
        .collect();
    rsx! {
        div { class:"filters notice-filters",
            label { {tr("シーズン")}
                select { id: format!("notice-season"), value: year.map_or_else(String::new, |year| year.to_string()),
                    disabled: year.is_none(),
                    onchange: move |event| season.set(event.value().parse().ok()),
                    if year.is_none() { option { value: "", {tr("シーズンなし")} } }
                    for choice in seasons.iter().rev() {
                        option { value: choice.to_string(), selected: year == Some(*choice), "{choice}" }
                    }
                }
            }
            label { {tr("リーグ")}
                select { id: format!("notice-league"), value: selected_league.to_string(),
                    onchange: move |event| {
                        league.set(event.value().parse().unwrap_or(0));
                        team.set(0);
                    },
                    option { value: "0", selected: selected_league == 0, {tr("全リーグ")} }
                    for choice in &leagues {
                        option { value: choice.id.to_string(), selected: selected_league == choice.id, "{choice.name}" }
                    }
                }
            }
            label { {tr("チーム")}
                select { id: format!("notice-team"), value: selected_team.to_string(),
                    onchange: move |event| team.set(event.value().parse().unwrap_or(0)),
                    option { value: "0", selected: selected_team == 0, {tr("全チーム")} }
                    for choice in league_teams {
                        option { value: choice.id.to_string(), selected: selected_team == choice.id, "{choice.name}" }
                    }
                }
            }
            label { {tr("区分")}
                select {id:format!("notice-kind"),value:kind(),onchange:move |e|kind.set(e.value()),
                    option {value:"",{tr("すべて")}}
                    option {value:"offseason",{tr("入退団")}}
                    option {value:"up",{tr("出場選手登録")}}
                    option {value:"down",{tr("登録抹消")}}
                }
            }
        }
        div {class:"notice-days", id:"registration-notices",
            if visible.is_empty() {
                p {class:"notice-empty",{tr("該当する公示はありません。")}}
            }
            for day in visible.chunk_by(|a,b|a.date==b.date) { {day_table(day)} }
        }
    }
}
