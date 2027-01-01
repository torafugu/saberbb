//! Run one real scheduled game on a worker. No SQLite connection or transaction
//! is held while waiting for the manager.
use super::{GameService, app_context, prepare_next_round};
use crate::application::viewing;
use crate::domain::{
    game_service::live::{
        CountControl,
        personnel::{Bench, OptionForSlot},
    },
    shared::{
        game::{GameDetail, GameSchedule, TB},
        game_state::GameState,
        player::PlayerInfo,
    },
};
use crate::repositories::{db::DbClient, game_mode, stat_cache, weather};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use rusqlite::OptionalExtension;
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};
use tokio::sync::mpsc::UnboundedSender;

mod projection;
use projection::Pregame;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixture {
    pub id: u32,
    pub team: u16,
    pub date: NaiveDate,
    pub away: String,
    pub home: String,
    pub park: String,
    season: u16,
    round: u16,
}

#[derive(Clone)]
pub(crate) struct Candidate {
    pub role: Option<crate::domain::strategy::pitching_usage::PitcherRole>,
    pub streak: u8,
    pub roles: crate::domain::shared::coverage::Roles,
    pub id: i64,
    pub name: String,
    pub position: crate::domain::shared::player::Position,
    pub fatigue: f64,
    pub available: bool,
}

pub(crate) struct Preview {
    pub fixture: Fixture,
    pub players: Vec<Candidate>,
    pub recommended: BTreeSet<i64>,
}

pub(crate) fn preview(team: u16) -> Result<Option<Arc<Preview>>> {
    use crate::domain::{
        game_service::bench,
        shared::{game::GameType, injury::apply_availability, player_form::apply_with_training},
    };
    use crate::repositories::game_repository::{GameRoundWriter, GameScheduleReader};
    let Some(fixture) = next_game(team)? else {
        return Ok(None);
    };
    let repo = &app_context().game_repository;
    let mut game = repo
        .pending_games(Some(fixture.id))?
        .pop()
        .context("Fixture changed")?;
    let settings = repo.load_simulation_settings()?;
    let history = bench::history(repo, &game)?;
    if settings.player_form {
        let mut windows = std::collections::BTreeMap::new();
        if matches!(game.game_type, GameType::Regular) {
            let roster = if game.home_team.id == team { &game.home_team } else { &game.away_team };
            if let Some(registration) = repo.registration_for_fixture(roster, &game)? {
                windows = registration.windows;
            }
        }
        apply_with_training(&mut game, settings.scheduled_game_seed, &windows);
    }
    let injuries = if settings.player_injuries && !matches!(game.game_type, GameType::Exhibition) {
        repo.load_player_injury_history(&game)?
    } else {
        Default::default()
    };
    let roster = if game.home_team.id == team {
        &mut game.home_team
    } else {
        &mut game.away_team
    };
    let mut players: Vec<_> = roster
        .players
        .iter()
        .map(|p| Candidate {
            role: None,
            streak: history.bullpen.streak.get(&p.info.id).copied().unwrap_or(0),
            roles: crate::domain::shared::coverage::Roles::new(p),
            id: p.info.id,
            name: p.info.full_name(),
            position: p.defense_skills.position,
            fatigue: bench::fatigue(p, &history),
            available: true,
        })
        .collect();
    apply_availability(roster, &injuries, game.planned_date);
    let plan = settings.pitcher_roles.then(|| bench::plan(roster, &history, game.base_four_seam_speed));
    for p in &mut players {
        p.role = plan.as_ref().and_then(|plan| plan.roles.get(&p.id).copied());
        p.available = roster.players.iter().any(|q| q.info.id == p.id);
    }
    players.sort_by_key(|p| {
        (
            crate::domain::shared::player::Position::ALL
                .iter()
                .position(|pos| *pos == p.position),
            p.id,
        )
    });
    let recommended = bench::select(roster, &history, game.base_four_seam_speed, plan.as_ref());
    Ok(Some(Arc::new(Preview {
        fixture,
        players,
        recommended,
    })))
}

pub fn next_game(team: u16) -> Result<Option<Fixture>> {
    let db = DbClient::new()?;
    let conn = db.get_conn()?;
    let column = weather::column(&conn)?;
    Ok(conn
        .query_row(
            &format!(
                "SELECT g.id,g.planned_date,a.name,h.name,s.name,g.season,g.round_seq
         FROM game g JOIN team a ON a.id=g.away_team_id JOIN team h ON h.id=g.home_team_id
         JOIN stadium s ON s.id=g.stadium_id
         WHERE g.actual_date IS NULL AND {column} IS NOT 'Rain' AND ?1 IN (a.id,h.id)
         ORDER BY g.season,g.round_seq,g.planned_date,g.seq,g.id LIMIT 1"
            ),
            [team],
            |r| {
                Ok(Fixture {
                    team,
                    id: r.get(0)?,
                    date: r.get(1)?,
                    away: r.get(2)?,
                    home: r.get(3)?,
                    park: r.get(4)?,
                    season: r.get(5)?,
                    round: r.get(6)?,
                })
            },
        )
        .optional()?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Manual,
}

pub enum Command {
    Pause,
    Advance(Mode),
    Replace(i64, i64),
    Delegate,
    Discard,
}

pub struct Frame {
    pub game: Arc<GameDetail>,
    pub stats: stat_cache::ReplayMatchups,
    pub paused: bool,
    pub choices: Vec<OptionForSlot>,
    pub next: (u8, TB),
    pub batter: Option<i64>,
    pub runners: [Option<PlayerInfo>; 3],
    pub notice: Option<String>,
    pub bases: std::collections::BTreeMap<u16, [Option<i64>; 3]>,
}

pub enum Finish {
    Played(Frame),
    Rain,
    Discarded,
}

struct Session {
    team: u16,
    selected: Option<BTreeSet<i64>>,
    bench: Bench,
    commands: Receiver<Command>,
    frames: UnboundedSender<Frame>,
    prior: Pregame,
    initial_mode: Mode,
    started: bool,
    step_from: Option<usize>,
    delegating: bool,
    discarded: bool,
    interval: Duration,
}

impl CountControl for Session {
    fn team_id(&self) -> u16 {
        self.team
    }
    fn selected_players(&self) -> Option<&BTreeSet<i64>> {
        self.selected.as_ref()
    }
    fn delegated(&self) -> bool {
        // A manual PH/PR may have a reserved defender. Keep that reservation
        // until the next change of sides so the AI cannot use the player twice.
        self.delegating && !self.bench.has_pending_covers()
    }
    fn before_count(&mut self, state: &mut GameState, game: &GameSchedule) -> Result<()> {
        let home = self.team == game.home_team.id;
        let team = if home {
            &game.home_team
        } else {
            &game.away_team
        };
        self.bench.prepare_defense(state, team, home)?;
        if self.delegating {
            return Ok(());
        }
        let pitches = state.game_result.player_pitchings.len();
        let mut paused = if !self.started {
            self.started = true;
            if self.initial_mode == Mode::Auto {
                return Ok(());
            }
            // Publish the real starting lineups before releasing the first pitch.
            true
        } else {
            // Pickoffs and other non-pitch counts do not consume a manual step.
            if self.step_from.is_some_and(|before| pitches == before) {
                return Ok(());
            }
            self.step_from.take().is_some()
        };
        let mut notice = None;
        loop {
            let choices = if paused {
                self.bench.choices(state, team, home)
            } else {
                vec![]
            };
            let frame = self
                .prior
                .frame(game, state, paused, choices, notice.take())?;
            self.frames
                .send(frame)
                .map_err(|_| anyhow::anyhow!("Live screen closed"))?;
            let command = if paused {
                self.commands.recv().context("Live screen closed")?
            } else {
                match self.commands.recv_timeout(self.interval) {
                    Ok(c) => c,
                    Err(RecvTimeoutError::Timeout) => return Ok(()),
                    Err(e) => return Err(e.into()),
                }
            };
            match command {
                Command::Pause => paused = true,
                Command::Advance(mode) if paused => {
                    self.step_from = (mode == Mode::Manual).then_some(pitches);
                    return Ok(());
                }
                Command::Replace(out, id) if paused => {
                    if let Err(e) = self.bench.substitute(state, team, home, out, id) {
                        notice = Some(e.to_string());
                    }
                }
                Command::Delegate if paused => {
                    self.delegating = true;
                    return Ok(());
                }
                Command::Discard if paused => {
                    self.discarded = true;
                    anyhow::bail!("Game discarded before saving");
                }
                _ => {}
            }
        }
    }
}

pub fn play(
    fixture: Fixture,
    mode: Mode,
    selected: Option<BTreeSet<i64>>,
    commands: Receiver<Command>,
    frames: UnboundedSender<Frame>,
    interval: Duration,
) -> Result<Finish> {
    ensure!(
        game_mode::load()? == Some(fixture.team)
            && next_game(fixture.team)?.as_ref() == Some(&fixture),
        "The managed team or schedule changed. Reload the game."
    );
    let db = DbClient::new()?;
    let mut service = GameService {
        repo: app_context().game_repository.clone(),
    };
    loop {
        let mut conn = db.get_conn()?;
        prepare_next_round(&mut conn)?;
        let cursor: (u16, u16) = conn.query_row(
            "SELECT current_season,current_round_seq FROM game_season",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        drop(conn);
        if cursor == (fixture.season, fixture.round) {
            break;
        }
        ensure!(
            cursor < (fixture.season, fixture.round),
            "Schedule changed before first pitch"
        );
        // On a bye, let the rest of the league catch up in normal calendar order.
        service.process_game_round()?;
    }
    stat_cache::ensure_ready(&db)?;
    let bench = {
        let conn = db.get_conn()?;
        let priorities = crate::repositories::manager_office::load(&conn, fixture.team)?
            .map_or_else(Default::default, |plan| plan.bench_roles);
        Bench::new(priorities)
    };
    let mut session = Session {
        team: fixture.team,
        selected: if mode == Mode::Manual { selected } else { None },
        bench,
        commands,
        frames,
        prior: Pregame::load(&db, fixture.id)?,
        started: false,
        initial_mode: mode,
        step_from: None,
        delegating: false,
        discarded: false,
        interval,
    };
    let result = service.process_live_round(fixture.id, &mut session);
    if session.discarded {
        return Ok(Finish::Discarded);
    }
    result?;
    if !session.started {
        return Ok(Finish::Rain);
    }
    let game = Arc::new(viewing::game(fixture.id)?);
    let stats = viewing::replay_matchups(fixture.id)?;
    Ok(Finish::Played(Frame {
        game,
        stats,
        paused: false,
        choices: vec![],
        next: (0, TB::Top),
        batter: None,
        runners: [None, None, None],
        notice: None,
        bases: session.prior.bases,
    }))
}
