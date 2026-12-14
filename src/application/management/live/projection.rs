//! Project the played prefix into the same read model as the saved pitch viewer.
//! Never write partial counts into season tables.
use super::*;
use crate::domain::{
    resolver::running_resolver::RunningEvent,
    shared::{game::BattingResult as B, game_stats::*},
};
use crate::repositories::stat_cache::{ReplayFigures, ReplayMatchups, ScoredAppearance};
use std::collections::{BTreeMap, HashMap};

pub(super) struct Pregame {
    pub(super) bases: BTreeMap<u16, [Option<i64>; 3]>,
    batting: Arc<BTreeMap<i64, (u32, u32)>>,
    era: BTreeMap<i64, f64>,
}

impl Pregame {
    pub fn load(db: &DbClient, id: u32) -> Result<Self> {
        let c = db.get_conn()?;
        let mut q = c.prepare(
            "SELECT b.player_id,SUM(ab),SUM(single+double+triple+homerun)
            FROM game_batting_stat_cache b JOIN game g ON g.id=b.game_id
            JOIN game f ON f.season=g.season AND f.game_type=g.game_type
            WHERE f.id=?1 AND g.actual_date<=f.planned_date GROUP BY b.player_id",
        )?;
        let batting = q
            .query_map([id], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = c.prepare(
            "SELECT p.player_id,27.0*SUM(earned_runs)/SUM(outs)
            FROM game_pitching_stat_cache p JOIN game g ON g.id=p.game_id
            JOIN game f ON f.season=g.season AND f.game_type=g.game_type
            WHERE f.id=?1 AND g.actual_date<=f.planned_date GROUP BY p.player_id
            HAVING SUM(outs)>0 AND SUM(unclassified_runs)=0",
        )?;
        let era = q
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            batting: Arc::new(batting),
            era,
            bases: Default::default(),
        })
    }

    pub fn frame(
        &mut self,
        schedule: &GameSchedule,
        s: &GameState,
        paused: bool,
        choices: Vec<OptionForSlot>,
        notice: Option<String>,
    ) -> Result<Frame> {
        let g = &s.game_result;
        let mut innings = g.innings.clone();
        if !s.inning.counts.is_empty() {
            innings.push(s.inning.clone());
        }
        let players: HashMap<_, _> = [&schedule.away_team, &schedule.home_team]
            .into_iter()
            .flat_map(|team| {
                team.players
                    .iter()
                    .map(move |p| (p.info.id, (team.id, &p.info)))
            })
            .collect();
        let info = |id: &i64| players.get(id).map(|(_, p)| (*p).clone());
        let mut stats = ReplayMatchups {
            pregame_batting: self.batting.clone(),
            ..Default::default()
        };
        let mut lines = self.batting.as_ref().clone();
        let mut entries = Vec::new();
        for e in &g.player_entries {
            let &(team_id, p) = players
                .get(&e.player_id)
                .context("Missing player in live lineup")?;
            stats.throws.insert(p.id, p.throw_side);
            entries.push(PlayerGameEntryView {
                start_count_seq: e.start_count_seq,
                end_count_seq: e.end_count_seq.unwrap_or(s.count_seq),
                team_id,
                position: e.position,
                batting_order: e.batting_order,
                player: p.clone(),
            });
        }
        let mut errors = BTreeMap::new();
        let mut battings = Vec::new();
        let fields: HashMap<_, _> = g
            .player_fieldings
            .iter()
            .rev()
            .map(|f| (f.count_seq, f.time_to_field))
            .collect();
        let tagups: std::collections::HashSet<_> = g
            .player_runnings
            .iter()
            .filter(|r| r.event == RunningEvent::TagUp && r.runs_scored > 0)
            .map(|r| r.count_seq)
            .collect();
        let points: HashMap<_, _> = innings
            .iter()
            .flat_map(|i| &i.counts)
            .filter(|c| c.point > 0)
            .map(|c| (c.seq, u32::from(c.point)))
            .collect();
        for b in &g.player_battings {
            let batter = info(&b.batter_id).context("Missing batter")?;
            let hit = matches!(b.result, B::Single | B::Double | B::Triple | B::HomeRun);
            let sf = b.result == B::Out && tagups.contains(&b.count_seq);
            let (ab, hits) = lines.entry(b.batter_id).or_default();
            if hit
                || (!sf
                    && matches!(
                        b.result,
                        B::Strikeout
                            | B::Out
                            | B::FieldersChoice
                            | B::ReachedOnError
                            | B::DoublePlay
                    ))
            {
                *ab += 1;
            }
            *hits += u32::from(hit);
            stats.plays.insert(
                b.count_seq.into(),
                ReplayFigures {
                    appearance: b
                        .result
                        .completes_plate_appearance()
                        .then_some(ScoredAppearance {
                            hit,
                            sacrifice_fly: sf,
                            swung: b.swing_decision.map(|d| d.swung),
                            risp: false,
                            rbi: points.get(&b.count_seq).map_or(0, |&runs| {
                                // A run on ball four only earns an RBI if forced.
                                if b.result == B::DoublePlay
                                    || (matches!(b.result, B::Walk | B::HitByPitch)
                                        && !self
                                            .bases
                                            .get(&b.count_seq.saturating_sub(1))
                                            .is_some_and(|bases| bases.iter().all(Option::is_some)))
                                    || b.fielding_misplays.iter().flatten().any(|m| {
                                        m.error.as_ref().is_some_and(|e| e.prevented_double_play)
                                    })
                                {
                                    return 0;
                                }
                                let errors = b
                                    .fielding_misplays
                                    .iter()
                                    .flatten()
                                    .filter_map(|m| m.error.as_ref())
                                    .map(|e| u32::from(e.runs_scored_on_error))
                                    .sum::<u32>();
                                let steals = g
                                    .player_runnings
                                    .iter()
                                    .filter(|r| {
                                        r.count_seq == b.count_seq
                                            && r.event == RunningEvent::BaseSteal
                                    })
                                    .map(|r| u32::from(r.runs_scored))
                                    .sum::<u32>();
                                runs.saturating_sub(errors + steals)
                            }),
                        }),
                    pitcher: Some(b.pitcher_id),
                    era: self.era.get(&b.pitcher_id).copied(),
                    season_at_bats: *ab,
                    season_hits: *hits,
                },
            );
            if let Some(plays) = &b.fielding_misplays {
                errors.insert(
                    b.count_seq,
                    plays.iter().filter(|p| p.error.is_some()).count() as u32,
                );
            }
            battings.push(PlayerGameBattingView {
                count_seq: b.count_seq,
                pitcher_id: b.pitcher_id,
                batting_side: Some(batter.batting_side),
                catcher_passed_ball: b.catcher_passed_ball.unwrap_or(false),
                time_to_field: fields.get(&b.count_seq).copied(),
                batter,
                ball: b.ball,
                fielder_position: b.fielder_position,
                result: b.result,
            });
        }
        let mut running = Vec::new();
        for r in &g.player_runnings {
            if r.event == RunningEvent::PickoffError {
                *errors.entry(r.count_seq).or_default() += 1;
            }
            running.push(PlayerGameRunningView {
                count_seq: r.count_seq,
                seq: r.seq,
                defense_time: r.defense_time,
                runner_time: r.runner_time,
                throw_target_base: r.throw_target_base,
                target_runner: r.target_runner_id.as_ref().and_then(info),
                event: r.event,
                play_type: r.play_type,
                ruling: r.ruling,
                runs_scored: r.runs_scored,
                runner_1st: r.runner_1st_id.as_ref().and_then(info),
                runner_2nd: r.runner_2nd_id.as_ref().and_then(info),
                runner_3rd: r.runner_3rd_id.as_ref().and_then(info),
            });
        }
        let game = GameDetail {
            id: g.id,
            actual_date: g.actual_date,
            weather: None,
            away_team: schedule.away_team.clone(),
            home_team: schedule.home_team.clone(),
            game_type: schedule.game_type.clone(),
            stadium: schedule.stadium.clone(),
            innings,
            away_points: s.away_total_point,
            home_points: s.home_total_point,
            player_entries: entries,
            player_pitchings: g
                .player_pitchings
                .iter()
                .map(|p| PlayerGamePitchingView {
                    count_seq: p.count_seq,
                    pitcher_id: p.pitcher_id,
                    ball: p.ball,
                })
                .collect(),
            pitcher_fatigue: Default::default(),
            pitcher_runs: Default::default(),
            fielding_errors_by_count: errors,
            player_pitching_decisions: vec![],
            player_home_runs: vec![],
            player_battings: battings,
            player_runnings: running,
        };
        let r = &s.inning_state.runners;
        let lineup = if s.inning_tb == TB::Top {
            &s.away_lineup
        } else {
            &s.home_lineup
        };
        let batter = s
            .inning_state
            .active_batter
            .as_ref()
            .map(|b| b.id)
            .or_else(|| lineup.next_position_player().map(|p| p.id));
        // Sequence zero is the opening cursor. No pitch or batting event is recorded.
        if s.count_seq == 1 {
            let pitcher = s.current_pitcher()?.id;
            let (ab, hits) = batter
                .and_then(|id| self.batting.get(&id).copied())
                .unwrap_or_default();
            stats.plays.insert(
                0,
                ReplayFigures {
                    appearance: None,
                    pitcher: Some(pitcher),
                    era: self.era.get(&pitcher).copied(),
                    season_at_bats: ab,
                    season_hits: hits,
                },
            );
        }
        // Keep post-play occupancy even on pitches without a running record.
        // Paused substitutions affect the next pitch, never the recorded past.
        self.bases.entry(s.count_seq - 1).or_insert_with(|| {
            [r.runner_1st, r.runner_2nd, r.runner_3rd].map(|v| v.map(|runner| runner.id))
        });
        Ok(Frame {
            bases: self.bases.clone(),
            game: Arc::new(game),
            stats,
            paused,
            choices,
            notice,
            next: (s.inning_seq, s.inning_tb),
            batter,
            runners: [r.runner_1st, r.runner_2nd, r.runner_3rd]
                .map(|r| r.and_then(|r| info(&r.id))),
        })
    }
}
