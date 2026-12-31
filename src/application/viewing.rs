//! Read-only projections. No simulation, writes, or contact-state diagnostics here.
use crate::{app_context, repositories::{game_repository::{GameDetailReader, GamePlayerReader, GameScheduleReader, ProcessedGameReader},
    schedule_repository::ScheduleRepository, statistics_repository::{StatRepository, latest_completed_regular_season}, db::SqlDb}};
use crate::domain::shared::{stats::PitchingStats, game::{GameDetail, GameHeader, TeamGameScheduleView}, game_cursor::{GameCursor, ScoreBoard}, player::Player};
use crate::{I18nManager, domain::shared::player::{FieldingPosition, Position}};
use anyhow::Result;
use chrono::NaiveDate;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Choice { pub id: u16, pub name: String, pub league: u16 }
#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    pub leagues: Vec<Choice>, pub teams: Vec<Choice>, pub seasons: Vec<u16>,
    pub latest_completed_regular_season: Option<u16>,
    player_roster: HashMap<i64, (u16, Option<Position>)>,
}
impl Catalog {
    pub fn includes_team(&self, id: u16, league: u16, team: u16) -> bool {
        (team == 0 || team == id) && (league == 0 || self.teams.iter().any(|t| t.id == id && t.league == league))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct TableData { pub title: String, pub columns: Vec<String>, pub rows: Vec<Vec<String>> }
impl TableData {
    pub fn new(title: impl Into<String>, columns: &[&str], rows: Vec<Vec<String>>) -> Self {
        Self { title: title.into(), columns: columns.iter().map(|s| (*s).into()).collect(), rows }
    }
}

pub fn catalog() -> Result<Catalog> {
    let leagues = app_context().schedule_repository.load_all_leagues()?;
    // Processed seasons are the only selectable years: the Games screen and every
    // statistics screen share this list.
    let seasons = app_context().game_repository.load_processed_seasons()?;
    let conn = SqlDb::new()?.get_conn()?;
    let latest_completed_regular_season = latest_completed_regular_season(&conn)?;
    let mut query = conn.prepare("SELECT p.id, p.team_id, d.position FROM player_info p LEFT JOIN defense_skills d ON d.player_id = p.id WHERE p.team_id IS NOT NULL")?;
    let player_roster = query.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    Ok(Catalog {
        teams: leagues.iter().flat_map(|l| l.teams.iter().map(move |t| Choice { id:t.id, name:t.name.to_string(), league:l.id })).collect(),
        leagues: leagues.iter().map(|l| Choice { id:l.id, name:l.name.to_string(), league:l.id }).collect(),
        seasons, latest_completed_regular_season, player_roster,
    })
}

pub fn games(season: u16, league: u16, team: u16, catalog: &Catalog) -> Result<Vec<GameHeader>> {
    if season == 0 { return Ok(Vec::new()); }
    Ok(app_context().game_repository.load_processed_game_headers(season)?.into_iter()
        .filter(|g| catalog.includes_team(g.away_team.id, league, team) || catalog.includes_team(g.home_team.id, league, team)).collect())
}
pub fn game(id: u32) -> Result<GameDetail> { Ok(app_context().game_repository.load_game_detail(id)?) }
pub fn players(team: u16) -> Result<Vec<Player>> { Ok(app_context().game_repository.load_team_players(team)?) }
mod grades;
pub(crate) mod growth;
pub(crate) mod scouting;
pub(crate) mod career;
pub(crate) mod player_season;
pub use grades::AbilityGrades;

pub struct RosterStatus {
    pub(crate) training: std::collections::BTreeMap<i64, crate::domain::registration::farm::Window>,
    pub(crate) fatigue: std::collections::BTreeMap<i64, crate::repositories::season_workload::RosterFatigue>,
    pub grades: AbilityGrades,
    pub(crate) growth: growth::History,
    pub(crate) staff: Option<scouting::Staff>,
    pub date: NaiveDate,
    pub season: u16,
    pub seed: Option<u64>,
    pub form_enabled: bool,
    pub injuries: Vec<crate::domain::shared::injury::PlayerInjury>,
}

pub fn roster_status(team: u16) -> Result<RosterStatus> {
    use chrono::{Datelike, Local};
    use rusqlite::OptionalExtension;
    let conn = SqlDb::new()?.get_conn()?;
    let (date, season): (NaiveDate, Option<u16>) = conn
        .query_row(
            "SELECT planned_date, season FROM game
         WHERE actual_date IS NULL OR actual_date!='1900-01-01'
         ORDER BY actual_date IS NULL,
                  CASE WHEN actual_date IS NOT NULL THEN planned_date END DESC,
                  planned_date, id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_else(|| (Local::now().date_naive(), None));
    let staff = scouting::Staff::load(&conn, team)?;
    let settings = crate::repositories::simulation_settings::read_for_replay(&conn)?;
    Ok(RosterStatus {
        training: Default::default(),
        fatigue: Default::default(),
        grades: AbilityGrades::load(&conn)?,
        growth: growth::History::load(&conn,team,staff.is_none())?,
        staff,
        date,
        season: season.unwrap_or(date.year() as u16),
        seed: settings.scheduled_game_seed,
        form_enabled: settings.player_form,
        injuries: crate::repositories::player_injuries::active_for_team(&conn, team, date)?,
    })
}

pub(crate) fn team_status(team: u16, players: &[Player], active: &std::collections::HashSet<i64>) -> Result<RosterStatus> {
    let mut status = roster_status(team)?;
    let conn = SqlDb::new()?.get_conn()?;
    let tx = conn.unchecked_transaction()?;
    status.training = crate::repositories::registration::farm::windows(
        &tx, team, status.season, status.date, players, |id| active.contains(&id),
    )?;
    status.fatigue = crate::repositories::season_workload::roster_fatigue(&tx, team, players)?;
    tx.commit()?;
    Ok(status)
}

pub struct TeamCalendar {
    pub seasons: Vec<u16>,
    pub season: u16,
    pub games: Vec<TeamGameScheduleView>,
}

pub fn team_calendar(team: u16, selected: Option<u16>) -> Result<Option<TeamCalendar>> {
    let repo = &app_context().game_repository;
    let seasons = repo.team_seasons(team)?;
    let Some(&latest) = seasons.first() else { return Ok(None) };
    let season = selected.filter(|s| seasons.contains(s)).unwrap_or(latest);
    let games = repo.team_season_games(team, season)?;
    Ok(Some(TeamCalendar { seasons, season, games }))
}

pub fn schedule(team: u16, from: NaiveDate, to: NaiveDate) -> Result<Vec<TeamGameScheduleView>> {
    Ok(app_context().game_repository.load_team_game_schedules(team, from, to)?)
}
pub fn manager_profile(team: u16) -> Result<Option<(crate::domain::shared::batting_personnel::Manager, crate::domain::shared::player::PlayerInfo)>> {
    use crate::domain::shared::player::PlayerInfo;
    use crate::repositories::db::FromRow;
    let mut conn = SqlDb::new()?.get_conn()?;
    let tx = conn.transaction()?;
    let Some(manager) = crate::repositories::batting_personnel_repository::load_team_manager(&tx, team)? else {
        return Ok(None);
    };
    let profile = tx.query_row(
        "SELECT p.* FROM player_info p JOIN manager m ON m.player_info_id=p.id WHERE m.id=?1",
        [manager.id], |row| Ok(PlayerInfo::from_row(row)),
    )??;
    Ok(Some((manager, profile)))
}

/// Statistics default to the all-games aggregation; a season scopes them to one year.
pub fn statistics(kind: u8, league: u16, team: u16, catalog: &Catalog) -> Result<TableData> {
    statistics_with_filter(kind, league, team, catalog, false, 0, None)
}

pub(crate) fn statistics_with_filter(
    kind: u8,
    league: u16,
    team: u16,
    catalog: &Catalog,
    qualified_only: bool,
    season: u16,
    batting_position: Option<FieldingPosition>,
) -> Result<TableData> {
    statistics_for_scope(
        kind,
        StatisticsScope::League { league, team },
        catalog,
        qualified_only,
        season,
        batting_position,
    )
}

pub(crate) fn team_statistics(
    kind: u8,
    team: u16,
    catalog: &Catalog,
    qualified_only: bool,
    season: u16,
    batting_position: Option<FieldingPosition>,
) -> Result<TableData> {
    statistics_for_scope(
        kind,
        StatisticsScope::TeamPage(team),
        catalog,
        qualified_only,
        season,
        batting_position,
    )
}

enum StatisticsScope {
    League { league: u16, team: u16 },
    TeamPage(u16),
}

fn statistics_for_scope(
    kind: u8,
    scope: StatisticsScope,
    catalog: &Catalog,
    qualified_only: bool,
    season: u16,
    batting_position: Option<FieldingPosition>,
) -> Result<TableData> {
    let (league, team, team_view) = match scope {
        StatisticsScope::League { league, team } => (league, team, false),
        StatisticsScope::TeamPage(team) => (0, team, true),
    };
    let repo = &app_context().statistics_repository;
    let team_filter = (team != 0).then_some(team);
    let roster_entry = |id: i64| {
        let &(team_id, position) = catalog.player_roster.get(&id)?;
        catalog.includes_team(team_id, league, team).then(|| {
            let name = catalog.teams.iter().find(|t| t.id == team_id).map_or("—", |t| t.name.as_str());
            (name, position)
        })
    };
    match kind {
        1 => {
            let standings = repo.load_standings()?;
            Ok(standings_table(standings,league,team,catalog))
        }

        2 => {
            let stats = if qualified_only {
                qualified_season(season, catalog).map(|season| repo.load_qualified_batting_stats(season, team_filter)).transpose()?.unwrap_or_default()
            } else if season != 0 {
                repo.load_season_batting_stats(season, team_filter)?
            } else if let Some(team) = team_filter {
                repo.load_team_batting_stats(team)?
            } else {
                repo.load_batting_stats()?
            };
            let rows = stats
                .into_iter()
                .filter_map(|s| {
                    let (team, position) = roster_entry(s.batter.info.id)?;
                    let matches = batting_position.is_none_or(|filter| match filter {
                        FieldingPosition::Position(expected) => position == Some(expected),
                        FieldingPosition::Outfielder => {
                            position.is_some_and(Position::is_outfielder)
                        }
                    });
                    matches.then(|| {
                        let mut row = batting_row(&s, team);
                        if team_view {
                            row[1] = position.map_or_else(|| "—".to_owned(), |p| p.to_string());
                            row.swap(0, 1);
                        }
                        row
                    })
                })
                .collect();
            let mut columns = BATTING_COLUMNS.to_vec();
            if team_view {
                columns[..2].copy_from_slice(&["守備位置", "選手名"]);
            }
            Ok(TableData::new("打撃成績", &columns, rows))
        }
        _ => {
            let stats = if qualified_only {
                qualified_season(season, catalog).map(|season| repo.load_qualified_pitching_stats(season, team_filter)).transpose()?.unwrap_or_default()
            } else if season != 0 {
                repo.load_season_pitching_stats(season, team_filter)?
            } else if let Some(team) = team_filter {
                repo.load_team_pitching_stats(team)?
            } else {
                repo.load_pitching_stats()?
            };
            let rows = stats
                .into_iter()
                .filter_map(|s| {
                    let (team, _) = roster_entry(s.batter.info.id)?;
                    let mut row = pitching_row(&s, team);
                    if team_view {
                        row.remove(1);
                    }
                    Some(row)
                })
                .collect();
            let mut columns = PITCHING_COLUMNS.to_vec();
            if team_view {
                columns.remove(1);
            }
            Ok(TableData::new("投手成績", &columns, rows))
        }
    }
}

/// Qualification is measured against one regular season, so the career scope falls
/// back to the latest completed regular season.
fn qualified_season(season: u16, catalog: &Catalog) -> Option<u16> {
    (season != 0).then_some(season).or(catalog.latest_completed_regular_season)
}

const BATTING_COLUMNS: &[&str] = &[
    "選手名", "チーム", "打率", "試合", "打席", "打数", "安打", "二塁打", "三塁打",
    "本塁打", "塁打", "打点", "得点", "三振", "四球", "死球", "犠打", "犠飛",
    "盗塁", "盗塁死", "併殺打", "出塁率", "長打率", "ＯＰＳ", "得点圏打率", "失策",
];

fn batting_row(s: &crate::domain::shared::stats::BattingStats, team: &str) -> Vec<String> {
    let hits = s.single + s.double + s.triple + s.homerun;
    let total_bases = s.single + 2 * s.double + 3 * s.triple + 4 * s.homerun;
    let ratio = |n, d| (d != 0).then(|| f64::from(n) / f64::from(d));
    let display = |value: Option<f64>| value.map(decimal_rate).unwrap_or_else(|| "—".into());
    let obp = ratio(hits + s.bb + s.hbp, s.ab + s.bb + s.hbp + s.sf);
    let slg = ratio(total_bases, s.ab);
    vec![
        s.batter.info.full_name(), team.into(), display(ratio(hits, s.ab)),
        s.games.to_string(), s.pa.to_string(), s.ab.to_string(), hits.to_string(),
        s.double.to_string(), s.triple.to_string(), s.homerun.to_string(), total_bases.to_string(),
        s.rbi.to_string(), s.runs.to_string(), s.so.to_string(), s.bb.to_string(),
        s.hbp.to_string(),
        s.sh.to_string(), s.sf.to_string(), s.sb.to_string(), s.cs.to_string(), s.gidp.to_string(),
        display(obp), display(slg), display(obp.zip(slg).map(|(obp, slg)| obp + slg)),
        display(ratio(s.risp_hits, s.risp_ab)), s.errors.to_string(),
    ]
}

const PITCHING_COLUMNS: &[&str] = &[
    "選手名", "チーム", "防御率", "登板", "先発", "完投", "完封", "ＱＳ",
    "勝利", "敗戦", "ホールド", "ＨＰ", "セーブ", "勝率", "投球回", "被安打",
    "被本塁打", "奪三振", "奪三振率", "与四球", "与死球", "暴投", "ボーク",
    "失点", "自責点", "被打率", "Ｋ／ＢＢ", "ＱＳ率", "ＷＨＩＰ",
];

pub(crate) fn fielding_statistics(
    season: u16,
    league: u16,
    team: u16,
    position: Option<FieldingPosition>,
    qualified_only: bool,
) -> Result<TableData> {
    let show_passed_balls = position == Some(FieldingPosition::Position(Position::C));
    let mut columns = vec![
        "選手名", "守備位置", "チーム", "守備率", "試合", "刺殺", "補殺", "失策", "併殺",
    ];
    if show_passed_balls {
        columns.push("捕逸");
    }
    let rows = app_context()
        .statistics_repository
        .load_fielding_stats(season, league, team, position, qualified_only)?
        .into_iter()
        .map(|stats| {
            let clean_plays = stats.putouts + stats.assists;
            let chances = clean_plays + stats.errors;
            let fielding_percentage = if chances == 0 {
                "—".into()
            } else {
                decimal_rate(f64::from(clean_plays) / f64::from(chances))
            };
            let positions = stats
                .positions
                .iter()
                .map(Position::to_string)
                .collect::<Vec<_>>()
                .join(" / ");
            let mut row = vec![
                I18nManager::global().full_name(&stats.first_name, &stats.last_name),
                positions,
                stats.team,
                fielding_percentage,
                stats.games.to_string(),
                stats.putouts.to_string(),
                stats.assists.to_string(),
                stats.errors.to_string(),
                stats.double_plays.to_string(),
            ];
            if show_passed_balls {
                row.push(stats.passed_balls.to_string());
            }
            row
        })
        .collect();
    Ok(TableData::new("守備成績", &columns, rows))
}

fn pitching_row(s: &PitchingStats, team: &str) -> Vec<String> {
    let ratio = |n: u32, d: u32, scale: f64| (d > 0).then(|| f64::from(n) * scale / f64::from(d));
    let number = |n: Option<u32>| n.map(|v| v.to_string()).unwrap_or_else(|| "—".into());
    let rate = |value: Option<f64>, digits| {
        value.map(|v| format!("{v:.digits$}")).unwrap_or_else(|| "—".into())
    };
    let fraction = |value: Option<f64>| value.map(decimal_rate).unwrap_or_else(|| "—".into());
    vec![
        s.batter.info.full_name(),
        team.into(),
        rate(s.earned_runs.and_then(|n| ratio(n, s.outs, 27.0)), 2),
        s.games.to_string(),
        s.starts.to_string(),
        s.complete_games.to_string(),
        s.shutouts.to_string(),
        number(s.quality_starts),
        s.wins.to_string(),
        s.losses.to_string(),
        s.holds.to_string(),
        (s.holds + s.relief_wins).to_string(),
        s.saves.to_string(),
        fraction(ratio(s.wins, s.wins + s.losses, 1.0)),
        format_innings(s.outs),
        s.hits.to_string(),
        s.home_runs.to_string(),
        s.so.to_string(),
        rate(ratio(s.so, s.outs, 27.0), 2),
        s.bb.to_string(),
        s.hbp.to_string(),
        s.wild_pitches.to_string(),
        s.balks.to_string(),
        s.runs.to_string(),
        number(s.earned_runs),
        fraction(ratio(s.hits, s.at_bats, 1.0)),
        rate(ratio(s.so, s.bb, 1.0), 2),
        rate(s.quality_starts.and_then(|n| ratio(n, s.starts, 100.0)), 1),
        rate(ratio(s.hits + s.bb, s.outs, 3.0), 2),
    ]
}

pub(crate) fn format_innings(outs: u32) -> String {
    match (outs / 3, outs % 3) {
        (full, 0) => full.to_string(),
        (full, partial) => format!("{full}.{partial}"),
    }
}

/// Zero selects career totals; scheduled seasons are selectable before their first game.
pub fn season_standings(season:u16, league:u16, catalog:&Catalog)->Result<TableData> {
    let repo=&app_context().statistics_repository;
    let standings=if season==0 {repo.load_standings()?} else {repo.load_season_standings(season)?};
    Ok(standings_table(standings,league,0,catalog))
}

pub(crate) fn decimal_rate(value:f64)->String {
    let value=format!("{value:.3}");
    value.strip_prefix('0').unwrap_or(&value).to_string()
}
fn standings_table(mut standings:Vec<crate::domain::shared::stats::Standing>,league:u16,team:u16,catalog:&Catalog)->TableData {
    standings.sort_by(|a,b|b.pct.total_cmp(&a.pct).then_with(||b.wins.cmp(&a.wins)).then_with(||a.team.id.cmp(&b.team.id)));
    let mut leaders=HashMap::new();
    let mut ranks=HashMap::new();
    let mut rows=Vec::new();
    for s in standings {
        let team_league=catalog.teams.iter().find(|t|t.id==s.team.id).map(|t|t.league).unwrap_or(0);
        let (w,l)=*leaders.entry(team_league).or_insert((s.wins as f32,s.losses as f32));
        let state=ranks.entry(team_league).or_insert((0u32,-1.0f32,0u16,0u32));
        state.0+=1;
        if state.1!=s.pct || state.2!=s.wins {state.3=state.0;}
        state.1=s.pct;state.2=s.wins;
        let rank=state.3;
        if !catalog.includes_team(s.team.id,league,team){continue;}
        let gb=((w-s.wins as f32)+(s.losses as f32-l))/2.0;
        rows.push(vec![rank.to_string(),s.team.name.to_string(),s.games.to_string(),s.wins.to_string(),s.losses.to_string(),s.draws.to_string(),
            decimal_rate(s.pct as f64),format!("{gb:.1}"),s.remaining.to_string(),s.r.to_string(),s.ra.to_string(),s.homeruns.to_string(),s.steals.to_string(),
            s.ba.map(decimal_rate).unwrap_or_else(||"—".into()),s.era.map(|v|format!("{v:.2}")).unwrap_or_else(||"—".into()),s.errors.to_string()]);
    }
    TableData::new("順位表", &["順位","チーム","試合","勝","敗","分","勝率","ゲーム差","残試合","得点","失点","本塁打","盗塁","打率","防御率","失策"],rows)
}

pub fn scoreboard(board: &ScoreBoard) -> TableData {
    let mut columns = vec!["チーム".to_owned()];
    columns.extend((1..=board.max_inning_num).map(|n| n.to_string()));
    columns.extend(["計", "安", "失"].map(str::to_owned));
    let row = |name: &str, points: &[u8], total: u8, hits: u32, errors: u32, home: bool| {
        let mut cells = vec![name.into()];
        cells.extend((0..board.max_inning_num as usize).map(|i| {
            if home && board.is_last_bottom_inning_skiped && i+1 == board.max_inning_num as usize { "x".into() }
            else { points.get(i).map(u8::to_string).unwrap_or_else(|| "—".into()) }
        }));
        cells.extend([u32::from(total), hits, errors].map(|value| value.to_string()));
        cells
    };
    TableData {
        title: "スコアボード".into(),
        columns,
        rows: vec![
            row(&board.away_team_name, &board.away_innning_points,
                board.away_total_point, board.away_hits, board.away_errors, false),
            row(&board.home_team_name, &board.home_innning_points,
                board.home_total_point, board.home_hits, board.home_errors, true),
        ],
    }
}

/// GameCursor::is_last_count is relative to one half-inning, not the whole game.
pub fn final_game_cursor(game: GameDetail) -> GameCursor {
    let last = game.innings.iter().flat_map(|inning| inning.counts.iter()
        .map(move |count| (inning.seq, inning.tb, count.seq))).max_by_key(|(_,_,seq)| *seq);
    let mut cursor = GameCursor::new(game);
    if let Some((inning, tb, count)) = last {
        cursor.inning_seq = inning; cursor.inning_tb = tb; cursor.count_seq = count;
    }
    cursor
}

pub fn game_batting(cursor: &GameCursor, team: u16, title: &str) -> TableData {
    TableData::new(title, &["打順","位置","選手","PA","AB","H","2B","3B","HR"],
        cursor.current_batting_stats_for_team(team).into_iter().map(|s| vec![s.batting_order.to_string(),s.position.to_string(),s.player.full_name(),s.plate_appearances.to_string(),s.at_bats.to_string(),s.hits.to_string(),s.doubles.to_string(),s.triples.to_string(),s.home_runs.to_string()]).collect())
}
pub(crate) fn game_pitching(game: &GameDetail) -> Result<[TableData; 2]> {
    use crate::repositories::{db::DbClient, stat_cache};

    let db = DbClient::new()?;
    stat_cache::ensure_ready(&db)?;
    let conn = db.get_conn()?;
    let mut query = conn.prepare(
        "SELECT player_id, outs, hits, home_runs, so, bb, balks, runs,
                CASE WHEN unclassified_runs=0 THEN earned_runs END AS classified_earned_runs,
                wins, losses, holds, saves
         FROM game_pitching_stat_cache WHERE game_id=?1",
    )?;
    let mut pitches = HashMap::<i64, u32>::new();
    for pitch in &game.player_pitchings {
        *pitches.entry(pitch.pitcher_id).or_default() += 1;
    }
    let mut faced = HashMap::<i64, u32>::new();
    for play in &game.player_battings {
        if play.result.completes_plate_appearance() {
            *faced.entry(play.pitcher_id).or_default() += 1;
        }
    }

    let mut rows = query.query([game.id])?;
    let mut by_player = HashMap::new();
    let japanese = I18nManager::global().is_japanese();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get("player_id")?;
        let outs: u32 = row.get("outs")?;
        let earned: Option<u32> = row.get("classified_earned_runs")?;
        let decision = if row.get::<_, bool>("wins")? {
            if japanese { "勝" } else { "W" }
        } else if row.get::<_, bool>("losses")? {
            if japanese { "敗" } else { "L" }
        } else if row.get::<_, bool>("holds")? {
            "H"
        } else if row.get::<_, bool>("saves")? {
            "S"
        } else {
            ""
        };
        let era = earned
            .filter(|_| outs > 0)
            .map(|runs| format!("{:.2}", 27.0 * f64::from(runs) / f64::from(outs)))
            .unwrap_or_else(|| "—".into());
        let values = vec![
            era,
            format_innings(outs),
            pitches.get(&id).unwrap_or(&0).to_string(),
            faced.get(&id).unwrap_or(&0).to_string(),
            row.get::<_, u32>("hits")?.to_string(),
            row.get::<_, u32>("home_runs")?.to_string(),
            row.get::<_, u32>("so")?.to_string(),
            row.get::<_, u32>("bb")?.to_string(),
            row.get::<_, u32>("balks")?.to_string(),
            row.get::<_, u32>("runs")?.to_string(),
            earned.map_or_else(|| "—".into(), |n| n.to_string()),
        ];
        by_player.insert(id, (decision, values));
    }

    let mut pitchers: Vec<_> = game
        .player_entries
        .iter()
        .filter(|entry| entry.position == Position::P)
        .collect();
    pitchers.sort_by_key(|entry| (entry.start_count_seq, entry.player.id));
    Ok([&game.away_team, &game.home_team].map(|team| {
        let mut rows = Vec::new();
        for entry in pitchers.iter().filter(|entry| entry.team_id == team.id) {
            if let Some((decision, values)) = by_player.remove(&entry.player.id) {
                let mut row = vec![decision.to_owned(), entry.player.full_name()];
                row.extend(values);
                rows.push(row);
            }
        }
        TableData::new(
            team.name.to_string(),
            &[
                "",
                "選手名",
                "防御率",
                "投球回",
                "投球数",
                "打者",
                "被安打",
                "被本塁打",
                "奪三振",
                "与四球",
                "ボーク",
                "失点",
                "自責点",
            ],
            rows,
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_filters_teams_without_leaking_other_leagues() {
        let c = Catalog { leagues:vec![], teams:vec![Choice {id:1,name:"A".into(),league:7},Choice {id:2,name:"B".into(),league:8}],seasons:vec![],latest_completed_regular_season:None,player_roster:HashMap::new() };
        assert!(c.includes_team(1,7,0)); assert!(!c.includes_team(2,7,0));
        assert!(!c.includes_team(1,0,2)); assert!(c.includes_team(2,0,2));
    }
    #[test]
    fn final_box_score_cursor_includes_later_half_innings() {
        use crate::domain::shared::game::{Count,Inning,TB,GameType};
        use crate::domain::shared::team::Team;
        let count = |seq| Count {seq,fielding_positions:None,hit_and_run:false,point:0,ball:0,strike:0,out:3};
        let game = GameDetail {weather:None,id:1,actual_date:NaiveDate::from_ymd_opt(2026,4,1).unwrap(),away_team:Team::min(1,"A"),home_team:Team::min(2,"B"),game_type:GameType::Regular,stadium:Default::default(),
            innings:vec![Inning {seq:1,tb:TB::Top,counts:vec![count(1),count(2)]},Inning {seq:1,tb:TB::Bottom,counts:vec![count(3)]},Inning {seq:2,tb:TB::Top,counts:vec![count(9)]}],
            away_points:0,home_points:0,player_entries:vec![],player_pitchings:vec![],pitcher_fatigue:Default::default(),pitcher_runs:Default::default(),fielding_errors_by_count:Default::default(),player_pitching_decisions:vec![],player_home_runs:vec![],player_battings:vec![],player_runnings:vec![]};
        let cursor=final_game_cursor(game);
        assert_eq!((cursor.inning_seq,cursor.inning_tb,cursor.count_seq),(2,TB::Top,9));
    }

    #[test]
    fn scoreboard_keeps_missing_innings_distinct_from_zero_and_marks_unplayed_bottom() {
        let board = ScoreBoard {away_team_name:"A".into(),home_team_name:"B".into(),max_inning_num:2,away_total_point:0,home_total_point:1,away_hits:2,home_hits:3,away_errors:1,home_errors:0,away_innning_points:vec![0,0],home_innning_points:vec![1],is_last_bottom_inning_skiped:true};
        let table = scoreboard(&board);
        assert_eq!(table.columns, vec!["チーム", "1", "2", "計", "安", "失"]);
        assert_eq!(table.rows[0],vec!["A","0","0","0","2","1"]);
        assert_eq!(table.rows[1],vec!["B","1","x","1","3","0"]);
    }
    #[test]
    fn rate_display_omits_only_leading_zero_and_preserves_one() {
        assert_eq!(decimal_rate(0.0),".000");assert_eq!(decimal_rate(0.125),".125");
        assert_eq!(decimal_rate(2.0/3.0),".667");assert_eq!(decimal_rate(1.0),"1.000");
    }
    #[test]
    fn pitching_row_displays_requested_columns_and_computes_rates_from_outs() {
        use crate::domain::shared::player::PlayerInfo;
        let mut stats = PitchingStats {
            batter: Player::from_player_info(PlayerInfo::new_min(1, "First".into(), "Last".into())),
            games: 5, outs: 20, wins: 2, losses: 1, saves: 1, holds: 2, so: 8, bb: 2,
            starts: 2, complete_games: 0, shutouts: 0, quality_starts: Some(1), relief_wins: 1,
            hits: 5, home_runs: 1, hbp: 1, wild_pitches: 1, balks: 2, runs: 4, earned_runs: Some(3),
            at_bats: 26,
        };
        let row = pitching_row(&stats, "Team A");
        assert_eq!(PITCHING_COLUMNS.len(), row.len());
        assert_eq!(&PITCHING_COLUMNS[..3], &["選手名", "チーム", "防御率"]);
        assert_eq!(&row[1..], &[
            "Team A", "4.05", "5", "2", "0", "0", "1", "2", "1", "2", "3", "1", ".667",
            "6.2", "5", "1", "8", "10.80", "2", "1", "1", "2", "4", "3", ".192", "4.00", "50.0", "1.05",
        ]);
        stats.earned_runs = None;
        stats.quality_starts = None;
        stats.bb = 0;
        let row = pitching_row(&stats, "Team A");
        for index in [2, 7, 24, 26, 27] {
            assert_eq!(row[index], "—");
        }
        assert_eq!(row[28], "0.75");
    }

    #[test]
    fn standings_keep_rank_and_gap_when_filtering_a_team() {
        use crate::domain::shared::{stats::Standing,team::Team};
        let catalog=Catalog {leagues:vec![],teams:vec![Choice{id:1,name:"A".into(),league:1},Choice{id:2,name:"B".into(),league:1}],seasons:vec![],latest_completed_regular_season:None,player_roster:HashMap::new()};
        let standing=|id,wins,losses| Standing {team:Team::min(id,"Team"),games:wins+losses,wins,losses,draws:0,pct:wins as f32/(wins+losses) as f32,gb:0.0,
            r:10,ra:5,remaining:3,homeruns:1,steals:2,ba:Some(0.25),era:Some(2.5),errors:1};
        let table=standings_table(vec![standing(1,8,2),standing(2,6,4)],1,2,&catalog);
        assert_eq!(table.columns.len(),16);assert_eq!(table.rows.len(),1);
        assert_eq!(table.rows[0][0],"2");assert_eq!(table.rows[0][6],".600");assert_eq!(table.rows[0][7],"2.0");
        assert_eq!(table.rows[0][13],".250");assert_eq!(table.rows[0][14],"2.50");
    }

}

pub(crate) use crate::repositories::stat_cache::ReplayMatchups;

impl ReplayMatchups {
    /// Use the same cumulative scoring as the matchup card, including when
    /// reviewing an earlier pitch. Substitutes may have no plays in this game.
    pub(crate) fn season_average(&self, game: &GameDetail, player: i64, through: u16) -> Option<f64> {
        let (ab, hits) = game
            .player_battings
            .iter()
            .filter(|b| b.batter.id == player && b.count_seq <= through)
            .max_by_key(|b| b.count_seq)
            .and_then(|b| self.plays.get(&u32::from(b.count_seq)))
            .map(|p| (p.season_at_bats, p.season_hits))
            .or_else(|| self.pregame_batting.get(&player).copied())?;
        (ab > 0).then(|| f64::from(hits) / f64::from(ab))
    }
}

pub(crate) fn replay_matchups(game: u32) -> Result<ReplayMatchups> {
    use crate::repositories::{db::DbClient, stat_cache};
    let db = DbClient::new()?;
    stat_cache::ensure_ready(&db)?;
    let conn = db.get_conn()?;
    stat_cache::load_replay_matchups(&conn, game)
}

#[cfg(feature = "gui")]
pub(crate) fn registration(team: u16, players: &[Player]) -> Result<crate::repositories::registration::moves::Board> {
    let conn = SqlDb::new()?.get_conn()?;
    crate::repositories::registration::moves::board(&conn, team, players)
}

#[cfg(feature = "gui")]
pub(crate) fn notices() -> Result<Vec<crate::repositories::registration::notices::Notice>> {
    let conn = SqlDb::new()?.get_conn()?;
    Ok(crate::repositories::registration::notices::list(&conn)?)
}
