use crate::domain::shared::game::{
    BattingResult, Count, GameDetail, GameHeader, GameResult, GameSchedule, GameSeason, GameType,
    Inning, TB, TeamGameScheduleView,
};
use crate::domain::shared::stadium::Stadium;
use crate::domain::shared::team::Team;
use crate::error::AppError;
use crate::repositories::db::{DbClient, FromRow};
use rusqlite::{
    Transaction, params,
    types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef},
};
use tracing::info;
use validator::Validate;

const UPDATE_GAME_RESULT_SQL: &str =
    "UPDATE game SET actual_date = ?1, away_points = ?2, home_points = ?3, slot_pitching_baseline = 1 WHERE id = ?4";
const INSERT_INNING_SQL: &str = "INSERT INTO inning (game_id, seq, tb) VALUES (?1, ?2, ?3)";
const INSERT_COUNT_SQL: &str = "INSERT INTO count (
        game_id, inning_seq, inning_tb, seq, point, ball, strike, out, fielding_positions
    ) VALUES (
        ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
    )";

#[tracing::instrument(skip(db_client, tx, game), fields(game_id = %game.id), err)]
pub fn update_game_result_header(
    db_client: &DbClient,
    tx: &Transaction,
    game: &GameResult,
) -> Result<usize, AppError> {
    info!("update_game_result_header() started");
    // Completed games predating simultaneous fixtures keep their old replay cutoff.
    if !crate::repositories::fielding_scoring::has_column(tx, "game", "slot_pitching_baseline")? {
        tx.execute_batch("ALTER TABLE game ADD COLUMN slot_pitching_baseline INTEGER NOT NULL DEFAULT 0")?;
    }

    db_client.execute_tx(
        tx,
        UPDATE_GAME_RESULT_SQL,
        params![
            game.actual_date,
            game.away_total_point,
            game.home_total_point,
            game.id
        ],
    )
}

#[tracing::instrument(skip(db_client, tx, inning), fields(game_id = %game_id, inning_seq = %inning.seq, inning_tb = %inning.tb), err)]
pub fn insert_inning_with_counts(
    db_client: &DbClient,
    tx: &Transaction,
    game_id: u32,
    inning: &Inning,
) -> Result<(), AppError> {
    info!("insert_inning_with_counts() started");

    db_client.execute_tx(
        tx,
        INSERT_INNING_SQL,
        params![game_id, inning.seq, inning.tb],
    )?;

    for count in &inning.counts {
        insert_count(db_client, tx, game_id, inning, count)?;
    }

    Ok(())
}

#[tracing::instrument(skip(db_client, tx, inning, count), fields(game_id = %game_id, inning_seq = %inning.seq, inning_tb = %inning.tb, count_seq = %count.seq), err)]
fn insert_count(
    db_client: &DbClient,
    tx: &Transaction,
    game_id: u32,
    inning: &Inning,
    count: &Count,
) -> Result<usize, AppError> {
    info!("insert_count() started");

    let inserted = db_client.execute_tx(
        tx,
        INSERT_COUNT_SQL,
        params![
            game_id,
            inning.seq,
            inning.tb,
            count.seq,
            count.point,
            count.ball,
            count.strike,
            count.out,
            count
                .fielding_positions
                .map(|positions| serde_json::to_string(&positions))
                .transpose()
                .map_err(anyhow::Error::from)?
        ],
    )?;
    if count.hit_and_run {
        let available: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('count') WHERE name='hit_and_run')",
            [],
            |row| row.get(0),
        )?;
        if !available {
            tx.execute_batch("ALTER TABLE count ADD COLUMN hit_and_run INTEGER NOT NULL DEFAULT 0")?;
        }
        tx.execute(
            "UPDATE count SET hit_and_run=1 WHERE game_id=?1 AND inning_seq=?2 AND inning_tb=?3 AND seq=?4",
            params![game_id, inning.seq, inning.tb, count.seq],
        )?;
    }
    Ok(inserted)
}

impl ToSql for GameType {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for crate::domain::shared::game::Weather {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value.as_str()?.parse().map_err(|_| rusqlite::types::FromSqlError::InvalidType)
    }
}

impl FromSql for GameType {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<GameType>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for TB {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for TB {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let tb = value.as_str()?;

        tb.parse::<TB>().map_err(|e| {
            eprintln!("{} {}: {:?}", "error_parse", tb, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for BattingResult {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for BattingResult {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let br = value.as_str()?;

        br.parse::<BattingResult>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", br, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl FromRow for GameSeason {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let game_season = GameSeason {
            start_date: row.get("season_start_date")?,
            season: row.get("scheduled_season")?,
        };

        game_season.validate()?;

        Ok(game_season)
    }
}

impl FromRow for GameHeader {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let game_header = GameHeader {
            weather: row.get("weather")?,
            makeup_date: row.get("makeup_date")?,
            id: row.get("id")?,
            actual_date: row.get("actual_date")?,
            away_team: Team::min(
                row.get("away_team_id")?,
                &row.get::<_, String>("away_team_name")?,
            ),
            home_team: Team::min(
                row.get("home_team_id")?,
                &row.get::<_, String>("home_team_name")?,
            ),
            game_type: row.get::<_, GameType>("game_type")?,
            away_points: row.get("away_points")?,
            home_points: row.get("home_points")?,
            stadium_name: row.get("stadium_name")?,
            winning_pitcher: row.get("winning_pitcher")?,
            saving_pitcher: row.get("saving_pitcher")?,
            losing_pitcher: row.get("losing_pitcher")?,
        };

        game_header.validate()?;

        Ok(game_header)
    }
}

fn stadium_from_row(row: &rusqlite::Row) -> Result<Stadium, AppError> {
    if row.get::<_, Option<u16>>("id")?.is_some() {
        return Stadium::from_row(row);
    }
    Ok(Stadium { id: row.get("stadium_id")?, ..Stadium::default() })
}

impl FromRow for GameSchedule {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let game_scheduler = GameSchedule {
            id: row.get("game_id")?,
            season: row.get("season")?,
            round_seq: row.get("round_seq")?,
            seq: row.get("seq")?,
            planned_date: row.get("planned_date")?,
            away_team: Team::min(
                row.get("away_team_id")?,
                &row.get::<_, String>("away_team_name")?,
            ),
            home_team: Team::min(
                row.get("game_home_team_id")?,
                &row.get::<_, String>("home_team_name")?,
            ),
            game_type: row.get::<_, GameType>("game_type")?,
            stadium: stadium_from_row(row)?,
            max_inning: row.get("max_inning")?,
            base_four_seam_speed: row.get("base_four_seam_speed")?,
        };

        game_scheduler.validate()?;

        Ok(game_scheduler)
    }
}

impl FromRow for TeamGameScheduleView {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let game_schedule = TeamGameScheduleView {
            stadium_name: row.get("stadium_name")?,
            winning_pitcher: row.get("winning_pitcher")?,
            losing_pitcher: row.get("losing_pitcher")?,
            saving_pitcher: row.get("saving_pitcher")?,
            weather: row.get("weather")?,
            makeup_date: row.get("makeup_date")?,
            id: row.get("id")?,
            planned_date: row.get("planned_date")?,
            actual_date: row.get("actual_date")?,
            away_team: Team::min(
                row.get("away_team_id")?,
                &row.get::<_, String>("away_team_name")?,
            ),
            home_team: Team::min(
                row.get("home_team_id")?,
                &row.get::<_, String>("home_team_name")?,
            ),
            game_type: row.get::<_, GameType>("game_type")?,
            away_points: row.get("away_points")?,
            home_points: row.get("home_points")?,
        };

        game_schedule.validate()?;

        Ok(game_schedule)
    }
}

impl FromRow for GameDetail {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let game_detail = GameDetail {
            weather: row.get("weather")?,
            id: row.get("game_id")?,
            actual_date: row.get("actual_date")?,
            away_team: Team::min(
                row.get("away_team_id")?,
                &row.get::<_, String>("away_team_name")?,
            ),
            home_team: Team::min(
                row.get("game_home_team_id")?,
                &row.get::<_, String>("home_team_name")?,
            ),
            game_type: row.get::<_, GameType>("game_type")?,
            stadium: stadium_from_row(row)?,
            innings: Vec::new(),
            away_points: row.get("away_points")?,
            home_points: row.get("home_points")?,
            player_entries: Vec::new(),
            player_pitchings: Vec::new(),
            pitcher_fatigue: Default::default(),
            pitcher_runs: Default::default(),
            fielding_errors_by_count: Default::default(),
            player_pitching_decisions: Vec::new(),
            player_home_runs: Vec::new(),
            player_battings: Vec::new(),
            player_runnings: Vec::new(),
        };

        game_detail.validate()?;

        Ok(game_detail)
    }
}

impl FromRow for Inning {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let inning = Inning {
            seq: row.get("seq")?,
            tb: row.get::<_, TB>("tb")?,
            counts: Vec::new(),
        };

        inning.validate()?;

        Ok(inning)
    }
}

impl FromRow for Count {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let count = Count {
            fielding_positions: match row.as_ref().column_index("fielding_positions") {
                Ok(index) => row
                    .get::<_, Option<String>>(index)?
                    .map(|json| serde_json::from_str(&json))
                    .transpose()
                    .map_err(anyhow::Error::from)?,
                Err(_) => None,
            },
            hit_and_run: match row.as_ref().column_index("hit_and_run") {
                Ok(index) => row.get(index)?,
                Err(_) => false,
            },
            seq: row.get("seq")?,
            point: row.get("point")?,
            ball: row.get("ball")?,
            strike: row.get("strike")?,
            out: row.get("out")?,
        };

        count.validate()?;

        Ok(count)
    }
}
