use super::super::teams::side_label;
use super::{bilingual, tr};
use crate::application::viewing::{ReplayMatchups, decimal_rate};
use crate::domain::shared::{
    game::GameDetail,
    player::{PlayerInfo, Position},
    team::Team,
};
use dioxus::prelude::*;

pub(super) fn render(
    team: &Team,
    game: &GameDetail,
    count_seq: u16,
    batter: Option<i64>,
    home: bool,
    stats: Option<(&ReplayMatchups, u16)>,
) -> Element {
    let mut active: Vec<_> = game
        .player_entries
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
                    th {scope:"col",{tr("選手名")}}
                    th {scope:"col",class:"lineup-hand",title:bilingual("打席".into(),"Batting side".into()),{bilingual("打".into(),"B".into())}}
                    th {scope:"col",class:"lineup-avg",{tr("打率")}}
                }}
                tbody {for entry in active {
                    tr {key:"{entry.player.id}", class:if Some(entry.player.id)==batter {"at-bat"} else {""},
                        td {if entry.batting_order>0 {"{entry.batting_order}"} else {"—"}}
                        td {"{entry.position}"}
                        td {{player_name(team.id, &entry.player, false)}}
                        td {class:"lineup-hand",{side_label(entry.player.batting_side)}}
                        td {class:"lineup-avg",{
                            stats.and_then(|(stats, through)| stats.season_average(game, entry.player.id, through))
                                .map(decimal_rate).unwrap_or_else(|| "—".into())
                        }}
                    }
                }}
            }
            if let Some((rates, through)) = stats {
                {reserves(team,game,count_seq,rates,through)}
            }
        }
    }
}

fn reserves(
    team: &Team,
    game: &GameDetail,
    seq: u16,
    stats: &ReplayMatchups,
    through: u16,
) -> Element {
    if stats.game_roster.is_empty() {
        return rsx! { p {class:"reserve-note muted", {tr("ベンチ入り記録なし")}} };
    }
    // A substituted player cannot return. At earlier pitches, future substitutes
    // are still available, regardless of their eventual position in the game.
    let mut groups: [Vec<(&PlayerInfo, Position)>; 4] = Default::default();
    for player in &team.players {
        let id = player.info.id;
        let Some(&(club, pos)) = stats.game_roster.get(&id) else {
            continue;
        };
        if club != team.id
            || game
                .player_entries
                .iter()
                .any(|e| e.player.id == id && e.start_count_seq <= seq)
        {
            continue;
        }
        let group = match pos {
            Position::P => 0,
            Position::C => 1,
            p if p.is_outfielder() => 3,
            _ => 2,
        };
        groups[group].push((&player.info, pos));
    }
    for group in &mut groups {
        group.sort_by_key(|(p, _)| (p.uniform_number, p.id));
    }
    let total: usize = groups.iter().map(Vec::len).sum();
    rsx! {
        div { class:"replay-reserves",
            h4 { {tr("控え選手")} " ({total})" }
            table { aria_label:format!("{} · {}",team.name,tr("控え選手")),
                for (index,label) in ["投手","捕手","内野手","外野手"].into_iter().enumerate() {
                    if !groups[index].is_empty() {
                        tbody { key:"{label}",
                            tr { class:"reserve-group",
                                th { scope:"rowgroup", colspan:"3", {tr(label)} " ({groups[index].len()})" }
                                th { scope:"col", class:"lineup-hand", {tr(if index==0 {"投"} else {"打"})} }
                                th { scope:"col", class:"lineup-avg", {tr(if index==0 {"防御率"} else {"打率"})} }
                            }
                            for &(info, pos) in &groups[index] {
                                tr { key:"{info.id}",
                                    td { title:tr("背番号"), "{info.uniform_number}" }
                                    td { "{pos}" }
                                    td { {player_name(team.id,info,true)} }
                                    td { class:"lineup-hand", {side_label(if pos==Position::P {info.throw_side} else {info.batting_side})} }
                                    td { class:"lineup-avg", {
                                        if pos==Position::P {
                                            stats.pregame_era.get(&info.id).map(|era|format!("{era:.2}"))
                                        } else {
                                            stats.season_average(game,info.id,through).map(decimal_rate)
                                        }.unwrap_or_else(||"—".into())
                                    }}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn player_name(_team: u16, player: &PlayerInfo, _reserve: bool) -> Element {
    let name = player.full_name();
    #[cfg(any(feature = "desktop", feature = "gui-tests"))]
    if super::super::teams::window::available() {
        let team = _team;
        let id = player.id;
        let prefix = if _reserve { "reserve" } else { "live" };
        let title = bilingual(
            format!("{name}の選手情報を別ウィンドウで開く"),
            format!("Open {name} in a new window"),
        );
        let label = name.clone();
        return rsx! {
            button {
                id: format!("{prefix}-player-{team}-{id}"), class: "roster-button", title: "{title}", aria_label: "{title}",
                onclick: move |_| super::super::teams::window::open(team, id, &label),
                "{name}"
            }
        };
    }
    rsx! {"{name}"}
}
