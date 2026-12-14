use super::super::teams::side_label;
use super::{bilingual, tr};
use crate::application::{management::live::Frame, viewing::decimal_rate};
use crate::domain::shared::{game_stats::PlayerGameEntryView, team::Team};
use dioxus::prelude::*;

pub(super) fn render(
    team: &Team,
    entries: &[PlayerGameEntryView],
    count_seq: u16,
    batter: Option<i64>,
    home: bool,
    live: Option<(&Frame, u16)>,
) -> Element {
    let mut active: Vec<_> = entries
        .iter()
        .filter(|e| {
            e.team_id == team.id && (e.start_count_seq..=e.end_count_seq).contains(&count_seq)
        })
        .collect();
    // A pitcher outside the batting order follows the nine hitters in DH games.
    active.sort_by_key(|e| (e.batting_order == 0, e.batting_order));
    let side = if home {
        bilingual("後攻".into(), "Home".into())
    } else {
        bilingual("先攻".into(), "Away".into())
    };
    rsx! {
        section {class:if home {"replay-lineup lineup-home"} else {"replay-lineup lineup-away"},
            h3 {small {"{side}"} "{team.name}"}
            table { aria_label:format!("{side} · {}", team.name),
                thead {tr {
                    th {scope:"col",{bilingual("順".into(),"No.".into())}}
                    th {scope:"col",{bilingual("守".into(),"Pos.".into())}}
                    if live.is_some() {
                        th {scope:"col",{tr("選手名")}}
                        th {scope:"col",class:"lineup-hand",title:bilingual("打席".into(),"Batting side".into()),{bilingual("打".into(),"B".into())}}
                        th {scope:"col",class:"lineup-avg",{tr("打率")}}
                    } else {
                        th {scope:"col",{tr("選手")}}
                    }
                }}
                tbody {for entry in active {
                    tr {key:"{entry.player.id}", class:if Some(entry.player.id)==batter {"at-bat"} else {""},
                        td {if entry.batting_order>0 {"{entry.batting_order}"} else {"—"}}
                        td {"{entry.position}"}
                        td {{player_name(entry, live.is_some())}}
                        if let Some((frame, through)) = live {
                            td {class:"lineup-hand",{side_label(entry.player.batting_side)}}
                            td {class:"lineup-avg",{frame.season_average(entry.player.id, through).map(decimal_rate).unwrap_or_else(|| "—".into())}}
                        }
                    }
                }}
            }
        }
    }
}

fn player_name(entry: &PlayerGameEntryView, live: bool) -> Element {
    let name = entry.player.full_name();
    #[cfg(any(feature = "desktop", feature = "gui-tests"))]
    if live && super::super::teams::window::available() {
        let team = entry.team_id;
        let id = entry.player.id;
        let title = bilingual(
            format!("{name}の選手情報を別ウィンドウで開く"),
            format!("Open {name} in a new window"),
        );
        let label = name.clone();
        return rsx! {
            button {
                id: format!("live-player-{team}-{id}"), class: "roster-button", title: "{title}", aria_label: "{title}",
                onclick: move |_| super::super::teams::window::open(team, id, &label),
                "{name}"
            }
        };
    }
    rsx! {"{name}"}
}
