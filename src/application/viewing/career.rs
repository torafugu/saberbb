use super::player_season::{batting_summary, pitching_summary};
use crate::{
    app_context,
    repositories::statistics_repository::career::{CareerRow, Line},
};

#[derive(Default)]
pub(crate) struct CareerTable {
    pub columns: Vec<&'static str>,
    pub rows: Vec<Vec<String>>,
    pub total: Vec<String>,
}

pub(crate) fn load(id: i64, pitcher: bool) -> anyhow::Result<Option<CareerTable>> {
    let entries = app_context().statistics_repository.career(id, pitcher)?;
    Ok(table(entries))
}

fn table(entries: Vec<CareerRow>) -> Option<CareerTable> {
    let mut table = CareerTable::default();
    for entry in entries {
        let cells = match entry.line {
            Line::Batter(stats) => batting_summary(&stats),
            Line::Pitcher {
                stats,
                no_walks,
                finishes,
                faced,
            } => {
                let mut cells = pitching_summary(&stats, no_walks, finishes, faced);
                cells.retain(|(label, _)| !matches!(*label, "QS" | "QS率"));
                cells
            }
        };
        if let Some(year) = entry.year {
            let mut row = vec![year.to_string(), entry.team];
            row.extend(cells.into_iter().map(|(_, v)| v));
            table.rows.push(row);
        } else {
            table.columns.extend(["年度", "チーム名"]);
            for (label, value) in cells {
                table.columns.push(label);
                table.total.push(value);
            }
        }
    }
    (!table.rows.is_empty()).then_some(table)
}
