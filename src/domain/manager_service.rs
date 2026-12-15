use crate::domain::strategy::bullpen::Policy;
use crate::domain::random_provider::RandomProvider;
use crate::domain::shared::batting_personnel::ManagerBattingPolicy;
use crate::domain::strategy::position_player_usage::ManagerLineupStrategy;
use crate::repositories::manager_repository::ManagerRepository;
use anyhow::Result;

pub struct ManagerService<R: ManagerRepository> {
    pub repo: R,
}

impl<R: ManagerRepository> ManagerService<R> {
    /// Fill vacancies only; the player generation count does not limit managers.
    pub fn generate_missing_managers(
        &mut self,
        language: &str,
        rng: &mut dyn RandomProvider,
    ) -> Result<usize> {
        use ManagerBattingPolicy::*;
        let policies = [LetBatterDecide, PutBallInPlay, SeekLineDrive, Situational];
        let lineup_strategies = ManagerLineupStrategy::ALL;
        let mut assigned = 0;
        for team_id in self.repo.unmanaged_team_ids()? {
            let name = self.repo.random_name(language)?;
            let policy = policies[rng.gen_range(0, policies.len() - 1)];
            let lineup_strategy = lineup_strategies[rng.gen_range(0, lineup_strategies.len() - 1)];
            let bullpen = match rng.gen_range(0, 4) {
                0 => Policy::WinNow,
                4 => Policy::Protect,
                _ => Policy::Balanced,
            };
            if self
                .repo
                .create_and_assign(team_id, &name, policy, lineup_strategy, bullpen)?
                .is_some()
            {
                assigned += 1;
            }
        }
        Ok(assigned)
    }
}
