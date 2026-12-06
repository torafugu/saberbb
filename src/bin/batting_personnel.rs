use anyhow::Result;
use clap::{Parser, Subcommand};
use saberbb::domain::shared::batting_personnel::{BatterCharacter, ManagerBattingPolicy};
use saberbb::domain::strategy::baserunning_strategy::{ExtraBaseTendency, HitAndRunPolicy, ManagerStealPolicy};
use saberbb::domain::strategy::pitching_strategy::pitchout::PitchoutPolicy;
use saberbb::domain::strategy::position_player_usage::ManagerLineupStrategy;
use saberbb::repositories::{db::SqlDb,batting_personnel_repository as repository};
#[derive(Parser)]
#[command(about="Persist batting personalities and independent managers in the configured app DB")]
struct Args {#[command(subcommand)] command:Command}
#[derive(Subcommand)]
enum Command {
    /// Add personnel tables without deleting or resetting data.
    Migrate,
    SetCharacter {#[arg(long)] player_id:i64,#[arg(long,value_parser=["balanced","contact_oriented","line_drive_oriented","adaptive"])] character:String},
    /// Set a player's risk tolerance for taking extra bases on an outfield hit.
    SetRunnerTendency {
        #[arg(long)]
        player_id: i64,
        #[arg(long, value_enum)]
        tendency: ExtraBaseTendency,
    },
    /// Create/update a manager; assigning to a team replaces its current manager, retaining both people.
    SetManager {
        #[arg(long)]
        id: i64,
        #[arg(long)]
        name: String,
        #[arg(long,value_parser=["let_batter_decide","put_ball_in_play","seek_line_drive","situational"])]
        policy: String,
        #[arg(long)]
        team_id: Option<u16>,
        #[arg(long, value_enum)]
        lineup_strategy: Option<ManagerLineupStrategy>,
        #[arg(long, value_enum)]
        steal_policy: Option<ManagerStealPolicy>,
        #[arg(long, value_enum)]
        pitchout_policy: Option<PitchoutPolicy>,
        #[arg(long, value_enum)]
        extra_base_policy: Option<ExtraBaseTendency>,
        #[arg(long, value_enum)]
        hit_and_run_policy: Option<HitAndRunPolicy>,
    },
}
fn main()->Result<()> {
    let args=Args::parse();let db=SqlDb::new()?;let mut conn=db.get_conn()?;
    match args.command {
        Command::Migrate=>repository::migrate(&conn)?,
        Command::SetCharacter {player_id,character}=>{
            let value:BatterCharacter=serde_json::from_value(serde_json::Value::String(character))?;
            repository::save_character(&conn,player_id,value)?;
        }
        Command::SetRunnerTendency {
            player_id,
            tendency,
        } => {
            repository::save_runner_tendency(&mut conn, player_id, tendency)?;
        }
        Command::SetManager {
            id,
            name,
            policy,
            team_id,
            lineup_strategy,
            steal_policy,
            pitchout_policy,
            extra_base_policy,
            hit_and_run_policy,
        } => {
            let batting_policy: ManagerBattingPolicy =
                serde_json::from_value(serde_json::Value::String(policy))?;
            repository::save_manager_settings(
                &mut conn,
                id,
                &name,
                batting_policy,
                team_id,
                lineup_strategy,
                steal_policy,
                pitchout_policy,
                extra_base_policy,
                hit_and_run_policy,
            )?;
        }
    }
    println!("{}",serde_json::json!({"status":"saved"}));Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_explicit_personnel_commands_and_rejects_unknown_policy() {
        assert!(Args::try_parse_from(["batting_personnel", "migrate"]).is_ok());
        assert!(
            Args::try_parse_from([
                "batting_personnel",
                "set-character",
                "--player-id",
                "2",
                "--character",
                "adaptive"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "batting_personnel",
                "set-manager",
                "--id",
                "9",
                "--name",
                "Manager",
                "--policy",
                "situational",
                "--team-id",
                "1"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "batting_personnel",
                "set-manager",
                "--id",
                "9",
                "--name",
                "Manager",
                "--policy",
                "situational",
                "--lineup-strategy",
                "condition_first",
                "--steal-policy",
                "aggressive",
                "--pitchout-policy",
                "balanced",
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "batting_personnel",
                "set-manager",
                "--id",
                "9",
                "--name",
                "Manager",
                "--policy",
                "unknown"
            ])
            .is_err()
        );
    }
}
