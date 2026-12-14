use super::{bilingual, tr};
use crate::domain::shared::{
    ball::PitchedBall,
    game::{BattingResult, GameDetail},
    game_cursor::GameCursor,
    game_stats::PlayerGameBattingView,
    player::{PlayerInfo, RL},
};
use dioxus::prelude::*;

pub(super) fn render(
    game: &GameDetail,
    cursor: &GameCursor,
    matchups: Option<Result<&super::viewing::ReplayMatchups, &String>>,
    live: bool,
) -> Option<(Element, Element)> {
    let start = game
        .innings
        .iter()
        .find(|i| i.is(cursor.inning_seq, cursor.inning_tb))
        .and_then(|i| i.counts.iter().map(|c| c.seq).min())?;
    let mut history: Vec<_> = game
        .player_battings
        .iter()
        .filter(|b| (start..=cursor.count_seq).contains(&b.count_seq))
        .collect();
    history.sort_unstable_by_key(|b| b.count_seq);
    let last = history.last().copied()?;
    // A runner-only play between plate appearances has no active pitch sequence.
    if last.count_seq < cursor.count_seq && last.result.completes_plate_appearance() {
        return None;
    }
    let first = history[..history.len() - 1]
        .iter()
        .rposition(|b| b.batter.id != last.batter.id || b.result.completes_plate_appearance())
        .map_or(0, |index| index + 1);
    let pitches: Vec<_> = history[first..]
        .iter()
        .filter(|b| !b.result.is_balk())
        .filter_map(|b| {
            game.player_pitchings
                .iter()
                .find(|p| p.count_seq == b.count_seq)
                .map(|p| (*b, &p.ball))
        })
        .collect();
    if pitches.is_empty() {
        return None;
    }

    let sequence = pitch_chart(cursor.count_seq, last.batting_side, &pitches);
    let matchup = rsx! {
        div {class:"replay-matchup",
            match matchups {
                Some(Ok(stats)) => matchup_cards(game, cursor.count_seq, Matchup {
                    batter: &last.batter, side: last.batting_side, pitcher_id: last.pitcher_id, count_seq: last.count_seq,
                }, stats, live),
                Some(Err(error)) => rsx! {p {class:"error","{error}"}},
                None => rsx! {p {class:"muted",{tr("試合詳細を読み込み中…")}}},
            }
        }
    };
    Some((sequence, matchup))
}

pub(super) fn opening(
    frame: &crate::application::management::live::Frame,
) -> Option<(Element, Element)> {
    let batter = &frame
        .game
        .player_entries
        .iter()
        .find(|e| Some(e.player.id) == frame.batter)?
        .player;
    let side = Some(batter.batting_side);
    let pitcher_id = frame.stats.plays.get(&0)?.pitcher?;
    let players = Matchup {
        batter,
        side,
        pitcher_id,
        count_seq: 0,
    };
    Some((
        pitch_chart(0, side, &[]),
        rsx! {
            div {class:"replay-matchup", {matchup_cards(&frame.game, 0, players, &frame.stats, true)}}
        },
    ))
}

fn pitch_chart(
    seq: u16,
    side: Option<RL>,
    pitches: &[(&PlayerGameBattingView, &PitchedBall)],
) -> Element {
    let mut left = -178.0_f64;
    let mut right = 178.0_f64;
    let mut top = -114.0_f64;
    let mut bottom = 114.0_f64;
    for (_, p) in pitches {
        let x = p.actual_location.x * 42.0;
        let y = -p.actual_location.y * 54.0;
        left = left.min(x - 12.0);
        right = right.max(x + 12.0);
        top = top.min(y - 12.0);
        bottom = bottom.max(y + 12.0);
    }
    let label = tr("投球コース（捕手視点）");
    rsx! {
        figure {class:"replay-zone",
        svg {class:"pitch-zone", view_box:"{left} {top} {right-left} {bottom-top}",role:"img","aria-label":"{label}",
            // Catcher's mask, chest protector, bent legs and mitt.
            g {fill:"#dae4e0",stroke:"#aabbb4",stroke_width:"3",stroke_linejoin:"round",
                path {d:"M-20 48 Q0 34 20 48 L24 77 Q0 88 -24 77 Z M-20 71 Q-47 55 -45 80 L-27 97 L-13 80 M20 71 Q47 55 45 80 L27 97 L13 80"}
                rect {x:"-13",y:"14",width:"26",height:"29",rx:"10"}
                path {d:"M-11 24 H11 M-10 31 H10 M0 18 V39",fill:"none"}
                ellipse {cx:"21",cy:"46",rx:"13",ry:"10"}
            }
            if let Some(side) = side {
                g {transform:if side == RL::Right {"scale(1 1)"} else {"scale(-1 1)"},fill:"#d4dfdb",stroke:"#a6b8b0",stroke_width:"3",stroke_linecap:"round",stroke_linejoin:"round",
                    path {d:"M-115 -41 L-147 -95",stroke_width:"6"}
                    circle {cx:"-117",cy:"-62",r:"12"}
                    path {d:"M-131 -65 Q-128 -84 -111 -75 L-105 -66 L-98 -63 Z M-128 -46 Q-116 -55 -107 -43 L-99 -23 L-113 -34 L-119 -41 L-125 -35 L-109 -16 Q-100 -10 -95 -19 L-103 -42 L-111 -47 M-129 -42 L-137 10 L-111 14 L-105 -16 M-137 10 L-144 47 L-151 78 L-137 78 L-119 25 L-113 48 L-103 78 L-89 78 L-102 40 L-111 14"}
                }
            }
            rect {x:"-82",y:"-94",width:"164",height:"188",rx:"2",fill:"none",stroke:"#758981",stroke_width:"1.5"}
            rect {x:"-42",y:"-54",width:"84",height:"108",fill:"#d1e9dc",fill_opacity:"0.5",stroke:"#416858",stroke_width:"2"}
            for offset in [-1,1] {
                line {x1:"{offset*14}",x2:"{offset*14}",y1:"-54",y2:"54",stroke:"#90ad9f"}
                line {y1:"{offset*18}",y2:"{offset*18}",x1:"-42",x2:"42",stroke:"#90ad9f"}
            }
            for (i,(b,p)) in pitches.iter().enumerate() {
                g {key:"{b.count_seq}",transform:"translate({p.actual_location.x*42.0} {-p.actual_location.y*54.0})",
                    circle {r:"10",fill:if b.count_seq == seq {"#ae402d"} else {"#315e59"},stroke:"white",stroke_width:"1.5"}
                    text {y:"4",text_anchor:"middle",font_size:"12",font_weight:"bold",fill:"white","{i+1}"}
                }
            }
        }
        }
        div {class:"replay-history",
            div {class:"table-scroll",table { aria_label: bilingual("配球履歴".into(),"Pitch sequence".into()),
            thead {tr {for label in [bilingual("球順".into(),"No.".into()),bilingual("球種".into(),"Pitch".into()),bilingual("球速".into(),"Speed".into()), bilingual("結果".into(),"Result".into())] {th {scope:"col","{label}"}}}}
            tbody {for (i,(b,p)) in pitches.iter().enumerate() {
                tr {key:"{b.count_seq}",td {"{i+1}"} td {"{p.pitch_type}"} td {"{p.speed*3.6:.1} km/h"} td {{pitch_result(b,p.actual_location.x,p.actual_location.y)}}}
            }}
        }}}
    }
}

pub(super) fn pitch_result(b: &PlayerGameBattingView, x: f64, y: f64) -> String {
    if b.result == BattingResult::Take && !b.catcher_passed_ball {
        if x.abs() <= 1.0 && y.abs() <= 1.0 {
            bilingual("見逃しストライク".into(), "Called strike".into())
        } else {
            bilingual("ボール".into(), "Ball".into())
        }
    } else {
        b.outcome().unwrap_or_else(|_| b.result.to_string())
    }
}

struct Matchup<'a> {
    batter: &'a PlayerInfo,
    side: Option<RL>,
    pitcher_id: i64,
    count_seq: u16,
}

fn matchup_cards(
    game: &GameDetail,
    seq: u16,
    players: Matchup<'_>,
    stats: &super::viewing::ReplayMatchups,
    live: bool,
) -> Element {
    let current = stats.plays.get(&u32::from(seq));
    let pitcher = current
        .and_then(|play| play.pitcher)
        .unwrap_or(players.pitcher_id);
    let name = game
        .player_entries
        .iter()
        .find(|entry| entry.player.id == pitcher)
        .map(|entry| entry.player.full_name())
        .unwrap_or_else(|| "—".into());
    let pitches = game
        .player_pitchings
        .iter()
        .filter(|p| p.pitcher_id == pitcher && p.count_seq <= seq)
        .count();
    let mut results = Vec::new();
    let mut faced = 0;
    for play in game
        .player_battings
        .iter()
        .filter(|b| b.count_seq <= seq && b.result.completes_plate_appearance())
    {
        if play.pitcher_id == pitcher {
            faced += 1;
        }
        if play.batter.id == players.batter.id
            && let Some(credit) = stats
                .plays
                .get(&u32::from(play.count_seq))
                .and_then(|record| record.appearance.as_ref())
        {
            let label = super::batting_box::result_text(play, credit.sacrifice_fly, credit.swung);
            results.push((play.count_seq, credit.hit, label));
        }
    }
    results.sort_unstable_by_key(|(seq, _, _)| *seq);
    let era = current
        .and_then(|p| p.era)
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "—".into());
    let batting_line = stats
        .plays
        .get(&u32::from(players.count_seq))
        .map(|p| {
            let avg = if p.season_at_bats == 0 {
                "—".into()
            } else {
                super::viewing::decimal_rate(f64::from(p.season_hits) / f64::from(p.season_at_bats))
            };
            format!("{avg} ({}–{})", p.season_at_bats, p.season_hits)
        })
        .unwrap_or_else(|| "—".into());
    let throws = match stats.throws.get(&pitcher) {
        Some(RL::Right) => bilingual("右投".into(), "RHP".into()),
        Some(RL::Left) => bilingual("左投".into(), "LHP".into()),
        None => "—".into(),
    };
    let bats = match players.side {
        Some(RL::Right) => bilingual("右打".into(), "Bats R".into()),
        Some(RL::Left) => bilingual("左打".into(), "Bats L".into()),
        None => "—".into(),
    };
    rsx! {
        section {class:"matchup-card",
            h3 {{tr("投手")}}
            div {
                header {strong {"{name}"} span {"{throws}"}}
                dl {class:"matchup-pitching",
                    for (label, value) in [
                        (bilingual("投球数".into(),"Pitches".into()),pitches.to_string()),
                        (bilingual("打者数".into(),"BF".into()),faced.to_string()),
                        (if live { bilingual("試合前防御率".into(),"Pregame ERA".into()) } else { bilingual("防御率".into(),"ERA".into()) },era)
                    ] {div {dt {"{label}"} dd {"{value}"}}}
                }
            }
        }
        section {class:"matchup-card",
            h3 {{bilingual("打者".into(),"Batter".into())}}
            div {
                header {strong {"{players.batter.full_name()}"} span {"{bats}"}}
                p {class:"matchup-average",span {{bilingual("打率".into(),"AVG".into())}} " {batting_line}"}
                p {class:"matchup-results",
                    if results.is_empty() {"—"}
                    for (i, (_, hit, label)) in results.iter().enumerate() {
                        if i > 0 { " / " }
                        span { class: if *hit { "matchup-hit" } else { "" }, "{label}" }
                    }
                }
            }
        }
    }
}
