use crate::{
    app_context,
    application::viewing,
    domain::{
        game_service::bench,
        random_provider::RealRng,
        registration::farm::Line,
        shared::{
            game::GameType,
            injury::apply_availability,
            player::{Player, Position},
            player_form::apply_with_training,
            stats::{BattingStats, PitchingStats},
            team::Team,
        },
        strategy::{
            bullpen::Settings,
            manager_office::{
                BattingOrder, GamePlan, LineupSlot, OtherPitcher, ROTATION_SIZE, Rotation,
                SETUP_SLOTS,
            },
            pitcher_evaluation::PitcherAttributeWeights,
            pitching_usage::{PitcherRole, PitchingStaff},
            position_player_usage::{FielderPolicy, PositionPlayerPregame},
        },
    },
    repositories::{
        db::SqlDb,
        game_mode,
        game_repository::{GameRoundWriter, GameScheduleReader, ReplayPregame},
        manager_office,
        registration::farm,
        registration::moves::{self, Board},
        simulation_settings,
    },
};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use std::collections::BTreeMap;

pub(crate) use manager_office::Change;

pub(crate) struct Office {
    pub players: Vec<Player>,
    pub board: Board,
    pub plan: GamePlan,
    pub bullpen: Settings,
    pub fielders: FielderPolicy,
    pub records: Option<Records>,
}

pub(crate) struct Records {
    pub season: u16,
    pub batting: BTreeMap<i64, BattingStats>,
    pub pitching: BTreeMap<i64, PitchingStats>,
    pub farm: BTreeMap<i64, Line>,
}

pub(crate) fn load(team: u16, include_records: bool) -> Result<Office> {
    let players = viewing::players(team)?;
    let conn = SqlDb::new()?.get_conn()?;
    let tx = conn.unchecked_transaction()?;
    ensure!(
        game_mode::read(&tx)? == Some(team),
        "The managed team changed. Reload the office."
    );
    let board = moves::board(&tx, team, &players)?;
    let mut plan = manager_office::load(&tx, team)?.unwrap_or_default();
    if !plan.rotation.complete() {
        let legacy = crate::repositories::pitcher_roles::read(&tx, team, team)?;
        let mut selected: std::collections::HashSet<_> = plan.rotation.required().collect();
        for (id, role) in legacy {
            if !board.active.contains(&id) || selected.contains(&id) {
                continue;
            }
            match role {
                PitcherRole::Starter if plan.rotation.starters.len() < ROTATION_SIZE => {
                    plan.rotation.starters.push(id);
                    selected.insert(id);
                }
                PitcherRole::Setup if plan.rotation.setups.len() < SETUP_SLOTS => {
                    plan.rotation.setups.push(id);
                    selected.insert(id);
                }
                PitcherRole::Closer if plan.rotation.closer.is_none() => {
                    plan.rotation.closer = Some(id);
                    selected.insert(id);
                }
                PitcherRole::Long | PitcherRole::MopUp | PitcherRole::LongMopUp => {
                    if !plan.rotation.others.iter().flatten().any(|p| p.id == id) {
                        plan.rotation
                            .others
                            .push(Some(OtherPitcher::from_role(id, role)));
                    }
                }
                _ => {}
            }
        }
    }
    let manager = crate::repositories::batting_personnel_repository::load_team_manager(&tx, team)?;
    let bullpen = match &manager {
        Some(manager) => crate::repositories::bullpen::settings(&tx, team, manager.id)?,
        None => Settings::default(),
    };
    let fielders = plan.fielder_policy.unwrap_or_else(|| {
        manager.map(|manager| manager.lineup_strategy).unwrap_or_default().settings()
    });
    let farm_records = if include_records {
        let season = tx.query_row(
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM game WHERE season=s.current_season) THEN s.current_season
                         ELSE COALESCE((SELECT MIN(season) FROM game WHERE season>=s.current_season),s.current_season) END
             FROM game_season s", [], |r| r.get(0),
        )?;
        let latest: Option<NaiveDate> = tx.query_row(
            "SELECT MAX(actual_date) FROM game WHERE season=?1 AND actual_date!='1900-01-01'",
            [season],
            |r| r.get(0),
        )?;
        let mut lines = BTreeMap::new();
        if let Some(end) = latest.and_then(|date| date.succ_opt()) {
            let seed = simulation_settings::read_for_replay(&tx)?.scheduled_game_seed;
            let windows = farm::windows(&tx, team, season, end, &players, |id| {
                board.active.contains(&id)
            })?;
            for player in players
                .iter()
                .filter(|p| !board.active.contains(&p.info.id))
            {
                if let Some(window) = windows.get(&player.info.id) {
                    let line = window.line(player, seed);
                    if line.innings > 0 || line.pa() > 0 {
                        lines.insert(player.info.id, line);
                    }
                }
            }
        }
        Some((season, latest.is_some(), lines))
    } else {
        None
    };
    tx.commit()?;
    drop(conn);
    let records = if let Some((season, played, farm)) = farm_records {
        let repo = &app_context().statistics_repository;
        let (batting, pitching) = if played {
            (
                repo.load_season_batting_stats(season, Some(team))?,
                repo.load_season_pitching_stats(season, Some(team))?,
            )
        } else {
            (Vec::new(), Vec::new())
        };
        Some(Records {
            season,
            batting: batting
                .into_iter()
                .map(|stats| (stats.batter.info.id, stats))
                .collect(),
            pitching: pitching
                .into_iter()
                .map(|stats| (stats.batter.info.id, stats))
                .collect(),
            farm,
        })
    } else {
        None
    };
    Ok(Office {
        players,
        board,
        plan,
        bullpen,
        fielders,
        records,
    })
}

fn recommendation_input(team: u16, office: Office) -> Result<(Team, f64, ReplayPregame)> {
    let repo = &app_context().game_repository;
    if let Some(fixture) = super::live::next_game(team)? {
        let mut schedule = repo
            .pending_games(Some(fixture.id))?
            .pop()
            .context("Fixture changed")?;
        let history = bench::history(repo, &schedule)?;
        let settings = repo.load_simulation_settings()?;
        ensure!(
            schedule.away_team.id == team || schedule.home_team.id == team,
            "The managed team is missing from the fixture"
        );
        let is_away = schedule.away_team.id == team;
        if settings.player_form {
            let club = if is_away {
                &schedule.away_team
            } else {
                &schedule.home_team
            };
            let windows = if matches!(schedule.game_type, GameType::Regular) {
                repo.registration_for_fixture(club, &schedule)?
                    .map(|state| state.windows)
                    .unwrap_or_default()
            } else {
                Default::default()
            };
            apply_with_training(&mut schedule, settings.scheduled_game_seed, &windows);
        }
        let injuries =
            if settings.player_injuries && !matches!(schedule.game_type, GameType::Exhibition) {
                repo.load_player_injury_history(&schedule)?
            } else {
                Default::default()
            };
        let mut club = if is_away {
            schedule.away_team
        } else {
            schedule.home_team
        };
        apply_availability(&mut club, &injuries, schedule.planned_date);
        return Ok((club, schedule.base_four_seam_speed, history));
    }
    let conn = SqlDb::new()?.get_conn()?;
    let mut club = Team::min(team, "");
    club.manager =
        crate::repositories::batting_personnel_repository::load_team_manager(&conn, team)?;
    club.players = office
        .players
        .into_iter()
        .filter(|p| {
            office.board.active.contains(&p.info.id)
                && !office.board.locked.contains_key(&p.info.id)
        })
        .collect();
    let speed = conn.query_row(
        "SELECT COALESCE(l.base_four_seam_speed,40.833) FROM team t JOIN league l ON l.id=t.league_id WHERE t.id=?1",
        [team], |r| r.get(0),
    )?;
    Ok((club, speed, ReplayPregame::default()))
}

pub(crate) fn recommend_rotation(team: u16) -> Result<Rotation> {
    let office = load(team, false)?;
    let first_team_pitchers: Vec<_> = office
        .players
        .iter()
        .filter(|p| p.can_play(Position::P) && office.board.active.contains(&p.info.id))
        .map(|p| p.info.id)
        .collect();
    let (club, speed, history) = recommendation_input(team, office)?;
    let staff = PitchingStaff::new(
        &club,
        &history.pitcher_loads,
        speed,
        PitcherAttributeWeights::default(),
        &history.pitching_stats,
    );
    let starters: Vec<_> = staff.ranked_starters().take(ROTATION_SIZE).collect();
    let assignments = starters
        .iter()
        .map(|&id| (id, PitcherRole::Starter))
        .collect();
    let roles = staff.plan(&club, &assignments, &history.bullpen).roles;
    let others = first_team_pitchers
        .into_iter()
        .filter_map(|id| {
            let role = roles.get(&id).copied().unwrap_or(PitcherRole::Middle);
            (!matches!(
                role,
                PitcherRole::Starter | PitcherRole::Setup | PitcherRole::Closer
            ))
            .then(|| Some(OtherPitcher::from_role(id, role)))
        })
        .collect();
    Ok(Rotation {
        starters,
        setups: roles
            .iter()
            .filter_map(|(&id, &role)| (role == PitcherRole::Setup).then_some(id))
            .collect(),
        closer: roles
            .iter()
            .find_map(|(&id, &role)| (role == PitcherRole::Closer).then_some(id)),
        others,
    })
}

pub(crate) fn recommend_order(team: u16, policy: FielderPolicy) -> Result<BattingOrder> {
    ensure!(policy.valid(), "Invalid fielder policy parameters");
    let (club, _, history) = recommendation_input(team, load(team, false)?)?;
    let form = PositionPlayerPregame {
        opportunities: None,
        fatigue: &history.position_fatigue,
        batting_form: Some(&history.batting_form),
    };
    let plan = GamePlan {
        team,
        fielder_policy: Some(policy),
        ..Default::default()
    };
    let lineup = club.select_lineup(&mut RealRng::from_seed(0), None, Some(form), Some(&plan))?;
    let mut order = BattingOrder::default();
    for player in &lineup.players {
        if let Some(slot) = player.batting_order {
            order.0[usize::from(slot) - 1] = LineupSlot {
                position: player.fielding_position.unwrap_or(Position::DH),
                player: Some(player.id),
            };
        }
    }
    Ok(order)
}

pub(crate) fn save(team: u16, change: Change) -> Result<()> {
    let players = viewing::players(team)?;
    let mut conn = SqlDb::new()?.get_conn()?;
    manager_office::save(&mut conn, team, &players, &change)
}
