use crate::domain::strategy::bullpen::Policy;
use crate::domain::{shared::player::Position, strategy::pitching_usage::PitcherRole};
use crate::repositories::{db::SqlDb, game_mode, pitcher_roles, registration};
use anyhow::Result;

pub(crate) struct Assignments {
    pub enabled: bool,
    pub policy: Policy,
    pub pitchers: Vec<(i64, String, Option<PitcherRole>)>,
}

pub(crate) fn enabled() -> Result<bool> {
    Ok(super::load_balance_settings()?.pitcher_roles)
}

pub(crate) fn load(team: u16) -> Result<Assignments> {
    anyhow::ensure!(game_mode::load()? == Some(team), "The managed team changed");
    let mut data = Assignments {
        policy: Policy::default(),
        enabled: enabled()?,
        pitchers: Vec::new(),
    };
    if data.enabled {
        let players = crate::application::viewing::players(team)?;
        let conn = SqlDb::new()?.get_conn()?;
        let manager = conn.query_row(
            "SELECT manager_id FROM team_manager WHERE team_id=?1",
            [team],
            |r| r.get(0),
        )?;
        data.policy = crate::repositories::bullpen::policy(&conn, team, manager)?;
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

pub(crate) fn set_policy(team: u16, policy: Policy) -> Result<()> {
    let mut conn = SqlDb::new()?.get_conn()?;
    crate::repositories::bullpen::save(&mut conn, team, policy)
}

pub(crate) fn enable(enabled: bool) -> Result<()> {
    let mut settings = super::load_balance_settings()?;
    settings.pitcher_roles = enabled;
    super::save_balance_settings(&settings)
}
