use crate::{
    application::viewing,
    domain::{shared::player::Player, strategy::manager_office::GamePlan},
    repositories::{
        db::SqlDb,
        game_mode, manager_office,
        registration::moves::{self, Board},
    },
};
use anyhow::{Result, ensure};

pub(crate) use manager_office::Change;

pub(crate) struct Office {
    pub players: Vec<Player>,
    pub board: Board,
    pub plan: GamePlan,
}

pub(crate) fn load(team: u16) -> Result<Office> {
    let players = viewing::players(team)?;
    let conn = SqlDb::new()?.get_conn()?;
    let tx = conn.unchecked_transaction()?;
    ensure!(
        game_mode::read(&tx)? == Some(team),
        "The managed team changed. Reload the office."
    );
    let board = moves::board(&tx, team, &players)?;
    let plan = manager_office::load(&tx, team)?.unwrap_or_default();
    tx.commit()?;
    Ok(Office {
        players,
        board,
        plan,
    })
}

pub(crate) fn save(team: u16, change: Change) -> Result<()> {
    let players = viewing::players(team)?;
    let mut conn = SqlDb::new()?.get_conn()?;
    manager_office::save(&mut conn, team, &players, &change)
}
