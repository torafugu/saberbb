use super::game_service::ScheduledGameSimulation;
use super::random_provider::RealRng;
use super::resolver::batting_resolver::SwingContactType;
use super::schedule_service::ScheduleService;
use super::seeded_diagnostic::derived_seed;
use super::shared::ball::OutboundResult;
use super::shared::batting_timing_or::SeasonBattingReference;
use super::shared::game::{BattingResult, GameSchedule, GameType};
use super::shared::game_state::{ActiveBatter, GameState, InningState};
use super::shared::player::{
    ArmSlot, BatterType, CatcherInfo, DefenseSkills, FielderInfo, FielderType, PitchSkill,
    PitchType, PitcherCharacter, PitcherStyle, Player, PlayerInfo, Position, RL, ZoneAptitude,
};
use super::shared::team::Team;
use crate::repositories::{
    game_repository::ReplayPregame, schedule_repository::SqlScheduleRepository,
};
use anyhow::{Context, Result, bail, ensure};
use strum::IntoEnumIterator;

pub(crate) const MAX_APPEARANCES: u32 = 20_000;
const APPEARANCES_PER_SERIES: u32 = 4;
const MAX_PITCHES_PER_APPEARANCE: usize = 256;
const BATTER_ID: i64 = 10;

pub(crate) fn average_batter(batters: &[&Player]) -> Result<Player> {
    let mut player =
        Player::from_player_info(PlayerInfo::new_min(BATTER_ID, String::new(), String::new()));
    let ratings = batters
        .iter()
        .map(|player| player.batter())
        .collect::<Result<Vec<_>, _>>()?;
    let mut average = *ratings.first().context("No batters are available")?;
    macro_rules! mean {
        ($field:ident) => {
            ratings.iter().map(|rating| rating.$field).sum::<f64>() / ratings.len() as f64
        };
    }
    average.batting_side = RL::Right;
    average.batter_type = BatterType::GameManager;
    average.zone_aptitude = ZoneAptitude::Balanced;
    average.hot_zone_scale = mean!(hot_zone_scale);
    average.batting_eye = mean!(batting_eye);
    average.swing_speed = mean!(swing_speed);
    average.swing_power = mean!(swing_power);
    average.attack_angle = mean!(attack_angle);
    average.bat_control = mean!(bat_control);
    average.swing_timing = Some(
        ratings
            .iter()
            .map(|rating| rating.swing_timing())
            .sum::<f64>()
            / ratings.len() as f64,
    );
    average.consistency = mean!(consistency);
    player.offense_skills.batter = Some(average);
    player.offense_skills.running.speed = batters
        .iter()
        .map(|player| player.runner().speed)
        .sum::<f64>()
        / batters.len() as f64;
    player.offense_skills.running.lead_distance = batters
        .iter()
        .map(|player| player.runner().lead_distance)
        .sum::<f64>()
        / batters.len() as f64;
    player.offense_skills.running.start_reaction = batters
        .iter()
        .map(|player| player.runner().start_reaction)
        .sum::<f64>()
        / batters.len() as f64;
    Ok(player)
}

pub(crate) fn average_pitcher(pitchers: &[&Player]) -> Result<Player> {
    let mut player =
        Player::from_player_info(PlayerInfo::new_min(11, String::new(), String::new()));
    let ratings = pitchers
        .iter()
        .map(|player| player.pitcher())
        .collect::<Result<Vec<_>, _>>()?;
    let mut average = ratings
        .first()
        .context("No pitchers are available")?
        .clone();
    macro_rules! mean {
        ($field:ident) => {
            ratings.iter().map(|rating| rating.$field).sum::<f64>() / ratings.len() as f64
        };
    }
    average.throw_side = RL::Right;
    average.arm_slot = ArmSlot::ThreeQuarter;
    average.pitcher_style = PitcherStyle::BalancedPitcher;
    average.pitcher_character = PitcherCharacter::Balanced;
    average.height = mean!(height);
    average.extension = mean!(extension);
    average.velocity = mean!(velocity);
    average.spin_rate = mean!(spin_rate);
    average.control = mean!(control);
    average.stamina = mean!(stamina);
    average.injury_proneness = mean!(injury_proneness);
    average.clutch = mean!(clutch);
    average.hpp = mean!(hpp);
    average.platoon_splitting = mean!(platoon_splitting);
    average.delivery_motion_time = mean!(delivery_motion_time);
    average.set_position_stability = mean!(set_position_stability);
    average.consistency = mean!(consistency);
    let distributions = ratings
        .iter()
        .map(|rating| rating.pitch_skill_distribution())
        .collect::<Vec<_>>();
    average.pitch_skills = PitchType::iter()
        .filter_map(|pitch_type| {
            let skills = ratings
                .iter()
                .filter_map(|rating| {
                    rating
                        .pitch_skills
                        .iter()
                        .find(|skill| skill.is(pitch_type))
                })
                .collect::<Vec<_>>();
            let count = skills.len();
            let mut average: PitchSkill = **skills.first()?;
            macro_rules! pitch_mean {
                ($field:ident) => {
                    skills.iter().map(|skill| skill.$field).sum::<f64>() / count as f64
                };
            }
            average.velocity = pitch_mean!(velocity);
            average.control = pitch_mean!(control);
            average.stamina = pitch_mean!(stamina);
            average.injury_proneness = pitch_mean!(injury_proneness);
            average.spin_rate = pitch_mean!(spin_rate);
            average.spin_angle = pitch_mean!(spin_angle);
            average.spin_efficiency = pitch_mean!(spin_efficiency);
            // The live model applies softmax to usage. Encode the roster mean of
            // those probabilities, with missing pitches contributing zero.
            let probability = distributions
                .iter()
                .flatten()
                .filter(|pitch| pitch.name.is(pitch_type))
                .map(|pitch| pitch.weight)
                .sum::<f64>()
                / ratings.len() as f64;
            average.usage = probability.max(f64::MIN_POSITIVE).ln();
            Some(average)
        })
        .collect();
    player.defense_skills = DefenseSkills::new(Position::P);
    player.defense_skills.pitcher = Some(average);
    Ok(player)
}

fn standard_fielder(fielder_type: FielderType) -> FielderInfo {
    FielderInfo {
        fielder_type,
        throw_speed: 35.0,
        running_speed: 7.0,
        reaction: 0.4,
        prep_time: 0.6,
        catching: 0.8,
        reach_height: 2.5,
        reach_range: 0.0,
    }
}

fn matchup_schedule(pitcher: &Player, batter: &Player) -> Result<GameSchedule> {
    let mut pitcher_info = pitcher.pitcher()?;
    ensure!(
        !pitcher_info.pitch_skills.is_empty(),
        "The selected pitcher has no pitches"
    );
    pitcher_info.fielder_info = standard_fielder(FielderType::Pitcher);
    let make_team = |id: u16| {
        let mut team = Team::min(id, "Laboratory");
        for (index, position) in Position::ALL.into_iter().enumerate() {
            let player_id = (i64::from(id) - 1) * 10 + index as i64 + 1;
            let mut player = Player::from_player_info(PlayerInfo::new_min(
                player_id,
                String::new(),
                String::new(),
            ));
            player.batting_character = batter.batting_character;
            player.offense_skills = batter.offense_skills.clone();
            player.defense_skills = DefenseSkills::new(position);
            let defense = &mut player.defense_skills;
            match position {
                Position::P => defense.pitcher = Some(pitcher_info.clone()),
                Position::C => {
                    defense.catcher = Some(CatcherInfo::from_fielder_info(standard_fielder(
                        FielderType::Catcher,
                    )))
                }
                Position::FB | Position::TB => {
                    defense.corner_infielder = Some(standard_fielder(FielderType::CornerInfielder))
                }
                Position::SB | Position::SS => {
                    defense.middle_infielder = Some(standard_fielder(FielderType::MiddleInfielder))
                }
                Position::LF | Position::CF | Position::RF => {
                    defense.outfielder = Some(standard_fielder(FielderType::Outfielder))
                }
                Position::DH | Position::PH | Position::PR => {}
            }
            team.players.push(player);
        }
        team
    };
    Ok(GameSchedule {
        id: 0,
        season: 0,
        round_seq: 0,
        seq: 0,
        planned_date: chrono::NaiveDate::default(),
        away_team: make_team(1),
        home_team: make_team(2),
        game_type: GameType::Exhibition,
        stadium: Default::default(),
        max_inning: 9,
        base_four_seam_speed:
            ScheduleService::<SqlScheduleRepository>::DEFAULT_BASE_FOUR_SEAM_SPEED,
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MatchupStats {
    pub appearances: u32,
    pub singles: u32,
    pub doubles: u32,
    pub triples: u32,
    pub home_runs: u32,
    pub walks: u32,
    pub hit_by_pitch: u32,
    pub strikeouts: u32,
    pub pitches: u32,
    pub swings: u32,
    pub misses: u32,
    pub fair_balls: u32,
    pub exit_speed_sum: f64,
    pub launch_angle_sum: f64,
}

impl MatchupStats {
    pub(crate) fn at_bats(&self) -> u32 {
        self.appearances - self.walks - self.hit_by_pitch
    }

    pub(crate) fn hits(&self) -> u32 {
        self.singles + self.doubles + self.triples + self.home_runs
    }

    pub(crate) fn total_bases(&self) -> u32 {
        self.singles + 2 * self.doubles + 3 * self.triples + 4 * self.home_runs
    }

    fn record_appearance(&mut self, state: &GameState) -> Result<()> {
        let log = &state.game_result.player_battings;
        let terminal = log
            .last()
            .context("The completed plate appearance has no result")?;
        use BattingResult::*;
        match terminal.result {
            Single => self.singles += 1,
            Double => self.doubles += 1,
            Triple => self.triples += 1,
            HomeRun => self.home_runs += 1,
            Walk => self.walks += 1,
            HitByPitch => self.hit_by_pitch += 1,
            Strikeout => self.strikeouts += 1,
            Out | ReachedOnError | FieldersChoice | DoublePlay => {}
            result => bail!("Unexpected terminal batting result: {result:?}"),
        }
        self.appearances += 1;
        self.pitches += state.game_result.player_pitchings.len() as u32;
        for pitch in log {
            self.swings += u32::from(pitch.adjusted_contact_type != SwingContactType::Take);
            self.misses += u32::from(pitch.adjusted_contact_type == SwingContactType::SwungAndMiss);
        }
        if terminal.result != Strikeout
            && terminal.ball.launch_speed > 0.0
            && terminal.ball.outbound_result != OutboundResult::Foul
        {
            self.fair_balls += 1;
            self.exit_speed_sum += terminal.ball.launch_speed;
            self.launch_angle_sum += terminal.ball.launch_angle;
        }
        Ok(())
    }
}

pub(crate) fn simulate(
    pitcher: &Player,
    batter: &Player,
    simulation: &ScheduledGameSimulation,
    reference: Option<SeasonBattingReference>,
    appearances: u32,
    seed: u64,
) -> Result<MatchupStats> {
    ensure!(
        (1..=MAX_APPEARANCES).contains(&appearances),
        "Invalid plate appearance count"
    );
    let mut schedule = matchup_schedule(pitcher, batter)?;
    let adjusted_batter = simulation.live_batter_abilities(
        batter.batter()?,
        &ReplayPregame {
            batting_timing_or_reference: reference,
            ..Default::default()
        },
    );
    // The selected batter always occupies the DH slot of the away lineup.
    let dh = schedule
        .away_team
        .players
        .iter_mut()
        .find(|player| player.defense_skills.position == Position::DH)
        .context("Missing laboratory batter")?;
    dh.offense_skills.batter = Some(adjusted_batter);
    let active = ActiveBatter::new(dh.info.id, adjusted_batter, dh.runner());

    simulation.with_matchup_environment(|| {
        let mut stats = MatchupStats::default();
        for first in (0..appearances).step_by(APPEARANCES_PER_SERIES as usize) {
            let rng = Box::new(RealRng::from_seed(derived_seed(seed, first)));
            let mut state = GameState::new(rng, schedule.clone())?;
            simulation.configure_matchup(&mut state, reference);
            state.advance_half_inning()?;
            for _ in first..(first + APPEARANCES_PER_SERIES).min(appearances) {
                // Preserve this series' pitch history while holding the game situation fixed.
                state.away_total_point = 0;
                state.inning_state = InningState::new();
                state.inning_state.active_batter = Some(active.clone());
                for _ in 0..MAX_PITCHES_PER_APPEARANCE {
                    state.process_count()?;
                    if state.inning_state.active_batter.is_none() {
                        break;
                    }
                }
                ensure!(
                    state.inning_state.active_batter.is_none(),
                    "Plate appearance exceeded the pitch limit"
                );
                stats.record_appearance(&state)?;
                state.game_result.player_pitchings.clear();
                state.game_result.player_battings.clear();
            }
        }
        Ok(stats)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SimulationConfig;
    use crate::domain::test_support;

    #[test]
    fn identical_arms_reproduce_each_other_and_finish_the_requested_appearances() {
        let batter = test_support::player(11, Position::DH, None);
        let mut pitcher = test_support::player(12, Position::P, None);
        let pitching = pitcher.defense_skills.pitcher.as_mut().unwrap();
        // The live pitch resolver expects velocity and spin multipliers per pitch type.
        for skill in &mut pitching.pitch_skills {
            skill.velocity = if skill.is(PitchType::FourSeamFastball) {
                1.0
            } else {
                0.87
            };
            skill.spin_rate = 1.0;
        }
        let pitcher = average_pitcher(&[&pitcher]).unwrap();
        let batter = average_batter(&[&batter]).unwrap();
        let baseline = ScheduledGameSimulation::new(SimulationConfig::default()).unwrap();
        let simulate_with =
            |simulation| simulate(&pitcher, &batter, simulation, None, 37, 1234).unwrap();

        let before = simulate_with(&baseline);
        assert_eq!(before, simulate_with(&baseline));
        assert_eq!(before.appearances, 37);
        assert!(before.pitches >= before.appearances);
        assert!(before.swings >= before.misses);
        assert!(before.at_bats() >= before.hits());
        assert!(before.fair_balls > 0);

        let changed = ScheduledGameSimulation::new(SimulationConfig {
            swing_speed_cap_ms: Some(8.0),
            ..SimulationConfig::default()
        })
        .unwrap();
        assert_ne!(before, simulate_with(&changed));
    }
}
