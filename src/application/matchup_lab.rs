use crate::config::{SimulationConfig, load_app_config};
use crate::domain::game_service::ScheduledGameSimulation;
use crate::domain::matchup_lab::{self, MatchupStats};
use crate::domain::shared::batting_timing_or::SeasonBattingReference;
use crate::domain::shared::player::Player;
use crate::repositories::game_repository::{GamePlayerReader, SqlGameRepository};
use anyhow::{Context, Result};
use std::sync::Arc;

use super::viewing::Choice;

pub(crate) struct Participant {
    pub name: String,
    pub team_id: u16,
    pub league_id: u16,
    player: Player,
}

#[derive(Clone)]
pub(crate) struct Laboratory(Arc<Inputs>);

impl PartialEq for Laboratory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

struct Inputs {
    pitchers: Vec<Participant>,
    batters: Vec<Participant>,
    baseline: SimulationConfig,
    reference: Option<SeasonBattingReference>,
}

pub(crate) fn load(teams: &[Choice]) -> Result<Laboratory> {
    let path = load_app_config()?.database_path;
    let repo = SqlGameRepository::read_only(&path)?;
    let baseline = repo.replay_simulation_settings()?;
    let mut pitchers = Vec::new();
    let mut batters = Vec::new();
    for team in teams {
        let mut players = repo
            .load_team_players(team.id)
            .with_context(|| format!("Loading the {} roster", team.name))?;
        players.sort_by_key(|player| player.info.id);
        for player in players {
            let name = format!(
                "{} · {} #{}",
                team.name,
                player.info.full_name(),
                player.info.uniform_number
            );
            let participant = Participant {
                name,
                team_id: team.id,
                league_id: team.league,
                player,
            };
            if participant.player.defense_skills.pitcher.is_some() {
                pitchers.push(participant);
            } else if participant.player.offense_skills.batter.is_some() {
                batters.push(participant);
            }
        }
    }
    let reference = SeasonBattingReference::from_batters(
        batters
            .iter()
            .filter_map(|participant| participant.player.offense_skills.batter),
    );
    Ok(Laboratory(Arc::new(Inputs {
        pitchers,
        batters,
        baseline,
        reference,
    })))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Comparison {
    pub before: MatchupStats,
    pub after: MatchupStats,
}

impl Laboratory {
    pub(crate) fn pitchers(&self) -> &[Participant] {
        &self.0.pitchers
    }
    pub(crate) fn batters(&self) -> &[Participant] {
        &self.0.batters
    }
    pub(crate) fn baseline(&self) -> &SimulationConfig {
        &self.0.baseline
    }

    pub(crate) fn compare(
        &self,
        pitcher: Option<usize>,
        batter: Option<usize>,
        settings: SimulationConfig,
        appearances: u32,
        seed: u64,
    ) -> Result<Comparison> {
        let pitcher = match pitcher {
            Some(index) => self
                .pitchers()
                .get(index)
                .context("Unknown pitcher")?
                .player
                .clone(),
            None => matchup_lab::average_pitcher(
                &self
                    .pitchers()
                    .iter()
                    .map(|entry| &entry.player)
                    .collect::<Vec<_>>(),
            )?,
        };
        let batter = match batter {
            Some(index) => self
                .batters()
                .get(index)
                .context("Unknown batter")?
                .player
                .clone(),
            None => matchup_lab::average_batter(
                &self
                    .batters()
                    .iter()
                    .map(|entry| &entry.player)
                    .collect::<Vec<_>>(),
            )?,
        };
        let baseline = ScheduledGameSimulation::new(self.baseline().clone())?;
        let trial = ScheduledGameSimulation::new(settings)?;
        let simulate = |simulation| {
            matchup_lab::simulate(
                &pitcher,
                &batter,
                simulation,
                self.0.reference,
                appearances,
                seed,
            )
        };
        let before = simulate(&baseline)?;
        let after = if baseline.settings() == trial.settings() {
            before.clone()
        } else {
            simulate(&trial)?
        };
        Ok(Comparison { before, after })
    }
}
