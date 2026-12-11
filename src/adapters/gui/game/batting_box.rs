use super::{ErrorPanel, SharedGame, blocking, tr, viewing};
use crate::adapters::gui::locale::{Language, language};
use crate::domain::shared::{
    ball::TrajectoryType,
    game::{BattingResult, GameDetail},
    game_stats::{PlayerGameBattingView, PlayerGameEntryView},
    player::Position,
    team::Team,
};
use dioxus::prelude::*;
use std::collections::{BTreeMap, HashMap};

const HEADERS: [&str; 13] = [
    "位置",
    "選手名",
    "打率",
    "打数",
    "得点",
    "安打",
    "打点",
    "四球",
    "死球",
    "犠打",
    "盗塁",
    "失策",
    "本塁打",
];

struct Appearance {
    text: String,
    hit: bool,
    rbi: bool,
}

#[component]
pub(super) fn BattingBox(game: SharedGame) -> Element {
    let id = game.0.id;
    let figures =
        use_resource(move || async move { blocking(move || viewing::replay_matchups(id)).await });
    let figures = figures.read();
    let stats = match figures.as_ref() {
        Some(Ok(stats)) => stats,
        Some(Err(error)) => return rsx! { ErrorPanel { message: error.clone() } },
        None => return rsx! { p { class: "loading", {tr("試合詳細を読み込み中…")} } },
    };
    let detail = &game.0;
    let innings = detail
        .innings
        .iter()
        .map(|inning| inning.seq)
        .max()
        .unwrap_or(0);
    let results = appearances(detail, stats);
    rsx! {
        for team in [&detail.away_team, &detail.home_team] {
            {team_table(team, detail, stats, innings, &results)}
        }
        p { class: "game-batting-key",
            {super::bilingual("（ ）先発　 赤字：安打　 太字：打点あり".into(),
                "( ) starter · Red: hit · Bold: RBI".into())}
        }
    }
}

fn appearances(
    game: &GameDetail,
    stats: &viewing::ReplayMatchups,
) -> BTreeMap<(i64, u8), Vec<Appearance>> {
    let innings: HashMap<_, _> = game
        .innings
        .iter()
        .flat_map(|inning| {
            inning
                .counts
                .iter()
                .map(move |count| (count.seq, inning.seq))
        })
        .collect();
    let mut plays: Vec<_> = game.player_battings.iter().collect();
    plays.sort_unstable_by_key(|play| play.count_seq);
    let mut results = BTreeMap::new();
    for play in plays {
        let Some(credit) = stats
            .plays
            .get(&u32::from(play.count_seq))
            .and_then(|p| p.appearance.as_ref())
        else {
            continue;
        };
        if let Some(&inning) = innings.get(&play.count_seq) {
            results
                .entry((play.batter.id, inning))
                .or_insert_with(Vec::new)
                .push(Appearance {
                    text: result_text(play, credit.sacrifice_fly, credit.swung),
                    hit: credit.hit,
                    rbi: credit.rbi > 0,
                });
        }
    }
    results
}

pub(super) fn result_text(play: &PlayerGameBattingView, sacrifice_fly: bool, swung: Option<bool>) -> String {
    use BattingResult::*;
    let (ja, en) = match play.result {
        Strikeout => {
            return match swung {
                Some(true) => super::bilingual("空三振".into(), "K (swinging)".into()),
                Some(false) => super::bilingual("見三振".into(), "K (looking)".into()),
                None => play.result.to_string(),
            };
        }
        Single => ("安", "1B"),
        Double => ("2", "2B"),
        Triple => ("3", "3B"),
        HomeRun => ("本", "HR"),
        DoublePlay => ("併打", "DP"),
        ReachedOnError => ("失", "ROE"),
        FieldersChoice => ("野選", "FC"),
        Out if sacrifice_fly => ("犠飛", "SF"),
        Out => match play.ball.trajectory() {
            TrajectoryType::Grounder => ("ゴロ", "GO"),
            TrajectoryType::Liner => ("直", "LO"),
            TrajectoryType::Fly | TrajectoryType::PopUp => ("飛", "FO"),
            TrajectoryType::NA => ("アウト", "Out"),
        },
        _ => return play.result.to_string(),
    };
    // Over-the-fence and ground-rule hits can have no recorded fielder.
    let direction = play.fielder_position.or_else(|| {
        if !matches!(play.result, HomeRun | Double) || play.ball.distance() <= 0.0 {
            return None;
        }
        Some(if play.ball.angle() < -15.0 {
            Position::LF
        } else if play.ball.angle() > 15.0 {
            Position::RF
        } else {
            Position::CF
        })
    });
    match (language(), direction) {
        (Language::Japanese, Some(pos)) => format!("{pos}{ja}"),
        (Language::English, Some(pos)) => format!("{en} ({pos})"),
        (Language::Japanese, None) => match play.result {
            Single | Double | Triple | HomeRun => play.result.to_string(),
            _ => ja.into(),
        },
        (Language::English, None) => en.into(),
    }
}

fn team_table(
    team: &Team,
    game: &GameDetail,
    stats: &viewing::ReplayMatchups,
    innings: u8,
    results: &BTreeMap<(i64, u8), Vec<Appearance>>,
) -> Element {
    let mut by_player = BTreeMap::<_, Vec<&PlayerGameEntryView>>::new();
    for entry in game
        .player_entries
        .iter()
        .filter(|entry| entry.team_id == team.id)
    {
        by_player.entry(entry.player.id).or_default().push(entry);
    }
    let mut players: Vec<_> = by_player.into_values().collect();
    for entries in &mut players {
        entries.sort_by_key(|entry| entry.start_count_seq);
    }
    players.sort_by_key(|entries| {
        let first = entries[0];
        (
            first.batting_order == 0,
            first.batting_order,
            first.start_count_seq,
            first.player.id,
        )
    });
    let mut totals = [0; 10];
    let rows = players.iter().map(|entries| {
        let first = entries[0];
        let mut positions = Vec::new();
        for entry in entries {
            if positions.last() != Some(&entry.position) {
                positions.push(entry.position);
            }
        }
        let positions = positions.iter().enumerate().map(|(i, pos)| {
            if i == 0 && first.start_count_seq <= 1 { format!("({pos})") } else { pos.to_string() }
        }).collect::<Vec<_>>().join(" ");
        let empty = Default::default();
        let line = stats.batters.get(&first.player.id).unwrap_or(&empty);
        let average = line.season_average.map(viewing::decimal_rate).unwrap_or_else(|| "—".into());
        // Sacrifice bunts are not produced by the simulator.
        let counts = [line.at_bats, line.runs, line.hits, line.rbi, line.walks, line.hit_by_pitch,
            0, line.steals, line.errors, line.home_runs];
        for (total, value) in totals.iter_mut().zip(counts) { *total += value; }
        rsx! {
            tr { key: "{first.player.id}",
                td { "{positions}" }
                th { scope: "row", {first.player.full_name()} }
                td { "{average}" }
                for value in counts { td { "{value}" } }
                for inning in 1..=innings {
                    td { class: "batting-appearances",
                        if let Some(plays) = results.get(&(first.player.id, inning)) {
                            for play in plays {
                                span { class: if play.hit { "batting-hit" },
                                    if play.rbi { strong { "{play.text}" } } else { "{play.text}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }).collect::<Vec<_>>();
    rsx! {
        section { class: "panel game-batting-box",
            div { class: "section-heading", h3 { "{team.name}" } }
            div { class: "table-scroll",
                table { lang: language().code(), aria_label: "{team.name}",
                    thead { tr {
                        for label in HEADERS { th { scope: "col", span { {tr(label)} } } }
                        for inning in 1..=innings {
                            th { scope: "col", {super::bilingual(format!("{inning}回"), inning.to_string())} }
                        }
                    } }
                    tbody { for row in rows { {row} } }
                    tfoot { tr {
                        th { colspan: "2", scope: "row", {super::bilingual("合計".into(), "Total".into())} }
                        td {}
                        for total in totals { td { "{total}" } }
                        if innings > 0 { td { colspan: "{innings}" } }
                    } }
                }
            }
        }
    }
}
