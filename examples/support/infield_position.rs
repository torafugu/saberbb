use super::paired_airborne_lift::{Change, merge_counts};
use saberbb::domain::shared::{
    game::BattingResult,
    game_state::{
        GrounderOutcome, INFIELD_SHIFT_ANGLE_DEG, INFIELD_SHIFT_ARMS, InfieldPositionPlay,
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const N: usize = INFIELD_SHIFT_ARMS.len();
const SIDE_EDGE_DEG: f64 = 15.0;

fn is_outfield_single(outcome: GrounderOutcome) -> bool {
    outcome.batting == BattingResult::Single
        && outcome
            .retrieving_position
            .is_some_and(|p| p.is_outfielder())
}

fn metrics(outcome: GrounderOutcome) -> [(&'static str, bool); 6] {
    let single = outcome.batting == BattingResult::Single;
    [
        (
            "hits",
            matches!(
                outcome.batting,
                BattingResult::Single | BattingResult::Double | BattingResult::Triple
            ),
        ),
        ("singles", single),
        ("outfield_singles", is_outfield_single(outcome)),
        ("infield_pickups", outcome.infield_pickup),
        ("batter_outs_at_first", outcome.batter_out_at_first),
        ("double_plays", outcome.batting == BattingResult::DoublePlay),
    ]
}

#[derive(Default, Serialize)]
struct OutfieldSingleConversions {
    picked_up_infield: u64,
    picked_up_infield_and_batter_out_at_first: u64,
}

#[derive(Default)]
struct Cohort {
    paired: u64,
    baseline: BTreeMap<&'static str, u64>,
    changes: [BTreeMap<&'static str, Change>; N],
    outfield_single_conversions: [OutfieldSingleConversions; N],
}

impl Cohort {
    fn observe(&mut self, before: GrounderOutcome, alternatives: [GrounderOutcome; N]) {
        self.paired += 1;
        if is_outfield_single(before) {
            for (conversions, shifted) in self
                .outfield_single_conversions
                .iter_mut()
                .zip(alternatives)
            {
                conversions.picked_up_infield += u64::from(shifted.infield_pickup);
                conversions.picked_up_infield_and_batter_out_at_first +=
                    u64::from(shifted.infield_pickup && shifted.batter_out_at_first);
            }
        }
        let before = metrics(before);
        for (metric, present) in before {
            *self.baseline.entry(metric).or_default() += u64::from(present);
        }
        for (changes, alternative) in self.changes.iter_mut().zip(alternatives) {
            for ((metric, before), (_, after)) in before.into_iter().zip(metrics(alternative)) {
                changes.entry(metric).or_default().observe(before, after);
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.paired += other.paired;
        for (metric, count) in other.baseline {
            *self.baseline.entry(metric).or_default() += count;
        }
        for (cumulative, changes) in self.changes.iter_mut().zip(other.changes) {
            for (metric, change) in changes {
                cumulative.entry(metric).or_default().merge(change);
            }
        }
        for (cumulative, conversions) in self
            .outfield_single_conversions
            .iter_mut()
            .zip(other.outfield_single_conversions)
        {
            cumulative.picked_up_infield += conversions.picked_up_infield;
            cumulative.picked_up_infield_and_batter_out_at_first +=
                conversions.picked_up_infield_and_batter_out_at_first;
        }
    }

    fn report(&self) -> Value {
        json!({
            "paired": self.paired,
            "baseline": self.baseline,
            "trials": INFIELD_SHIFT_ARMS.into_iter().zip(&self.changes).collect::<BTreeMap<_, _>>(),
            "outfield_single_conversions": INFIELD_SHIFT_ARMS.into_iter().zip(&self.outfield_single_conversions).collect::<BTreeMap<_, _>>(),
        })
    }
}

fn verified_play(
    play: &InfieldPositionPlay,
) -> Result<(GrounderOutcome, [GrounderOutcome; N]), String> {
    let observed = play.observed.map_err(|e| format!("live:{e}"))?;
    let control = play.control.map_err(|e| format!("control:{e}"))?;
    if observed != control {
        return Err("control_reproduction_mismatch".into());
    }
    let mut alternatives = [observed; N];
    for ((outcome, alternative), arm) in alternatives
        .iter_mut()
        .zip(play.alternatives)
        .zip(INFIELD_SHIFT_ARMS)
    {
        *outcome = alternative.map_err(|e| format!("{arm}:{e}"))?;
    }
    Ok((observed, alternatives))
}

#[derive(Default)]
struct Profile {
    statuses: BTreeMap<String, u64>,
    overall: Cohort,
    by_spray: BTreeMap<&'static str, Cohort>,
}

impl Profile {
    fn observe(&mut self, play: &InfieldPositionPlay) {
        let (before, alternatives) = match verified_play(play) {
            Ok(pair) => pair,
            Err(error) => {
                *self.statuses.entry(error).or_default() += 1;
                return;
            }
        };
        *self.statuses.entry("paired".into()).or_default() += 1;
        self.overall.observe(before, alternatives);
        let side = if !play.pull_angle_deg.is_finite() {
            "unknown"
        } else if play.pull_angle_deg >= SIDE_EDGE_DEG {
            "pull"
        } else if play.pull_angle_deg <= -SIDE_EDGE_DEG {
            "opposite"
        } else {
            "middle"
        };
        self.by_spray
            .entry(side)
            .or_default()
            .observe(before, alternatives);
    }

    fn merge(&mut self, other: Self) {
        merge_counts(&mut self.statuses, other.statuses);
        self.overall.merge(other.overall);
        for (side, cohort) in other.by_spray {
            self.by_spray.entry(side).or_default().merge(cohort);
        }
    }

    fn report(&self) -> Value {
        json!({
            "captured_grounders": self.statuses.values().sum::<u64>(),
            "statuses": self.statuses,
            "overall": self.overall.report(),
            "by_spray": self.by_spray.iter().map(|(&side, cohort)| (side, cohort.report())).collect::<BTreeMap<_, _>>(),
        })
    }
}

pub(super) struct Audit {
    league: Profile,
    batters: BTreeMap<i64, Profile>,
}

impl Audit {
    pub(super) fn new(ids: &BTreeSet<i64>) -> Self {
        Self {
            league: Profile::default(),
            batters: ids.iter().map(|&id| (id, Profile::default())).collect(),
        }
    }

    pub(super) fn observe(&mut self, plays: &[InfieldPositionPlay]) {
        for play in plays {
            self.league.observe(play);
            if let Some(batter) = self.batters.get_mut(&play.batter_id) {
                batter.observe(play);
            }
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.league.merge(other.league);
        for (id, profile) in other.batters {
            self.batters.entry(id).or_default().merge(profile);
        }
    }

    pub(super) fn report(&self) -> Value {
        json!({
            "definition": "Replay each fair in-play grounder with the same launch, starting RNG and game state. The common cohort requires an exact baseline match in the recorded outcomes and successful replays in all arms. Infield pickups are non-fly recoveries by infielders within 50 m of home. Outfield singles are singles whose effective retrieving fielder is an outfielder. First-base outs include both legs of a play when the batter is the runner retired at first.",
            "middle_infielder_angle_change_deg": INFIELD_SHIFT_ANGLE_DEG,
            "spray_side_threshold_deg": SIDE_EDGE_DEG,
            "league": self.league.report(),
            "batters": self.batters.iter().map(|(&id, profile)| {
                let mut report = profile.report();
                report["batter_id"] = json!(id);
                report
            }).collect::<Vec<_>>(),
        })
    }
}
