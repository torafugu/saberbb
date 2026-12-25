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
    let mut samples = Vec::new();
    let mut selected = Vec::with_capacity(total);
    let repo = app_context().player_repository.clone();
    let mut factory = PlayerFactory::new(PlayerService { repo: repo.clone() });
    factory.load_player_probs()?;
    let mut rng = RealRng::new();
    use rand::seq::SliceRandom;
    let orders = draft_orders(n, total / n, |order| order.shuffle(&mut rand::rng()));
    for (round, order) in orders.iter().enumerate() {
        let pos = position(round);
        let mut pool = Vec::new();
        for _ in 0..n + n.div_ceil(4) {
            pool.push(candidate(
                &mut factory,
                pos,
                (round + 1) as u8,
                date,
                &first,
                &last,
                &mut rng,
            )?);
        }
        pool.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (rank, (_, p, _, _)) in pool.iter().enumerate() {
            let f = p.fielder_at(pos)?;
            let mut values = serde_json::json!({
                "speed":p.offense_skills.running.speed,
                "throw_speed":f.throw_speed, "reaction":f.reaction
            });
            if pos == Position::P {
                let arm = p
                    .defense_skills
                    .pitcher
                    .as_ref()
                    .context("Missing pitcher")?;
                values["velocity"] = arm.velocity.into();
                values["control"] = arm.control.into();
                values["stamina"] = arm.stamina.into();
            } else if let Some(b) = &p.offense_skills.batter {
                values["swing_speed"] = b.swing_speed.into();
                values["batting_eye"] = b.batting_eye.into();
                values["bat_control"] = b.bat_control.into();
                values["swing_timing"] = b.swing_timing().into();
            }
            samples.push((rank < n, values.to_string()));
        }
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
    development::save_draft_sample(&tx, year, &samples)?;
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

use crate::domain::{development::aptitude::Traits, shared::player::Player};
use crate::repositories::player_repository::SqlPlayerRepository;

pub(super) fn candidate(
    factory: &mut PlayerFactory<SqlPlayerRepository>,
    pos: Position,
    number: u8,
    date: NaiveDate,
    first: &[String],
    last: &[String],
    rng: &mut RealRng,
) -> Result<(f64, Player, Career, Traits)> {
    let kind = match pos {
        Position::P => FielderType::Pitcher,
        Position::C => FielderType::Catcher,
        p if p.is_middle_infielder() => FielderType::MiddleInfielder,
        p if p.is_corner_infielder() => FielderType::CornerInfielder,
        _ => FielderType::Outfielder,
    };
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
    let bio = PlayerBio::generate(age, date, rng);
    let mut career = Career::new(
        origin,
        (date - bio.birth_date).num_days() as f64 / 365.2425,
        || rng.range_f64(0., 1.),
    );
    let traits = crate::domain::development::aptitude::Traits::new(rand::random());
    career.apply_traits(traits);
    let adjust = |s, value: &mut f64, fielding| {
        let cap = career.draft_ceiling(traits, s, *value, factory.draft_scale(s, fielding));
        *value = cap - s.direction() * career.deficit(s);
    };
    player.info.bio = Some(bio);
    player.info.uniform_number = number;
    adjust(
        Skill::Speed,
        &mut player.offense_skills.running.speed,
        false,
    );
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
        adjust(Skill::Speed, &mut f.running_speed, true);
        adjust(Skill::Throw, &mut f.throw_speed, true);
        adjust(Skill::Reaction, &mut f.reaction, true);
    }
    let score = if let Some(p) = player
        .defense_skills
        .pitcher
        .as_mut()
        .filter(|_| pos == Position::P)
    {
        adjust(Skill::Velocity, &mut p.velocity, false);
        adjust(Skill::Command, &mut p.control, false);
        adjust(Skill::Stamina, &mut p.stamina, false);
        p.velocity - 40.5 + p.control + 0.5 * p.stamina
    } else {
        let b = player
            .offense_skills
            .batter
            .as_mut()
            .context("Missing batter")?;
        adjust(Skill::Eye, &mut b.batting_eye, false);
        adjust(Skill::BatControl, &mut b.bat_control, false);
        if let Some(timing) = b.swing_timing.as_mut() {
            adjust(Skill::Timing, timing, false);
        }
        adjust(Skill::Power, &mut b.swing_speed, false);
        b.batting_eye + b.bat_control + 0.5 * b.swing_speed + player.offense_skills.running.speed
    };
    Ok((
        score + (28 - age) as f64 * 0.12 + rng.range_f64(-0.4, 0.4),
        player,
        career,
        traits,
    ))
}

/// Generate before the cursor write: the factory reads probabilities via its own pool.
pub(super) fn rollover(tx: &rusqlite::Transaction<'_>, year: u16) -> Result<()> {
    let exits = development::turnover::review(tx, year)?;
    if exits.is_empty() {
        return development::advance(tx, year);
    }
    let (first, last) = development::names(tx, &I18nManager::global().lang_db())?;
    let mut rng = RealRng::new();
    let repo = app_context().player_repository.clone();
    let mut factory = PlayerFactory::new(PlayerService { repo: repo.clone() });
    factory.load_player_probs()?;
    let date = NaiveDate::from_ymd_opt(i32::from(year) + 1, 4, 1).context("Invalid rookie year")?;
    // One pick per club per round, worst record first. Use separate pools
    // for exact positions so catcher and rotation coverage cannot be lost.
    let order = development::race::order(tx, year)?;
    let mut queues = std::collections::BTreeMap::<_, std::collections::VecDeque<_>>::new();
    let mut counts = std::collections::HashMap::<_, usize>::new();
    for (p, reason) in exits {
        *counts.entry(p.position).or_default() += 1;
        queues.entry(p.team).or_default().push_back((p, reason));
    }
    let mut arrivals = Vec::new();
    let mut pools = std::collections::HashMap::<_, Vec<_>>::new();
    while !queues.is_empty() {
        let before = arrivals.len();
        for team in &order {
            let Some(queue) = queues.get_mut(team) else {
                continue;
            };
            let (outgoing, reason) = queue.pop_front().unwrap();
            if queue.is_empty() {
                queues.remove(team);
            }
            let pos = outgoing.position;
            let pool = pools.entry(pos).or_default();
            if pool.is_empty() {
                let n = counts[&pos];
                for _ in 0..n + n.div_ceil(4) {
                    pool.push(candidate(
                        &mut factory,
                        pos,
                        0,
                        date,
                        &first,
                        &last,
                        &mut rng,
                    )?);
                }
                pool.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            let (_, mut player, career, traits) = pool.pop().unwrap();
            player.info.uniform_number = outgoing.number;
            arrivals.push((outgoing, reason, player, career, traits));
        }
        ensure!(arrivals.len() > before, "Vacancy outside the standings");
    }
    development::advance(tx, year)?;
    for (index, (outgoing, reason, player, career, traits)) in arrivals.into_iter().enumerate() {
        let id = repo.insert_in(tx, outgoing.team, &player, traits)?;
        development::save(tx, id, year + 1, career, Some(index + 1))?;
        development::turnover::replace(tx, year, outgoing, reason, id)?;
    }
    Ok(())
}
