use super::{BATTING_COLUMNS, PITCHING_COLUMNS, batting_row, pitching_row};
use crate::app_context;
pub(crate) use crate::repositories::statistics_repository::player_season::{
    BatterBreakdown, Breakdown, Outcomes,
};

pub(crate) enum SeasonData {
    Batting(Vec<(&'static str, String)>, Box<BatterBreakdown>),
    Pitching(Vec<(&'static str, String)>, Box<Breakdown>),
}

pub(crate) fn load(year: u16, id: i64, pitcher: bool) -> anyhow::Result<Option<SeasonData>> {
    let repo = &app_context().statistics_repository;
    if !pitcher {
        return Ok(repo.batter_season(year, id)?.map(|(stats, data)| {
            let summary = BATTING_COLUMNS
                .iter()
                .copied()
                .zip(batting_row(&stats, "", None))
                .skip(3)
                .map(|(label, value)| {
                    (
                        match label {
                            "ＯＰＳ" => "OPS",
                            "得点圏打率" => "得点圏",
                            name => name,
                        },
                        value,
                    )
                })
                .collect();
            SeasonData::Batting(summary, Box::new(data))
        }));
    }
    Ok(repo.pitcher_season(year, id)?.map(|(stats, data)| {
        // Keep the same rates, innings notation and unknown earned runs as the leaderboard.
        let mut summary = Vec::new();
        let mut rates = Vec::new();
        for (&label, value) in PITCHING_COLUMNS
            .iter()
            .zip(pitching_row(&stats, ""))
            .skip(2)
        {
            match label {
                "ＱＳ" => summary.extend([
                    ("無四球", data.no_walks.to_string()),
                    ("QS", value),
                    ("交代完了", data.finishes.to_string()),
                ]),
                "ＨＰ" => summary.push(("HP", value)),
                "投球回" => summary.extend([(label, value), ("打者", data.faced.to_string())]),
                "被打率" => rates.push((label, value)),
                "Ｋ／ＢＢ" => rates.push(("K/BB", value)),
                "ＱＳ率" => summary.push((
                    "QS率",
                    if stats.starts > 0 && stats.quality_starts.is_some() {
                        format!("{value}%")
                    } else {
                        value
                    },
                )),
                "ＷＨＩＰ" => {
                    summary.append(&mut rates);
                    summary.push(("WHIP", value));
                }
                _ => summary.push((label, value)),
            }
        }
        SeasonData::Pitching(summary, Box::new(data))
    }))
}
