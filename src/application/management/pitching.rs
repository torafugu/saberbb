use crate::domain::{shared::player::Position, strategy::pitching_usage::PitcherRole};
use crate::repositories::{db::SqlDb, game_mode, pitcher_roles, registration};
use anyhow::Result;

pub(crate) struct Assignments {
    pub enabled: bool,
    pub team: Option<u16>,
    pub pitchers: Vec<(i64, String, Option<PitcherRole>)>,
}

pub(crate) fn load() -> Result<Assignments> {
    let mut data = Assignments {
        enabled: super::load_balance_settings()?.pitcher_roles,
        team: game_mode::load()?,
        pitchers: Vec::new(),
    };
    if let Some(team) = data.team {
        let players = crate::application::viewing::players(team)?;
        let conn = SqlDb::new()?.get_conn()?;
        let active = registration::active_ids(&conn, team, &players)?;
        let roles = pitcher_roles::read(&conn, team, team)?;
        for p in players {
            let id = p.info.id;
            if active.contains(&id) && p.defense_skills.position == Position::P {
                data.pitchers
                    .push((id, p.info.full_name(), roles.get(&id).copied()));
            }
        }
    }
    Ok(data)
}

pub(crate) fn assign(team: u16, id: i64, role: Option<PitcherRole>) -> Result<()> {
    let mut conn = SqlDb::new()?.get_conn()?;
    pitcher_roles::save(&mut conn, team, id, role)
}

pub(crate) fn enable(enabled: bool) -> Result<()> {
    let mut settings = super::load_balance_settings()?;
    settings.pitcher_roles = enabled;
    super::save_balance_settings(&settings)
}
