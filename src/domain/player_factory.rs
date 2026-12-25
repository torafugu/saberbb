use super::player_service::PlayerService;
use super::shared::handedness;
use super::shared::player::{
    CatcherInfo, FielderInfo, FielderType, OffenseSkills, PitchSkill, PitchType, PitcherInfo,
    PitcherStyle, Player, Position, RL, RunningSkills,
};
use super::shared::prob::{
    BatterInfoProbs, CatcherInfoProbs, FielderInfoProbs, PitchSkillProbs, PitcherInfoProbs,
    PlayerInfoProbs, RunningSkillProbs,
};
use crate::domain::random_provider::{
    RandomProvider, RealRng, choose_item_if_exists, choose_item_weighted,
};
use crate::domain::shared::player::{BatterInfo, DefenseSkills, PlayerInfo};
use crate::domain::shared::prob::ItemWeighted;
use crate::domain::shared::team::Team;
use crate::domain::strategy::baserunning_strategy::ExtraBaseTendency;
use crate::error::AppError;
use crate::repositories::player_repository::PlayerRepository;
use anyhow::Result;
use std::collections::HashMap;
use tracing::info;

pub(crate) fn draft_distribution(p: super::shared::prob::NormalParam) -> (f64, f64) {
    // Match normal_random's independent folded normal skew term.
    let k = std::f64::consts::FRAC_2_PI;
    let folded = if p.std_dev > 0. {
        let z = p.mean.abs() / p.std_dev;
        // Player scales are centered or far from zero.
        if z > 6. { p.mean.abs() } else { p.std_dev * k.sqrt() }
    } else { p.mean.abs() };
    let variance = (p.mean*p.mean + p.std_dev*p.std_dev - folded*folded).max(0.);
    ((p.mean + p.skew*folded)*p.coefficient + p.offset,
     (p.std_dev.powi(2) + p.skew.powi(2)*variance).sqrt()*p.coefficient.abs())
}

pub struct PlayerFactory<R: PlayerRepository> {
    service: PlayerService<R>,
    rng: Box<dyn RandomProvider>,
    player_info_probs: PlayerInfoProbs,
    running_skill_probs: RunningSkillProbs,
    batter_info_probs: BatterInfoProbs,
    fielder_info_probs: FielderInfoProbs,
    catcher_info_probs: CatcherInfoProbs,
    pitcher_info_probs: PitcherInfoProbs,
    pitch_type_map: HashMap<PitcherStyle, Vec<ItemWeighted<PitchType>>>,
    pitch_skill_map: HashMap<PitchType, PitchSkillProbs>,
}
impl<R: PlayerRepository> PlayerFactory<R> {
    pub fn new(service: PlayerService<R>) -> Self {
        Self {
            service: service,
            rng: Box::new(RealRng::new()),
            player_info_probs: PlayerInfoProbs::default(),
            running_skill_probs: RunningSkillProbs::default(),
            batter_info_probs: BatterInfoProbs::default(),
            fielder_info_probs: FielderInfoProbs::default(),
            catcher_info_probs: CatcherInfoProbs::default(),
            pitcher_info_probs: PitcherInfoProbs::default(),
            pitch_type_map: HashMap::new(),
            pitch_skill_map: HashMap::new(),
        }
    }

    pub(crate) fn draft_scale(&self, skill: super::development::Skill, fielding: bool) -> (f64, f64) {
        use super::development::Skill::*;
        let p = match skill {
            Speed if fielding => self.fielder_info_probs.running_speed,
            Speed => self.running_skill_probs.speed,
            Throw => self.fielder_info_probs.throw_speed,
            Reaction => self.fielder_info_probs.reaction,
            Power => self.batter_info_probs.swing_speed,
            Eye => self.batter_info_probs.batting_eye,
            BatControl => self.batter_info_probs.bat_control,
            Timing => return (0., 1.),
            Velocity => self.pitcher_info_probs.velocity,
            Command => self.pitcher_info_probs.control,
            Stamina => self.pitcher_info_probs.stamina,
        };
        draft_distribution(p)
    }

    pub fn load_player_probs(&mut self) -> Result<(), AppError> {
        info!("load_player_probs() started");

        self.player_info_probs = self.service.load_player_info_probs()?;
        self.running_skill_probs = self.service.load_running_skill_probs()?;
        self.batter_info_probs = self.service.load_batter_info_probs()?;
        self.fielder_info_probs = self.service.load_fielder_info_probs()?;
        self.catcher_info_probs = self.service.load_catcher_info_probs()?;
        self.pitcher_info_probs = self.service.load_pitcher_info_prob()?;
        self.player_info_probs = self.service.load_player_info_probs()?;
        self.pitch_type_map = self.service.load_pitch_type_prob()?;
        self.pitch_skill_map = self.service.load_pitch_skill_probs()?;

        Ok(())
    }

    pub fn generate_and_save_player(&mut self) -> Result<()> {
        info!("generate_and_save_players() started");

        let player = self.generate_player()?;
        let team = self.assign_team(&player)?;

        self.service.save_player(team.id, &player)?;

        Ok(())
    }

    pub fn generate_player(&mut self) -> Result<Player> {
        let kind = *choose_item_weighted(self.rng.as_mut(), &self.fielder_info_probs.fielder_type)?;
        let position = self.assign_position(&kind)?;
        self.generate_at(kind, position, self.service.load_random_name()?)
    }

    pub(crate) fn generate_at(&mut self, fielder_type_1st: FielderType, primary_position: Position, name: super::shared::player::FullName) -> Result<Player> {
        let mut player_info = self.assign_player_info(name)?;
        player_info.throw_side = if handedness::right_throw_only(primary_position) {
            RL::Right
        } else {
            *choose_item_weighted(self.rng.as_mut(), &self.pitcher_info_probs.throw_side)?
        };
        player_info.batting_side = handedness::batting_side(self.rng.as_mut(), player_info.throw_side);

        let multiple_fielder_type_probs = self
            .service
            .load_multiple_fielder_type_prob(&fielder_type_1st)?;
        let mut fielder_types = if multiple_fielder_type_probs.is_empty() {
            Vec::new()
        } else {
            choose_item_if_exists(self.rng.as_mut(), &multiple_fielder_type_probs)?
        };
        fielder_types.push(fielder_type_1st);

        let mut defense_skills = DefenseSkills::new(primary_position);

        for fielder_type in fielder_types {
            let fielder_info = self.assign_fielder_info(&fielder_type)?;
            match fielder_type {
                FielderType::Outfielder => defense_skills.outfielder = Some(fielder_info),
                FielderType::MiddleInfielder => {
                    defense_skills.middle_infielder = Some(fielder_info)
                }
                FielderType::CornerInfielder => {
                    defense_skills.corner_infielder = Some(fielder_info)
                }
                FielderType::Pitcher => {
                    defense_skills.pitcher = Some(self.assign_pitcher_info(&fielder_info, &player_info)?)
                }
                FielderType::Catcher => {
                    defense_skills.catcher = Some(self.assign_catcher_info(&fielder_info)?)
                }
            }
        }

        let batter_info = if primary_position == Position::P {
            // TODO: Consider pitcher has second position
            None
        } else {
            Some(self.batter_with_side(player_info.batting_side)?)
        };

        let offense_skills = OffenseSkills {
            batter: batter_info,
            running: self.assign_running_skills()?,
        };

        Ok(Player {
            batting_character:Default::default(),
            info: player_info,
            offense_skills: offense_skills,
            defense_skills: defense_skills,
        })
    }

    pub fn default_fielder_info(fielder_type: FielderType) -> FielderInfo {
        FielderInfo {
            fielder_type,
            throw_speed: 40.0,
            running_speed: 7.0,
            reaction: 0.5,
            prep_time: 0.65,
            catching: 0.8,
            reach_height: 2.5,
            reach_range: 1.0,
        }
    }

    fn assign_player_info(&mut self, name: super::shared::player::FullName) -> Result<PlayerInfo, AppError> {


        // TODO: Consider uniqueness and ability for uniform number
        let age = self.rng.gamma(self.player_info_probs.age).round() as u8;
        let mut info = PlayerInfo::new_min(0, name.first, name.last);
        info.uniform_number = self.rng.gen_range(0, 100) as u8;
        info.base_recovery = self.rng.gen_range(90, 111) as f64 / 100.0;
        info.bio = Some(crate::domain::shared::player_bio::PlayerBio::generate(
            age, chrono::Local::now().date_naive(), self.rng.as_mut(),
        ));
        Ok(info)
    }

    pub fn assign_batter_info(&mut self) -> Result<BatterInfo, AppError> {
        let batting_side =
            choose_item_weighted(self.rng.as_mut(), &self.batter_info_probs.batting_side)?.clone();
        self.batter_with_side(batting_side)
    }

    fn batter_with_side(&mut self, batting_side: RL) -> Result<BatterInfo, AppError> {
        let batter_type =
            choose_item_weighted(self.rng.as_mut(), &self.batter_info_probs.batter_type)?.clone();
        let zone_aptitude =
            choose_item_weighted(self.rng.as_mut(), &self.batter_info_probs.zone_aptitude)?.clone();
        let hot_zone_scale = self.rng.normal(self.batter_info_probs.hot_zone_scale);
        let batting_eye = self.rng.normal(self.batter_info_probs.batting_eye);
        let swing_speed =
            compress_generated_swing_speed(self.rng.normal(self.batter_info_probs.swing_speed));
        let swing_power = self.rng.normal(self.batter_info_probs.swing_power);
        let attack_angle = self.rng.normal(self.batter_info_probs.attack_angle);
        let bat_control = self.rng.normal(self.batter_info_probs.bat_control);
        let consistency = self.rng.normal(self.batter_info_probs.consistency);
        let swing_timing = Some(BatterInfo::sample_swing_timing(self.rng.as_mut()));

        Ok(BatterInfo {
            batting_side: batting_side,
            batter_type: batter_type,
            zone_aptitude: zone_aptitude,
            hot_zone_scale: hot_zone_scale,
            batting_eye: batting_eye,
            swing_speed: swing_speed,
            swing_power: swing_power,
            attack_angle: attack_angle,
            bat_control,
            swing_timing,
            consistency,
        })
    }

    fn assign_running_skills(&mut self) -> Result<RunningSkills, AppError> {
        Ok(RunningSkills {
            speed: self.rng.normal(self.running_skill_probs.speed),
            lead_distance: self.rng.normal(self.running_skill_probs.lead_distance),
            start_reaction: self.rng.normal(self.running_skill_probs.start_reaction),
            // Weight balanced twice as heavily as either extreme.
            extra_base_tendency: match self.rng.gen_range(0, 3) {
                0 => ExtraBaseTendency::Conservative,
                3 => ExtraBaseTendency::Aggressive,
                _ => ExtraBaseTendency::Balanced,
            },
        })
    }

    fn assign_position(&mut self, fielder_type: &FielderType) -> Result<Position, AppError> {
        let mut items = Vec::new();
        match fielder_type {
            FielderType::Outfielder => {
                items.push(ItemWeighted {
                    name: Position::RF,
                    weight: 0.32,
                });
                items.push(ItemWeighted {
                    name: Position::CF,
                    weight: 0.32,
                });
                items.push(ItemWeighted {
                    name: Position::LF,
                    weight: 0.32,
                });
                items.push(ItemWeighted {
                    name: Position::DH,
                    weight: 0.04,
                });
                Ok(choose_item_weighted(self.rng.as_mut(), &items)?.clone())
            }
            FielderType::MiddleInfielder => {
                items.push(ItemWeighted {
                    name: Position::SS,
                    weight: 0.48,
                });
                items.push(ItemWeighted {
                    name: Position::SB,
                    weight: 0.52,
                });
                Ok(choose_item_weighted(self.rng.as_mut(), &items)?.clone())
            }
            FielderType::CornerInfielder => {
                items.push(ItemWeighted {
                    name: Position::FB,
                    weight: 0.5,
                });
                items.push(ItemWeighted {
                    name: Position::TB,
                    weight: 0.4,
                });
                items.push(ItemWeighted {
                    name: Position::DH,
                    weight: 0.1,
                });
                Ok(choose_item_weighted(self.rng.as_mut(), &items)?.clone())
            }
            FielderType::Pitcher => Ok(Position::P),
            FielderType::Catcher => Ok(Position::C),
        }
    }

    fn assign_fielder_info(&mut self, fielder_type: &FielderType) -> Result<FielderInfo> {
        Ok(FielderInfo {
            fielder_type: fielder_type.clone(),
            throw_speed: self.rng.normal(self.fielder_info_probs.throw_speed),
            running_speed: self.rng.normal(self.fielder_info_probs.running_speed),
            reaction: self.rng.normal(self.fielder_info_probs.reaction),
            prep_time: self.rng.normal(self.fielder_info_probs.prep_time),
            catching: self.rng.normal(self.fielder_info_probs.catching),
            reach_height: self.rng.normal(self.fielder_info_probs.reach_height),
            reach_range: 1.0,
        })
    }

    fn assign_catcher_info(&mut self, fielder_info: &FielderInfo) -> Result<CatcherInfo> {
        Ok(CatcherInfo {
            fielder_info: *fielder_info,
            calling_style: *choose_item_weighted(
                self.rng.as_mut(),
                &self.catcher_info_probs.calling_style,
            )?,
            pitch_blocking: (CatcherInfo::standard_pitch_blocking() + self.rng.normal_std(0.25))
                .clamp(0.0, 1.6),
        })
    }

    fn assign_pitcher_info(&mut self, fielder_info: &FielderInfo, profile: &PlayerInfo) -> Result<PitcherInfo> {
        let bio = profile.bio.as_ref().ok_or_else(|| AppError::InvalidInput("missing player biography".into()))?;
        let arm_slot =
            choose_item_weighted(self.rng.as_mut(), &self.pitcher_info_probs.arm_slot)?.clone();
        let pitcher_style =
            choose_item_weighted(self.rng.as_mut(), &self.pitcher_info_probs.pitcher_style)?
                .clone();
        let pitcher_character = *choose_item_weighted(
            self.rng.as_mut(),
            &self.pitcher_info_probs.pitcher_character,
        )?;
        let pitch_skills = self.assign_pitch_skill(&pitcher_style)?;

        Ok(PitcherInfo {
            height: f64::from(bio.height_cm) / 100.0,
            extension: self.rng.normal(self.pitcher_info_probs.extension),
            throw_side: profile.throw_side,
            arm_slot: arm_slot,
            pitcher_style: pitcher_style,
            pitcher_character,
            velocity: self.rng.normal(self.pitcher_info_probs.velocity),
            spin_rate: self.rng.normal(self.pitcher_info_probs.spin_rate),
            control: self.rng.normal(self.pitcher_info_probs.control),
            stamina: self.rng.normal(self.pitcher_info_probs.stamina),
            injury_proneness: self.rng.normal(self.pitcher_info_probs.injury_proneness),
            clutch: self.rng.normal(self.pitcher_info_probs.injury_proneness),
            hpp: self.rng.normal(self.pitcher_info_probs.hpp),
            platoon_splitting: self.rng.normal(self.pitcher_info_probs.platoon_splitting),
            delivery_motion_time: self
                .rng
                .normal(self.pitcher_info_probs.delivery_motion_time),
            consistency: self.rng.normal(self.pitcher_info_probs.consistency),
            set_position_stability: self.rng.normal_std(0.60).clamp(-2.0, 2.0),
            pitch_skills: pitch_skills,
            fielder_info: fielder_info.clone(),
        })
    }

    fn assign_pitch_skill(
        &mut self,
        pitcher_style: &PitcherStyle,
    ) -> Result<Vec<PitchSkill>, AppError> {
        let pitch_types = if let Some(pitch_type_all) = &self.pitch_type_map.get(&pitcher_style) {
            choose_item_if_exists(self.rng.as_mut(), &pitch_type_all)?
        } else {
            return Err(AppError::NotFound("pitch_types_all".to_string()));
        };

        let mut pitch_skills: Vec<PitchSkill> = Vec::new();

        for pitch_type in pitch_types {
            if let Some(pitch_skill_prob) = &self.pitch_skill_map.get(&pitch_type) {
                let pitch_skill = PitchSkill {
                    pitch_type: pitch_type,
                    velocity: self.rng.normal(pitch_skill_prob.velocity),
                    control: self.rng.normal(pitch_skill_prob.control),
                    stamina: self.rng.normal(pitch_skill_prob.stamina),
                    injury_proneness: self.rng.normal(pitch_skill_prob.injury_proneness),
                    spin_rate: self.rng.normal(pitch_skill_prob.spin_rate),
                    spin_angle: self
                        .rng
                        .normal(pitch_skill_prob.spin_angle)
                        .clamp(-180.0, 180.0),
                    spin_efficiency: bounded_spin_efficiency(
                        self.rng.normal(pitch_skill_prob.spin_efficiency),
                    )?,
                    usage: self.rng.normal(pitch_skill_prob.usage),
                };
                pitch_skills.push(pitch_skill);
            }
        }
        Ok(pitch_skills)
    }

    fn assign_team(&self, player: &Player) -> Result<Team, AppError> {
        self.service.next_team(player.defense_skills.position)
    }
}

/// Compress the upper tail of new batter samples in m/s.
/// The curve joins the original scale at 35.0 with a slope of one and
/// approaches 35.5 as the raw sample increases.
pub fn compress_generated_swing_speed(sample: f64) -> f64 {
    const START_MS: f64 = 35.0;
    const WIDTH_MS: f64 = 0.5;
    if sample > START_MS {
        START_MS + WIDTH_MS * ((sample - START_MS) / WIDTH_MS).tanh()
    } else {
        sample
    }
}

// Clamp finite normal samples at generation only; do not repair persisted skills.
fn bounded_spin_efficiency(sample: f64) -> Result<f64, AppError> {
    if !sample.is_finite() {
        return Err(AppError::InvalidInput(format!(
            "generated spin_efficiency must be finite, got {sample}"
        )));
    }
    Ok(sample.clamp(0.0, 1.0))
}

#[cfg(test)]
mod swing_speed_tests {
    use super::compress_generated_swing_speed;

    #[test]
    fn keeps_samples_at_or_below_the_compression_threshold() {
        for sample in [30.0, 34.5, 34.999, 35.0] {
            assert_eq!(compress_generated_swing_speed(sample), sample);
        }
        let step = 0.001;
        let right_slope = (compress_generated_swing_speed(35.0 + step) - 35.0) / step;
        assert!((right_slope - 1.0).abs() < 1e-5);
    }

    #[test]
    fn compresses_high_samples_while_preserving_order() {
        let mut previous = 35.0;
        for sample in [35.1, 35.5, 36.0, 36.55, 38.5] {
            let compressed = compress_generated_swing_speed(sample);
            assert!(compressed > previous);
            assert!(compressed < sample);
            assert!(compressed < 35.5);
            previous = compressed;
        }
    }
}

#[cfg(test)]
mod spin_efficiency_tests {
    use super::*;

    #[test]
    fn bounds_generated_efficiency_without_changing_valid_samples() {
        for (sample, expected) in [
            (-0.1, 0.0),
            (0.0, 0.0),
            (0.73, 0.73),
            (1.0, 1.0),
            (1.032204, 1.0),
        ] {
            assert_eq!(bounded_spin_efficiency(sample).unwrap(), expected);
        }
    }

    #[test]
    fn rejects_non_finite_generated_efficiency() {
        for sample in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(bounded_spin_efficiency(sample).is_err());
        }
    }
}
