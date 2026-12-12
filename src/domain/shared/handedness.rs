//! Throwing and batting sides at profile creation. A later position change
//! never changes an established side.
use super::player::{Position, RL};
use crate::domain::random_provider::RandomProvider;

const LEFT_BAT_FOR_RIGHT_THROW: f64 = 0.35;
const LEFT_BAT_FOR_LEFT_THROW: f64 = 0.98;

pub(crate) fn right_throw_only(position: Position) -> bool {
    matches!(
        position,
        Position::C | Position::SB | Position::TB | Position::SS
    )
}

fn sample_side(rng: &mut dyn RandomProvider, left: f64) -> RL {
    if rng.random_bool(left) {
        RL::Left
    } else {
        RL::Right
    }
}

pub(crate) fn batting_side(rng: &mut dyn RandomProvider, throws: RL) -> RL {
    sample_side(
        rng,
        match throws {
            RL::Right => LEFT_BAT_FOR_RIGHT_THROW,
            RL::Left => LEFT_BAT_FOR_LEFT_THROW,
        },
    )
}

/// Original rosters may have only a batting side. Condition the default
/// throwing prior on that observation instead of rerolling the batter.
pub(crate) fn complete_profile(
    rng: &mut dyn RandomProvider,
    position: Option<Position>,
    throws: Option<RL>,
    bats: Option<RL>,
) -> (RL, RL) {
    let throws = throws.unwrap_or_else(|| {
        if position.is_some_and(right_throw_only) {
            return RL::Right;
        }
        let likelihood = |left_bat: f64| match bats {
            Some(RL::Left) => left_bat,
            Some(RL::Right) => 1.0 - left_bat,
            None => 1.0,
        };
        let left = 0.1 * likelihood(LEFT_BAT_FOR_LEFT_THROW);
        let right = 0.9 * likelihood(LEFT_BAT_FOR_RIGHT_THROW);
        sample_side(rng, left / (left + right))
    });
    (throws, bats.unwrap_or_else(|| batting_side(rng, throws)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::random_provider::{FixedRng, RealRng};
    use Position::*;
    use RL::*;

    #[test]
    fn right_throw_restrictions_only_apply_to_missing_sides() {
        for pos in [C, SB, TB, SS] {
            let mut rng = FixedRng::new(0.0);
            assert_eq!(
                complete_profile(&mut rng, Some(pos), None, Some(Left)),
                (Right, Left)
            );
            assert_eq!(
                complete_profile(&mut rng, Some(pos), Some(Left), Some(Right)),
                (Left, Right)
            );
        }
        for pos in [P, FB, LF, CF, RF, DH] {
            assert_eq!(
                complete_profile(&mut FixedRng::new(0.0), Some(pos), None, None),
                (Left, Left)
            );
        }
    }

    #[test]
    fn legacy_batting_side_conditions_missing_throwing_side() {
        let mut rng = FixedRng::new(0.1);
        assert_eq!(
            complete_profile(&mut rng, Some(FB), None, Some(Left)),
            (Left, Left)
        );
        assert_eq!(
            complete_profile(&mut rng, Some(FB), None, Some(Right)),
            (Right, Right)
        );
    }

    #[test]
    fn seeded_profiles_follow_conditional_rates() {
        let mut rng = RealRng::from_seed(42);
        let mut counts = [0usize; 4];
        for _ in 0..100_000 {
            let index = match complete_profile(&mut rng, Some(P), None, None) {
                (Right, Right) => 0,
                (Right, Left) => 1,
                (Left, Left) => 2,
                (Left, Right) => 3,
            };
            counts[index] += 1;
        }
        let [rr, rl, ll, lr] = counts;
        println!("RR={rr}, RL={rl}, LL={ll}, LR={lr}");
        assert!((0.34..0.36).contains(&(rl as f64 / (rr + rl) as f64)));
        assert!((0.015..0.025).contains(&(lr as f64 / (ll + lr) as f64)));
    }
}
