pub(crate) mod automatic;
pub(crate) mod farm;
use super::shared::player::{Player, Position};
use super::strategy::{
    pitcher_evaluation::{PitcherAttributeRating, PitcherAttributeWeights},
    position_player_usage::replacement_score,
};
use std::collections::HashSet;

const QUOTAS: [usize; 4] = [14, 3, 8, 6];
pub(crate) const LIMIT: usize = 31;

fn group(position: Position) -> usize {
    match position {
        Position::P => 0,
        Position::C => 1,
        p if p.is_outfielder() => 3,
        _ => 2,
    }
}

fn ability(player: &Player) -> f64 {
    let position = player.defense_skills.position;
    if position != Position::P {
        return replacement_score(player, position, 0.0);
    }
    player
        .defense_skills
        .pitcher
        .as_ref()
        .and_then(|pitcher| PitcherAttributeRating::measure(pitcher, 40.833))
        .map_or(f64::NEG_INFINITY, |r| {
            PitcherAttributeWeights::default().score(r)
        })
}

pub(crate) fn initial(players: &[Player]) -> HashSet<i64> {
    if players.len() <= LIMIT {
        return players.iter().map(|p| p.info.id).collect();
    }
    let mut ranked: Vec<_> = players.iter().map(|p| (p, ability(p))).collect();
    ranked.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.info.id.cmp(&b.info.id)));
    let mut active = HashSet::new();
    let mut counts = [0; 4];
    use super::shared::coverage::{Roles, cover};
    let roles: Vec<_> = ranked.iter().map(|(p, _)| Roles::new(p)).collect();
    // Reserve the nine fielding slots. Count utility players against their primary group.
    for index in cover(&roles).into_iter().take(9).flatten() {
        let p = ranked[index].0;
        active.insert(p.info.id);
        counts[group(p.defense_skills.position)] += 1;
    }
    for (p, _) in &ranked {
        let g = group(p.defense_skills.position);
        if active.len() < LIMIT && counts[g] < QUOTAS[g] && active.insert(p.info.id) {
            counts[g] += 1;
        }
    }
    // Allocate unused slots to the least represented group relative to its target.
    while active.len() < LIMIT {
        let Some((p, _)) = ranked
            .iter()
            .filter(|(p, _)| !active.contains(&p.info.id))
            .min_by(|(a, _), (b, _)| {
                let (i, j) = (
                    group(a.defense_skills.position),
                    group(b.defense_skills.position),
                );
                (counts[i] * QUOTAS[j]).cmp(&(counts[j] * QUOTAS[i]))
            })
        else {
            break;
        };
        active.insert(p.info.id);
        counts[group(p.defense_skills.position)] += 1;
    }
    active
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support::player;

    #[test]
    fn quotas_cover_positions_and_prefer_ability() {
        let mut players: Vec<_> = Position::ALL
            .into_iter()
            .enumerate()
            .flat_map(|(i, pos)| (1..=16).map(move |j| player(i as i64 * 16 + j, pos, None)))
            .collect();
        let best = players
            .iter_mut()
            .rev()
            .find(|p| p.defense_skills.position == Position::C)
            .unwrap();
        best.offense_skills.batter.as_mut().unwrap().bat_control = 2.;
        let id = best.info.id;
        let active = initial(&players);
        assert!(active.contains(&id));
        let mut counts = [0; 4];
        for p in players.iter().filter(|p| active.contains(&p.info.id)) {
            counts[group(p.defense_skills.position)] += 1;
        }
        assert_eq!(counts, QUOTAS);
        for pos in Position::ALL.into_iter().filter(|p| *p != Position::DH) {
            assert!(
                players
                    .iter()
                    .any(|p| p.defense_skills.position == pos && active.contains(&p.info.id))
            );
        }
        players.reverse();
        assert_eq!(initial(&players), active);
    }

    #[test]
    fn small_and_unbalanced_rosters_use_all_available_slots() {
        let players: Vec<_> = (1..=35).map(|id| player(id, Position::C, None)).collect();
        assert_eq!(initial(&players[..20]).len(), 20);
        assert_eq!(initial(&players).len(), LIMIT);
    }
}
