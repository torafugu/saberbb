//! A player can cover several roles but can fill only one lineup slot at a time.
use super::player::{Player, Position};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Roles {
    pub primary: Position,
    mask: u16,
}

impl Roles {
    pub fn new(p: &Player) -> Self {
        let mut mask = 0;
        for pos in Position::ALL {
            if p.can_play(pos) {
                mask |= 1 << pos as u16;
            }
        }
        Self {
            primary: p.defense_skills.position,
            mask,
        }
    }
    pub fn allows(self, pos: Position) -> bool {
        self.mask & (1 << pos as u16) != 0
    }
}

/// Return a maximum matching. Each slot's candidate list is in preference order.
/// Prefer a free player, then try reassigning an earlier slot to free a utility player.
pub(crate) fn assign(options: &[Vec<usize>], count: usize) -> Vec<Option<usize>> {
    fn place(
        slot: usize,
        options: &[Vec<usize>],
        owners: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        if seen[slot] {
            return false;
        }
        seen[slot] = true;
        for &i in &options[slot] {
            if owners[i].is_none() {
                owners[i] = Some(slot);
                return true;
            }
        }
        for &i in &options[slot] {
            if let Some(previous) = owners[i]
                && place(previous, options, owners, seen)
            {
                owners[i] = Some(slot);
                return true;
            }
        }
        false
    }
    let mut owners = vec![None; count];
    let mut seen = vec![false; options.len()];
    for slot in 0..options.len() {
        seen.fill(false);
        place(slot, options, &mut owners, &mut seen);
    }
    let mut result = vec![None; options.len()];
    for (index, slot) in owners.into_iter().enumerate() {
        if let Some(slot) = slot {
            result[slot] = Some(index);
        }
    }
    result
}

pub(crate) fn cover(roles: &[Roles]) -> Vec<Option<usize>> {
    assign(&options(roles), roles.len())
}

pub(crate) fn options(roles: &[Roles]) -> [Vec<usize>; Position::ALL.len()] {
    Position::ALL.map(|pos| {
        let mut indices: Vec<_> = roles
            .iter()
            .enumerate()
            .filter(|(_, r)| r.allows(pos))
            .map(|(i, _)| i)
            .collect();
        indices.sort_by_key(|&i| roles[i].primary != pos);
        indices
    })
}

pub(crate) fn missing(roles: impl Iterator<Item = Roles>) -> Vec<Position> {
    let roles: Vec<_> = roles.collect();
    let slots = cover(&roles);
    let mut absent: Vec<_> = Position::ALL
        .into_iter()
        .zip(slots)
        .filter_map(|(pos, i)| i.is_none().then_some(pos))
        .collect();
    if absent.len() > 1 {
        absent.retain(|p| *p != Position::DH);
    }
    absent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_utility_player_can_be_freed_by_moving_two_other_starters() {
        let options = [vec![0, 1], vec![1, 2], vec![0]];
        assert_eq!(assign(&options, 3), [Some(1), Some(2), Some(0)]);
    }
}
