use crate::domain::shared::player::{
    ArmSlot, BatterInfo, BatterType, CatcherCallingStyle, CatcherInfo, DefenseSkills, FielderInfo,
    FielderType, FullName, HitterTendency, PitchSkill, PitchType, PitcherCharacter, PitcherInfo,
    PitcherStyle, PlayerInfo, Position, RL, RunningSkills, ZoneAptitude,
};
use crate::error::AppError;
use crate::repositories::db::FromRow;
use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use validator::Validate;

impl ToSql for Position {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for Position {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<Position>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for FielderType {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for FielderType {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<FielderType>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for RL {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for RL {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<RL>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for ArmSlot {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for ArmSlot {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<ArmSlot>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl FromRow for FullName {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let full_name = FullName {
            first: row.get("first_name")?,
            last: row.get("last_name")?,
        };

        full_name.validate()?;

        Ok(full_name)
    }
}

impl ToSql for PitchType {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for PitchType {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<PitchType>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at ", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl FromSql for PitcherStyle {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<PitcherStyle>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for PitcherStyle {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for PitcherCharacter {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<PitcherCharacter>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for PitcherCharacter {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

pub(super) fn read_bio(row: &rusqlite::Row, prefix: &str) -> rusqlite::Result<crate::domain::shared::player_bio::PlayerBio> {
    use crate::domain::shared::player_bio::PlayerBio;
    Ok(PlayerBio {
        birth_date: row.get(format!("{prefix}birth_date").as_str())?,
        height_cm: row.get(format!("{prefix}height_cm").as_str())?,
        weight_kg: row.get(format!("{prefix}weight_kg").as_str())?,
        birthplace: row.get(format!("{prefix}birthplace").as_str())?,
    })
}

impl FromRow for PlayerInfo {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let mut player = PlayerInfo::new_min(
            row.get("id")?,
            row.get("first_name")?,
            row.get("last_name")?,
        );
        player.uniform_number = row.get("uniform_number")?;
        player.bio = Some(read_bio(row, "")?);
        player.throw_side = row.get("throw_side")?;
        player.batting_side = row.get("batting_side")?;

        if let Ok(index) = row.as_ref().column_index("base_recovery") {
            player.base_recovery = row.get(index)?;
        }
        player.validate()?;

        Ok(player)
    }
}

impl FromRow for DefenseSkills {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let defensive_skills = DefenseSkills {
            position: row.get("position")?,
            pitcher: None,
            catcher: None,
            middle_infielder: None,
            corner_infielder: None,
            outfielder: None,
        };

        defensive_skills.validate()?;

        Ok(defensive_skills)
    }
}

impl FromRow for FielderInfo {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let fielder_info = FielderInfo {
            fielder_type: row.get("fielder_type")?,
            throw_speed: row.get("throw_speed")?,
            running_speed: row.get("running_speed")?,
            reaction: row.get("reaction")?,
            prep_time: row.get("prep_time")?,
            catching: row.get("catching")?,
            reach_height: row.get("reach_height")?,
            reach_range: row.get("reach_range")?,
        };

        fielder_info.validate()?;

        Ok(fielder_info)
    }
}

impl ToSql for CatcherCallingStyle {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for CatcherCallingStyle {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()?
            .parse()
            .map_err(|_| rusqlite::types::FromSqlError::InvalidType)
    }
}

impl FromRow for CatcherInfo {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        Ok(Self {
            fielder_info: FielderInfo::from_row(row)?,
            calling_style: row.get("calling_style")?,
            pitch_blocking: match row.as_ref().column_index("pitch_blocking") {
                Ok(index) => row.get(index)?,
                Err(rusqlite::Error::InvalidColumnName(_)) => Self::standard_pitch_blocking(),
                Err(error) => return Err(error.into()),
            },
        })
    }
}

impl FromRow for PitcherInfo {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let pitcher_info = PitcherInfo {
            height: f64::from(row.get::<_, u16>("height_cm")?) / 100.0,
            extension: row.get("extension")?,
            throw_side: row.get("throw_side")?,
            arm_slot: row.get("arm_slot")?,
            pitcher_style: row.get("pitcher_style")?,
            pitcher_character: row.get("pitcher_character")?,
            velocity: row.get("velocity")?,
            spin_rate: row.get("spin_rate")?,
            control: row.get("control")?,
            stamina: row.get("stamina")?,
            injury_proneness: row.get("injury_proneness")?,
            clutch: row.get("clutch")?,
            hpp: row.get("hpp")?,
            platoon_splitting: row.get("platoon_splitting")?,
            delivery_motion_time: row.get("delivery_motion_time")?,
            set_position_stability: match row.get("set_position_stability") {
                Err(rusqlite::Error::InvalidColumnName(_)) => 0.0,
                value => value?,
            },
            consistency: row.get("consistency")?,
            pitch_skills: Vec::new(),
            fielder_info: FielderInfo::new_pitcher(),
        };

        pitcher_info.validate()?;

        Ok(pitcher_info)
    }
}

impl FromRow for PitchSkill {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let pitch_skill = PitchSkill {
            pitch_type: row.get("pitch_type")?,
            velocity: row.get("velocity")?,
            control: row.get("control")?,
            stamina: row.get("stamina")?,
            injury_proneness: row.get("injury_proneness")?,
            spin_rate: row.get("spin_rate")?,
            spin_angle: row.get("spin_angle")?,
            spin_efficiency: row.get("spin_efficiency")?,
            usage: row.get("usage")?,
        };

        pitch_skill.validate()?;

        Ok(pitch_skill)
    }
}

impl FromSql for HitterTendency {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<HitterTendency>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for HitterTendency {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for BatterType {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<BatterType>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for BatterType {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromSql for ZoneAptitude {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let gt = value.as_str()?;

        gt.parse::<ZoneAptitude>().map_err(|e| {
            eprintln!("{} {}: {:?}", "Parse error at", gt, e);
            rusqlite::types::FromSqlError::InvalidType
        })
    }
}

impl ToSql for ZoneAptitude {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_ref()))
    }
}

impl FromRow for BatterInfo {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let stored_timing = match row.get::<_, Option<f64>>("swing_timing") {
            Ok(value) => value,
            Err(rusqlite::Error::InvalidColumnName(_)) => None,
            Err(error) => return Err(error.into()),
        };
        let swing_timing = match stored_timing {
            Some(value) => value,
            None => BatterInfo::initial_swing_timing(row.get("player_id")?),
        };
        let batter_info = BatterInfo {
            batting_side: row.get("batting_side")?,
            batter_type: row.get("batter_type")?,
            zone_aptitude: row.get("zone_aptitude")?,
            hot_zone_scale: row.get("hot_zone_scale")?,
            batting_eye: row.get("batting_eye")?,
            swing_speed: row.get("swing_speed")?,
            swing_power: row.get("swing_power")?,
            attack_angle: row.get("attack_angle")?,
            bat_control: row.get("bat_control")?,
            swing_timing: Some(swing_timing),
            consistency: row.get("consistency")?,
        };

        batter_info.validate()?;

        Ok(batter_info)
    }
}

impl FromRow for RunningSkills {
    type Error = AppError;

    fn from_row(row: &rusqlite::Row) -> Result<Self, Self::Error> {
        let extra_base_tendency =
            if let Ok(index) = row.as_ref().column_index("extra_base_tendency") {
                row.get::<_, Option<String>>(index)?
                    .map(|raw| serde_json::from_value(serde_json::Value::String(raw)))
                    .transpose()
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            index,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?
                    .unwrap_or_default()
            } else {
                Default::default()
            };
        let running_skills = RunningSkills {
            extra_base_tendency,
            speed: row.get("speed")?,
            lead_distance: row.get("lead_distance")?,
            start_reaction: row.get("start_reaction")?,
        };

        running_skills.validate()?;

        Ok(running_skills)
    }
}

/// Shared name dictionary lookup for generated players and managers.
pub(crate) fn random_name(conn: &rusqlite::Connection, language: &str) -> Result<FullName, AppError> {
    let query = "SELECT fn.name AS first_name, ln.name AS last_name
                 FROM (
                     SELECT name FROM last_names WHERE country = ?1
                     LIMIT 1 OFFSET ABS(RANDOM()) % (SELECT COUNT(*) FROM last_names WHERE country = ?1)
                 ) AS ln CROSS JOIN (
                     SELECT name FROM first_names WHERE country = ?1 AND gender = 'M'
                     LIMIT 1 OFFSET ABS(RANDOM()) % (SELECT COUNT(*) FROM first_names WHERE country = ?1 AND gender = 'M')
                 ) AS fn";
    conn.query_row(query, [language], |row| Ok(FullName {
        first: row.get("first_name")?,
        last: row.get("last_name")?,
    })).map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => AppError::NotFound(format!("No names found for language: {language}")),
        other => AppError::Database(other),
    })
}
