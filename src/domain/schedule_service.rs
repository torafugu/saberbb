use super::shared::game::{GameSchedule, GameType};
use crate::repositories::schedule_repository::ScheduleRepository;
use crate::t;
use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Duration, NaiveDate};
use std::collections::VecDeque;

pub struct ScheduleService<R: ScheduleRepository> {
    pub repo: R,
}

impl<R: ScheduleRepository> ScheduleService<R> {
    pub const DEFAULT_NUMBER_OF_GAMES: u16 = 140;
    pub const DEFAULT_MAX_INNING: u8 = 12;
    pub const DEFAULT_BASE_FOUR_SEAM_SPEED: f64 = 40.833;

    pub fn schedule_season(&mut self) -> Result<()> {
        // 1. load the scheduled game season
        let game_season = self
            .repo
            .load_game_season()
            .context(t!("error", "function" => "load_game_season"))?;

        // The stored start date is a month/day template. Reusing its year
        // interleaves workload and injury histories across different seasons.
        let season = game_season
            .season
            .checked_add(1)
            .context("season overflow")?;
        let opening = season_opening(game_season.start_date, season)?;

        // 2. load all leagues to schedule
        let leagues = self
            .repo
            .load_all_leagues()
            .context(t!("error", "function" => "load_all_leagues"))?;

        let parks = self.repo.home_stadiums()?;
        for league in leagues {
            ensure!(
                league.teams.len() >= 2,
                "League {} must have at least 2 teams to schedule games",
                league.id
            );

            let mut dequed_teams = VecDeque::from(league.teams.clone());
            let mut current_date = opening;
            let teams = dequed_teams.len() as u16;
            let odd = teams % 2 == 1;
            let mut game_schedules = Vec::new();
            let number_of_games = league
                .number_of_games
                .unwrap_or(Self::DEFAULT_NUMBER_OF_GAMES);
            let max_inning = league.max_inning.unwrap_or(Self::DEFAULT_MAX_INNING);
            let base_four_seam_speed = league
                .base_four_seam_speed
                .unwrap_or(Self::DEFAULT_BASE_FOUR_SEAM_SPEED);

            // An odd league needs complete rotations so every team gets the same
            // number of byes. The first slot sits out instead of playing the middle.
            let series = number_of_games.div_ceil(3);
            let rounds = if odd {
                series.div_ceil(teams - 1) * teams
            } else {
                series
            };
            for round_seq in 1..=rounds {
                current_date = next_playable_date(current_date);
                let mut temp_teams = dequed_teams.clone();
                let mut pairings = Vec::new();
                let fixed = temp_teams.pop_front().context("empty team queue")?;
                let n = temp_teams.len();
                if !odd {
                    pairings.push((fixed, temp_teams[n / 2].clone()));
                }
                for i in 0..(n / 2) {
                    pairings.push((temp_teams[i].clone(), temp_teams[n - 1 - i].clone()));
                }

                // Set three-game series
                for day_offset in 0..3 {
                    let game_date = current_date + Duration::days(day_offset as i64);

                    for (t_a, t_b) in &pairings {
                        // roll over home and away by the round_count
                        let (home, away) = if round_seq % 2 == 0 {
                            (t_a, t_b)
                        } else {
                            (t_b, t_a)
                        };

                        game_schedules.push(GameSchedule {
                            id: 0, // Dummy
                            season,
                            round_seq,
                            seq: day_offset + 1,
                            planned_date: game_date,
                            home_team: home.clone(),
                            away_team: away.clone(),
                            stadium: parks
                                .get(&home.id)
                                .with_context(|| {
                                    format!("Missing home stadium for team {}", home.id)
                                })?
                                .clone(),
                            game_type: GameType::Regular,
                            max_inning,
                            base_four_seam_speed,
                        });
                    }
                }

                // Change to 3 days after. (Move to the next card.)
                current_date += Duration::days(3);

                // Rotate the bye as well for odd team counts.
                let last = dequed_teams
                    .pop_back()
                    .context("league team queue unexpectedly empty during rotation")?;
                dequed_teams.insert(if odd { 0 } else { 1 }, last);
            }

            self.repo
                .save_game_schedules(game_schedules)
                .context(t!("error", "function" => "save_scheduled_game_rounds"))?;
        }
        self.repo
            .update_scheduled_season()
            .context(t!("error", "function" => "update_scheduled_season"))?;

        Ok(())
    }
}

fn season_opening(template: NaiveDate, season: u16) -> Result<NaiveDate> {
    let year = i32::from(season);
    template
        .with_year(year)
        .or_else(|| NaiveDate::from_ymd_opt(year, 2, 28))
        .context("invalid season start")
}

pub(crate) fn next_playable_date(mut current_date: NaiveDate) -> NaiveDate {
    // Skip to Tuesday if Monday
    if current_date.weekday().number_from_monday() == 1 {
        current_date += Duration::days(1);
    }
    // TODO: Skip if Special Day
    current_date
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shared::team::League;
    use crate::domain::test_support::{FakeScheduleRepository as RecordingRepo, league};

    fn team_game_count(schedules: &[GameSchedule], team_id: u16) -> usize {
        schedules
            .iter()
            .filter(|schedule| schedule.home_team.id == team_id || schedule.away_team.id == team_id)
            .count()
    }

    #[test]
    fn odd_leagues_rotate_byes_and_balance_home_and_away() {
        for n in [5, 7, 9] {
            let mut league = league(1, 1);
            league.teams = (1..=n)
                .map(crate::domain::test_support::minimal_team)
                .collect();
            let mut service = ScheduleService {
                repo: RecordingRepo::new(vec![league]),
            };
            service.schedule_season().unwrap();
            let games = &service.repo.saved_batches[0];
            let mut played = std::collections::HashSet::new();
            for g in games {
                assert_eq!(g.stadium.id, g.home_team.id);
                for id in [g.home_team.id, g.away_team.id] {
                    assert!(played.insert((g.planned_date, id)));
                }
            }
            for id in 1..=n {
                assert_eq!(team_game_count(games, id), 144);
                assert_eq!(games.iter().filter(|g| g.home_team.id == id).count(), 72);
            }
        }
    }

    #[test]
    fn schedule_season_loads_game_season_and_leagues() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };

        let result = service.schedule_season();

        assert!(result.is_ok());
        assert_eq!(service.repo.load_game_season_calls.get(), 1);
        assert_eq!(service.repo.load_all_leagues_calls.get(), 1);
        assert_eq!(service.repo.saved_batches.len(), 1);
        assert_eq!(service.repo.update_calls.get(), 1);
    }

    #[test]
    fn schedule_season_saves_regular_games_for_loaded_season() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };

        service.schedule_season().unwrap();

        let schedules = &service.repo.saved_batches[0];
        assert!(!schedules.is_empty());
        for schedule in schedules {
            assert_eq!(schedule.id, 0);
            assert_eq!(schedule.season, 2027); // 2026 + 1
            assert_eq!(schedule.planned_date.year(), i32::from(schedule.season));
            assert!(matches!(schedule.game_type, GameType::Regular));
        }
    }

    #[test]
    fn schedule_season_reaches_required_games_per_team() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };

        service.schedule_season().unwrap();

        let schedules = &service.repo.saved_batches[0];
        let default_number_of_games = ScheduleService::<RecordingRepo>::DEFAULT_NUMBER_OF_GAMES;
        for team_id in 1..=6 {
            let count = team_game_count(schedules, team_id);
            assert!(count >= default_number_of_games as usize);
            assert!(count <= default_number_of_games as usize + 2);
        }
    }

    #[test]
    fn schedule_season_uses_league_number_of_games() {
        let mut league = league(1, 1);
        league.number_of_games = Some(12);
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league]),
        };

        service.schedule_season().unwrap();

        let schedules = &service.repo.saved_batches[0];
        for team_id in 1..=6 {
            let count = team_game_count(schedules, team_id);
            assert!(count >= 12);
            assert!(count <= 14);
        }
    }

    #[test]
    fn schedule_season_uses_league_max_inning() {
        let mut league = league(1, 1);
        league.max_inning = Some(7);
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league]),
        };

        service.schedule_season().unwrap();

        assert!(
            service.repo.saved_batches[0]
                .iter()
                .all(|schedule| schedule.max_inning == 7)
        );
    }

    #[test]
    fn schedule_season_uses_league_base_four_seam_speed() {
        let mut league = league(1, 1);
        league.base_four_seam_speed = Some(42.0);
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league]),
        };

        service.schedule_season().unwrap();

        assert!(
            service.repo.saved_batches[0]
                .iter()
                .all(|schedule| schedule.base_four_seam_speed == 42.0)
        );
    }

    #[test]
    fn schedule_season_generates_three_game_series() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };

        service.schedule_season().unwrap();

        let first_round: Vec<_> = service.repo.saved_batches[0]
            .iter()
            .filter(|schedule| schedule.round_seq == 1)
            .collect();
        assert_eq!(first_round.len(), 9);
        assert_eq!(
            first_round
                .iter()
                .map(|schedule| schedule.seq)
                .collect::<Vec<_>>(),
            vec![1, 1, 1, 2, 2, 2, 3, 3, 3]
        );
    }

    #[test]
    fn repeated_seasons_use_their_own_calendar() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };
        service.repo.game_season.start_date = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
        for year in 2026..=2030 {
            service.repo.game_season.season = year - 1;
            service.schedule_season().unwrap();
            let opening = service.repo.saved_batches.last().unwrap()[0].planned_date;
            let day = if year == 2028 { 29 } else { 28 };
            assert_eq!(
                opening,
                next_playable_date(NaiveDate::from_ymd_opt(year.into(), 2, day).unwrap())
            );
        }
    }

    #[test]
    fn schedule_season_skips_monday_start_date() {
        let mut repo = RecordingRepo::new(vec![league(1, 1)]);
        repo.game_season.start_date = NaiveDate::from_ymd_opt(2026, 4, 5).unwrap();
        let mut service = ScheduleService { repo };

        service.schedule_season().unwrap();

        assert_eq!(
            service.repo.saved_batches[0][0].planned_date,
            NaiveDate::from_ymd_opt(2027, 4, 6).unwrap()
        );
    }

    #[test]
    fn schedule_season_saves_once_for_each_league() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1), league(2, 101)]),
        };

        service.schedule_season().unwrap();

        assert_eq!(service.repo.saved_batches.len(), 2);
        assert!(
            service.repo.saved_batches[0]
                .iter()
                .all(|schedule| schedule.home_team.id < 100 && schedule.away_team.id < 100)
        );
        assert!(
            service.repo.saved_batches[1]
                .iter()
                .all(|schedule| schedule.home_team.id >= 100 && schedule.away_team.id >= 100)
        );
    }

    #[test]
    fn schedule_season_updates_scheduled_season_after_saving() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![league(1, 1)]),
        };

        service.schedule_season().unwrap();

        assert_eq!(
            *service.repo.call_log.borrow(),
            vec![
                "load_game_season",
                "load_all_leagues",
                "save_game_schedules",
                "update_scheduled_season"
            ]
        );
    }

    #[test]
    fn schedule_season_returns_error_when_load_game_season_fails() {
        let mut repo = RecordingRepo::new(vec![league(1, 1)]);
        repo.load_game_season_error = true;
        let mut service = ScheduleService { repo };

        let result = service.schedule_season();

        assert!(result.is_err());
        assert_eq!(service.repo.load_game_season_calls.get(), 1);
        assert_eq!(service.repo.load_all_leagues_calls.get(), 0);
        assert!(service.repo.saved_batches.is_empty());
        assert_eq!(service.repo.update_calls.get(), 0);
    }

    #[test]
    fn schedule_season_returns_error_when_load_all_leagues_fails() {
        let mut repo = RecordingRepo::new(vec![league(1, 1)]);
        repo.load_all_leagues_error = true;
        let mut service = ScheduleService { repo };

        let result = service.schedule_season();

        assert!(result.is_err());
        assert_eq!(service.repo.load_game_season_calls.get(), 1);
        assert_eq!(service.repo.load_all_leagues_calls.get(), 1);
        assert!(service.repo.saved_batches.is_empty());
        assert_eq!(service.repo.update_calls.get(), 0);
    }

    #[test]
    fn schedule_season_returns_error_when_save_game_schedules_fails() {
        let mut repo = RecordingRepo::new(vec![league(1, 1), league(2, 101)]);
        repo.save_error_at = Some(1);
        let mut service = ScheduleService { repo };

        let result = service.schedule_season();

        assert!(result.is_err());
        assert_eq!(service.repo.saved_batches.len(), 1);
        assert_eq!(service.repo.update_calls.get(), 0);
    }

    #[test]
    fn schedule_season_returns_error_when_update_scheduled_season_fails() {
        let mut repo = RecordingRepo::new(vec![league(1, 1)]);
        repo.update_error = true;
        let mut service = ScheduleService { repo };

        let result = service.schedule_season();

        assert!(result.is_err());
        assert_eq!(service.repo.saved_batches.len(), 1);
        assert_eq!(service.repo.update_calls.get(), 1);
    }

    #[test]
    fn schedule_season_with_no_leagues_only_updates_scheduled_season() {
        let mut service = ScheduleService {
            repo: RecordingRepo::new(Vec::new()),
        };

        let result = service.schedule_season();

        assert!(result.is_ok());
        assert!(service.repo.saved_batches.is_empty());
        assert_eq!(service.repo.update_calls.get(), 1);
    }

    #[test]
    #[should_panic]
    fn schedule_season_panics_for_empty_league() {
        let empty_league = League {
            id: 1,
            name: "Empty".into(),
            teams: Vec::new(),
            number_of_games: Some(ScheduleService::<RecordingRepo>::DEFAULT_NUMBER_OF_GAMES),
            max_inning: None,
            base_four_seam_speed: None,
        };
        let mut service = ScheduleService {
            repo: RecordingRepo::new(vec![empty_league]),
        };

        service.schedule_season().unwrap();
    }

    #[test]
    fn next_playable_date_keeps_non_monday_date() {
        assert_eq!(
            next_playable_date(NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()),
            NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()
        );
        assert_eq!(
            next_playable_date(NaiveDate::from_ymd_opt(2026, 4, 12).unwrap()),
            NaiveDate::from_ymd_opt(2026, 4, 12).unwrap()
        );
    }

    #[test]
    fn next_playable_date_moves_monday_to_tuesday() {
        assert_eq!(
            next_playable_date(NaiveDate::from_ymd_opt(2026, 4, 6).unwrap()),
            NaiveDate::from_ymd_opt(2026, 4, 7).unwrap()
        );
    }
}
