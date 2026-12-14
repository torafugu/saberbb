//! Outfield-hit plans shared by games and read-only timing comparisons.
use super::{fielding_config::TOUCH_PENALTY_TIME, fielding_timing::DefenseTimeCalculator};
use crate::domain::{
    shared::{game_state::ActiveFielder, player::Position, stadium::Base},
    util::{PolarPosition, calculate_polar_distance},
};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FieldingRole {
    PursueBall,
    BackupCatch,
    CoverBase(Base),
    Cutoff,
    BackupThrow(Base),
    HoldPosition,
}

#[derive(Debug, Serialize)]
pub struct FieldingAssignment {
    pub player_id: i64,
    pub position: Position,
    pub role: FieldingRole,
    pub start: PolarPosition,
    pub target: PolarPosition,
    pub reaction: f64,
    pub arrival: f64,
}

#[derive(Debug, Serialize)]
pub struct FieldingFormation {
    pub assignments: [FieldingAssignment; 9],
    pub destination: Base,
    pub pickup: f64,
    pub cutoff_ready: f64,
    pub first_throw_arrival: f64,
    pub cover_ready: f64,
    pub direct_ball: f64,
    pub relay_ball: f64,
    pub baseline: f64,
    pub tag_only: f64,
    pub direct: f64,
    pub relay: f64,
}

fn beyond(from: PolarPosition, to: PolarPosition, meters: f64) -> PolarPosition {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length = dx.hypot(dy);
    if length < 1e-6 {
        return to;
    }
    let x = to.x + meters * dx / length;
    let y = to.y + meters * dy / length;
    PolarPosition::new(x.hypot(y), x.atan2(y).to_degrees())
}

impl FieldingFormation {
    pub fn best(&self) -> f64 {
        self.direct.min(self.relay)
    }

    pub(super) fn arrival_at(player: &ActiveFielder, target: &PolarPosition) -> f64 {
        let distance = calculate_polar_distance(&player.polar_position, target);
        if distance < 1e-6 {
            0.
        } else {
            player.info.reaction.max(0.) + distance / player.info.running_speed
        }
    }

    /// All times are absolute seconds from contact. The observed pickup anchors
    /// the throw, independently of the handler's estimated travel time.
    pub fn outfield_hit(
        players: &[ActiveFielder; 9],
        handler: Position,
        origin: PolarPosition,
        pickup: f64,
        destination: Base,
        touch: bool,
    ) -> Option<Self> {
        let cutoff = if handler == Position::RF {
            Position::SB
        } else {
            Position::SS
        };
        Self::with_cutoff(players, handler, origin, pickup, destination, touch, cutoff, 0., 0.)
    }

    /// Preserve the middle infielder selected by the live throw rule.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn with_cutoff(
        players: &[ActiveFielder; 9],
        handler: Position,
        origin: PolarPosition,
        pickup: f64,
        destination: Base,
        touch: bool,
        cutoff_position: Position,
        direct_delay: f64,
        relay_delay: f64,
    ) -> Option<Self> {
        use FieldingRole::*;
        use Position::*;
        if !cutoff_position.is_middle_infielder()
            || !handler.is_outfielder()
            || !pickup.is_finite()
            || pickup < 0.
            || !origin.distance.is_finite()
            || origin.distance < 0.
            || !origin.angle.is_finite()
        {
            return None;
        }
        for (i, p) in players.iter().enumerate() {
            if matches!(p.position, DH | PH | PR)
                || players[..i]
                    .iter()
                    .any(|q| p.position == q.position || p.id == q.id)
                || ![p.info.running_speed, p.info.throw_speed]
                    .iter()
                    .all(|v| v.is_finite() && *v > 0.)
                || ![p.info.prep_time, p.info.reaction, p.distance()]
                    .iter()
                    .all(|v| v.is_finite() && *v >= 0.)
                || !p.angle().is_finite()
            {
                return None;
            }
        }
        let find = |pos| players.iter().find(|p| p.position == pos);
        let thrower = find(handler)?;
        let cutoff = find(cutoff_position)?;
        let backup_point = beyond(Base::Home.polar_position(), origin, 8.);
        let backup = players
            .iter()
            .filter(|p| p.position.is_outfielder() && p.position != handler)
            .min_by(|a, b| {
                let travel = |p: &ActiveFielder| {
                    p.info.reaction
                        + calculate_polar_distance(&p.polar_position, &backup_point)
                            / p.info.running_speed
                };
                travel(a)
                    .total_cmp(&travel(b))
                    .then_with(|| a.id.cmp(&b.id))
            })?;
        let clock = DefenseTimeCalculator::default();
        let cut = clock.cutoff_position(&origin, destination);
        let bag = destination.polar_position();
        let assignments = players.each_ref().map(|p| {
            let (role, target) = match p.position {
                pos if pos == handler => (PursueBall, origin),
                pos if pos == backup.position => (BackupCatch, backup_point),
                pos if pos == cutoff.position => (Cutoff, cut),
                P => (BackupThrow(destination), beyond(cut, bag, 10.)),
                C => (CoverBase(Base::Home), Base::Home.polar_position()),
                FB => (CoverBase(Base::First), Base::First.polar_position()),
                TB => (CoverBase(Base::Third), Base::Third.polar_position()),
                SB | SS => (CoverBase(Base::Second), Base::Second.polar_position()),
                LF if destination == Base::Third => (
                    BackupThrow(Base::Third),
                    beyond(Base::Home.polar_position(), bag, 12.),
                ),
                _ if destination == Base::Second => (HoldPosition, p.polar_position),
                _ => (
                    BackupThrow(Base::Second),
                    beyond(cut, Base::Second.polar_position(), 12.),
                ),
            };
            let arrival = Self::arrival_at(p, &target);
            FieldingAssignment {
                player_id: p.id,
                position: p.position,
                role,
                start: p.polar_position,
                target,
                reaction: p.info.reaction,
                arrival,
            }
        });
        let ready = |role| {
            assignments
                .iter()
                .find(|a| a.role == role)
                .map(|a| a.arrival)
        };
        let cutoff_ready = ready(Cutoff)?;
        let cover_ready = ready(CoverBase(destination))?;
        let tag = if touch { TOUCH_PENALTY_TIME } else { 0. };
        let direct_ball = pickup + clock.direct_throw_time(thrower, &origin, &bag) + direct_delay;
        let first_throw_arrival = pickup + clock.direct_throw_time(thrower, &origin, &cut) + relay_delay;
        let second_leg = clock.direct_throw_time(cutoff, &cut, &bag);
        let ideal_relay = first_throw_arrival + second_leg;
        let relay_ball = first_throw_arrival.max(cutoff_ready) + second_leg;
        Some(Self {
            assignments,
            destination,
            pickup,
            cutoff_ready,
            first_throw_arrival,
            cover_ready,
            direct_ball,
            relay_ball,
            baseline: (direct_ball + tag).min(ideal_relay),
            tag_only: direct_ball.min(ideal_relay) + tag,
            direct: direct_ball.max(cover_ready) + tag,
            relay: relay_ball.max(cover_ready) + tag,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support::default_fielders;
    fn team() -> [ActiveFielder; 9] {
        let mut team = default_fielders();
        for (i, f) in team.iter_mut().enumerate() {
            f.id = i as i64 + 1;
        }
        team
    }
    fn plan(team: &[ActiveFielder; 9], touch: bool) -> FieldingFormation {
        FieldingFormation::outfield_hit(
            team,
            Position::RF,
            PolarPosition::new(105., 25.),
            5.,
            Base::Third,
            touch,
        )
        .unwrap()
    }
    #[test]
    fn nine_roles_cover_all_bases_and_follow_the_side() {
        for handler in [Position::LF, Position::CF, Position::RF] {
            let f = FieldingFormation::outfield_hit(
                &team(),
                handler,
                PolarPosition::new(95., 0.),
                5.,
                Base::Second,
                true,
            )
            .unwrap();
            for role in [
                FieldingRole::PursueBall,
                FieldingRole::Cutoff,
                FieldingRole::BackupCatch,
                FieldingRole::BackupThrow(Base::Second),
                FieldingRole::HoldPosition,
                FieldingRole::CoverBase(Base::First),
                FieldingRole::CoverBase(Base::Second),
                FieldingRole::CoverBase(Base::Third),
                FieldingRole::CoverBase(Base::Home),
            ] {
                assert_eq!(f.assignments.iter().filter(|a| a.role == role).count(), 1);
            }
            assert_eq!(
                f.assignments
                    .iter()
                    .find(|a| a.role == FieldingRole::Cutoff)
                    .unwrap()
                    .position,
                if handler == Position::RF {
                    Position::SB
                } else {
                    Position::SS
                }
            );
        }
    }
    #[test]
    fn late_cutoff_can_be_bypassed_and_cover_is_required_on_both_routes() {
        let mut t = team();
        t[3].info.running_speed = 0.5;
        let f = plan(&t, true);
        assert!(f.cutoff_ready > f.first_throw_arrival && f.relay_ball > f.cutoff_ready);
        assert_eq!(f.best(), f.direct);
        t[4].info.running_speed = 0.05;
        let late = plan(&t, true);
        assert_eq!(late.direct, late.cover_ready + TOUCH_PENALTY_TIME);
        assert_eq!(late.relay, late.direct);
        assert_eq!(plan(&t, false).best(), late.cover_ready);
    }
    #[test]
    fn prepared_relay_adds_no_wait_and_matches_existing_clock() {
        let t = team();
        let f = plan(&t, true);
        let old = 5.
            + DefenseTimeCalculator::default().best_outfield_throw_time(
                &t[6],
                &PolarPosition::new(105., 25.),
                Base::Third,
                true,
                Some(&t[3]),
            );
        assert!((old - f.baseline).abs() < 1e-9);
        assert!(f.cutoff_ready < f.first_throw_arrival);
        assert!((f.best() - f.tag_only).abs() < 1e-9);
        assert!((f.relay - f.relay_ball - TOUCH_PENALTY_TIME).abs() < 1e-9);
    }
    #[test]
    fn right_center_plan_assigns_infield_and_outfield_backups() {
        let t = team();
        let f = FieldingFormation::outfield_hit(
            &t,
            Position::RF,
            PolarPosition::new(105., 14.),
            5.,
            Base::Third,
            true,
        )
        .unwrap();
        assert_eq!(f.assignments[7].role, FieldingRole::BackupCatch);
        assert_eq!(
            f.assignments[0].role,
            FieldingRole::BackupThrow(Base::Third)
        );
        assert_eq!(
            f.assignments[8].role,
            FieldingRole::BackupThrow(Base::Third)
        );
        assert_ne!(f.assignments[0].target, f.assignments[8].target);
        assert_eq!(f.assignments[1].arrival, 0.);
        assert_eq!(f.assignments[5].role, FieldingRole::CoverBase(Base::Second));
    }

    #[test]
    fn rejects_duplicate_assignments() {
        let mut t = team();
        t[0].id = t[1].id;
        assert!(
            FieldingFormation::outfield_hit(
                &t,
                Position::CF,
                PolarPosition::default(),
                1.,
                Base::Home,
                true
            )
            .is_none()
        );
    }
}
