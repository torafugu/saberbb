use super::*;
use crate::domain::{
    development::{Career, Origin, Skill, draft_orders, position},
    random_provider::RandomProvider,
    shared::{
        player::{FielderType, Position},
        player_bio::PlayerBio,
    },
};
use crate::repositories::{db::DbClient, development};
use chrono::NaiveDate;

/// One positional pool per round. Players left undrafted do not enter the DB.
pub fn founding_draft(players: u16, mut progress: impl FnMut(u16)) -> Result<GenerationReport> {
    let mut conn = DbClient::new()?.get_conn()?;
    let db = &conn;
    ensure!(!db.query_row("SELECT EXISTS(SELECT 1 FROM running_skills) OR EXISTS(SELECT 1 FROM game WHERE actual_date IS NOT NULL)",[],|r|r.get::<_,bool>(0))?,"創設ドラフトは選手・試合結果のない新規リーグ専用です。");
    let teams = db
        .prepare("SELECT id FROM team ORDER BY id")?
        .query_map([], |r| r.get::<_, u16>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let n = teams.len();
    ensure!(n > 0, "Create teams before drafting");
    let total = usize::from(players);
    ensure!(
        total % n == 0 && (40..=99).contains(&(total / n)),
        "{n}球団の総人数を指定してください（{}〜{}人、{}の倍数）",
        40 * n,
        99 * n,
        n
    );
    let year: u16 = db.query_row("SELECT current_season FROM game_season", [], |r| r.get(0))?;
    let date = NaiveDate::from_ymd_opt(year.into(), 4, 1).context("Invalid founding season")?;
    let (first, last) = development::names(db, &I18nManager::global().lang_db())?;
    let mut selected = Vec::with_capacity(total);
    let repo = app_context().player_repository.clone();
    let mut factory = PlayerFactory::new(PlayerService { repo: repo.clone() });
    factory.load_player_probs()?;
    let mut rng = RealRng::new();
    use rand::seq::SliceRandom;
    let orders = draft_orders(n, total / n, |order| order.shuffle(&mut rand::rng()));
    for (round, order) in orders.iter().enumerate() {
        let pos = position(round);
        let kind = match pos {
            Position::P => FielderType::Pitcher,
            Position::C => FielderType::Catcher,
            p if p.is_middle_infielder() => FielderType::MiddleInfielder,
            p if p.is_corner_infielder() => FielderType::CornerInfielder,
            _ => FielderType::Outfielder,
        };
        let mut pool = Vec::new();
        for _ in 0..n + n.div_ceil(4) {
            let mut player = factory.generate_at(
                kind,
                pos,
                crate::domain::shared::player::FullName {
                    first: first[rng.gen_range(0, first.len() - 1)].clone(),
                    last: last[rng.gen_range(0, last.len() - 1)].clone(),
                },
            )?;
            let (origin, age) = match rng.gen_range(0, 2) {
                0 => (Origin::HighSchool, 18),
                1 => (Origin::University, 22),
                _ => (Origin::Corporate, rng.gen_range(23, 28) as u8),
            };
            let bio = PlayerBio::generate(age, date, &mut rng);
            let mut career = Career::new(
                origin,
                (date - bio.birth_date).num_days() as f64 / 365.2425,
                || rng.range_f64(0., 1.),
            );
            let traits = crate::domain::development::aptitude::Traits::new(rand::random());
            career.durability *= 0.9 + 0.2 * traits.resilience;
            // Preserve draft readiness while varying the remaining learnable gap.
            let adjustment = |s| career.deficit(s) - traits.bonus(s);
            player.info.bio = Some(bio);
            player.info.uniform_number = (round + 1) as u8;
            player.offense_skills.running.speed -= adjustment(Skill::Speed);
            let d = &mut player.defense_skills;
            for f in [
                d.catcher.as_mut().map(|c| &mut c.fielder_info),
                d.pitcher.as_mut().map(|p| &mut p.fielder_info),
                d.middle_infielder.as_mut(),
                d.corner_infielder.as_mut(),
                d.outfielder.as_mut(),
            ]
            .into_iter()
            .flatten()
            {
                f.running_speed -= adjustment(Skill::Speed);
                f.throw_speed -= adjustment(Skill::Throw);
                f.reaction += adjustment(Skill::Reaction);
            }
            let score = if let Some(p) = player
                .defense_skills
                .pitcher
                .as_mut()
                .filter(|_| pos == Position::P)
            {
                p.velocity -= adjustment(Skill::Velocity);
                p.control -= adjustment(Skill::Command);
                p.stamina -= adjustment(Skill::Stamina);
                p.velocity - 40.5 + p.control + 0.5 * p.stamina
            } else {
                let b = player
                    .offense_skills
                    .batter
                    .as_mut()
                    .context("Missing batter")?;
                b.batting_eye -= adjustment(Skill::Eye);
                b.bat_control -= adjustment(Skill::BatControl);
                b.swing_speed -= adjustment(Skill::Power);
                b.batting_eye
                    + b.bat_control
                    + 0.5 * b.swing_speed
                    + player.offense_skills.running.speed
            };
            career.individualize(traits, false);
            pool.push((
                score + (28 - age) as f64 * 0.12 + rng.range_f64(-0.4, 0.4),
                player,
                career,
                traits,
            ));
        }
        pool.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (pick, (_, player, career, traits)) in pool.into_iter().take(n).enumerate() {
            let overall = round * n + pick + 1;
            selected.push((teams[order[pick]], player, career, traits));
            progress((overall - 1) as u16);
        }
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(!tx.query_row("SELECT EXISTS(SELECT 1 FROM running_skills) OR EXISTS(SELECT 1 FROM game WHERE actual_date IS NOT NULL) OR (SELECT current_season FROM game_season) <> ?",[year],|r|r.get::<_,bool>(0))?, "League changed during the draft");
    let current = tx
        .prepare("SELECT id FROM team ORDER BY id")?
        .query_map([], |r| r.get::<_, u16>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(teams == current, "Teams changed during the draft");
    tx.execute_batch(development::SCHEMA)?;
    for (index, (team, player, career, traits)) in selected.into_iter().enumerate() {
        let id = repo.insert_in(&tx, team, &player, traits)?;
        development::save(&tx, id, year, career, Some(index + 1))?;
    }
    tx.commit()?;
    let managers = ManagerService {
        repo: SqlManagerRepository::new()?,
    }
    .generate_missing_managers(&I18nManager::global().lang_db(), &mut rng)?;
    progress(players);
    Ok(GenerationReport { players, managers })
}
