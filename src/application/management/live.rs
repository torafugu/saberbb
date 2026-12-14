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
    pregame_batting: Arc<std::collections::BTreeMap<i64, (u32, u32)>>,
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

impl Frame {
    /// Use the same cumulative scoring as the matchup card, including when
    /// reviewing an earlier pitch. Substitutes may have no plays in this game.
    pub fn season_average(&self, player: i64, through: u16) -> Option<f64> {
        let (ab, hits) = self
            .game
            .player_battings
            .iter()
            .filter(|b| b.batter.id == player && b.count_seq <= through)
            .max_by_key(|b| b.count_seq)
            .and_then(|b| self.stats.plays.get(&u32::from(b.count_seq)))
            .map(|p| (p.season_at_bats, p.season_hits))
            .or_else(|| self.pregame_batting.get(&player).copied())?;
        (ab > 0).then(|| f64::from(hits) / f64::from(ab))
    }
}

pub enum Finish {
    Played(Frame),
    Rain,
    Discarded,
}

struct Session {
    team: u16,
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
    let mut session = Session {
        team: fixture.team,
        bench: Bench::default(),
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
        pregame_batting: session.prior.batting,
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
