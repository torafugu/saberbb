# Balance adjustment and diagnostics

Use this guide to tune gameplay, investigate simulation results, and run controlled
comparisons. For installation, ordinary commands, and config-file locations, see
[the README](../README.md#configuration). Manage simulation settings in **Management > Balance Settings**.

Run all commands below from the repository root. Set `SABERBB_DB` to the database
you want to inspect or simulate. Save gameplay settings in each database
before running a comparison.

## Contents

- [Current gameplay baseline](#current-gameplay-baseline)
- [Pitch control and walk-rate comparison](#pitch-control-and-walk-rate-comparison)
- [Diagnostic references and migrations](#diagnostic-references-and-migrations)
- [Investigating excessive offense](#investigating-excessive-offense)
- [Lift sensitivity and outfield advance clocks](#lift-sensitivity-and-outfield-advance-clocks)
- [Pre-fence pickup trial](#pre-fence-pickup-trial)
- [Signed vertical contact sweep](#signed-vertical-contact-sweep)
- [Vertical contact offsets in full games](#vertical-contact-offsets-in-full-games)
- [LineDrive intent lift in full games](#linedrive-intent-lift-in-full-games)
- [Paired ContactFirst and LineDrive approaches](#paired-contactfirst-and-linedrive-approaches)
- [Count-based batting intent comparison](#count-based-batting-intent-comparison)
- [ContactFirst and LineDrive aim comparison](#contactfirst-and-linedrive-aim-comparison)
- [ContactFirst exit-speed comparison](#contactfirst-exit-speed-comparison)
- [ContactFirst exit-speed terms](#contactfirst-exit-speed-terms)
- [ContactFirst swing-speed comparison](#contactfirst-swing-speed-comparison)
- [Pitch and bat timing geometry comparison](#pitch-and-bat-timing-geometry-comparison)
- [ContactFirst vertical bat control comparison](#contactfirst-vertical-bat-control-comparison)
- [Fixed-contact length retention comparison](#fixed-contact-length-retention-comparison)
- [Frozen-contact attack-angle ablation](#frozen-contact-attack-angle-ablation)
- [Live removal of direct batter-type angle bonuses](#live-removal-of-direct-batter-type-angle-bonuses)
- [Ball-in-play quality and conversion audit](#ball-in-play-quality-and-conversion-audit)
- [Frozen-contact moving-bat comparison](#frozen-contact-moving-bat-comparison)
- [Selected Intent forward 3-D path](#selected-intent-forward-3-d-path)
- [Fixed-launch flight and ground-validity checks](#fixed-launch-flight-and-ground-validity-checks)
- [Paired drag comparison](#paired-drag-comparison)
- [FinalPickup timing and throw-origin audit](#finalpickup-timing-and-throw-origin-audit)
- [Reachable FinalPickup safety fallback](#reachable-finalpickup-safety-fallback)

## Current gameplay baseline

Regular game processing and analysis use a 0.5 response midpoint for bat
control's pitch-displacement correction and batting eye's timing prediction.
Lineups and pitching strategy use saved player abilities. New database setup
seeds the attack-angle generation mean at 5.5°. For an existing database,
apply [the generation parameter update](../migrations/upgrades/update_attack_angle_generation_mean.sql)
to upgrade its stock 3.5° setting for future players. Existing player angles
are kept.

Scheduled games default to mixture swing execution, zero swing-speed bonus,
and a 34.0 m/s swing-speed cap. Collision transfer retains 25% of each batter's
difference from the coefficient at the season roster's median swing power,
evaluated at the same contact depth. The 0.25 batting-eye reduction still
applies. Opening lineups use the 35.5 m/s reference cap from the calibration.

The gameplay cap applies after adding the bonus. Processing
saves the results and advances the schedule in the selected database. Start each comparison from a separate copy of the same
pregame database. Use the scheduled matchups to convert rounds into games.

## Pitch control and walk-rate comparison

Audit the current saved results from Windows Command Prompt:

```cmd
set "SABERBB_DB=C:\path\to\saberbb.db"
python tools/diagnostics/pitch_control_audit.py --season 2026 > pitch_control_saved_2026.json
```

The audit opens the database read-only. It reports league walk rate, qualified
ERA and walk leaders, each pitcher's saved control, RMS location error by aim,
and the three-ball count funnel. Zone rates use the geometric strike zone.
Three-ball chase rates use only pitches with a saved swing decision and include
the coverage count. Qualification matches the GUI's one inning per completed
regular-season team game. Team ERA in this report groups pitchers by their
current roster assignment.

For a paired comparison, start with two copies of the same pre-season DB with
the 2026 roster and schedule already in place. Close the application before
copying the DB, or use SQLite's backup API. Run the same number of rounds and
use the same master seed on both copies. The default six-team schedule plays three games per
matchup in each round. Forty rounds play 360 games (120 per team).

```cmd
set "SABERBB_DB=C:\path\to\saberbb_baseline.db"
rem Set simulation.scheduled_game_seed = 20261125 and pitch_location_error_floor = 0.0 in Balance Settings
cargo run --release --locked -- --process 40
python tools/diagnostics/pitch_control_audit.py --season 2026 > pitch_control_baseline_2026.json

set "SABERBB_DB=C:\path\to\saberbb_floor.db"
rem Change simulation.pitch_location_error_floor to 0.20 in Balance Settings
cargo run --release --locked -- --process 40
python tools/diagnostics/pitch_control_audit.py --season 2026 > pitch_control_floor_2026.json
```

The trial floor is dimensionless. A value of `0.20` sets the minimum standard
deviation to 20% of the target zone's width and height on the respective axes.
The default is zero. The floor affects actual pitch execution. Called targets
and the batter's sample of an expected pitch use the existing model.
The seed sets each game's initial random stream from its game ID. Different
results can change subsequent draws and roster usage. Compare the same pitcher
IDs, qualified zero-walk counts, league BB rate, and ERA and HR rates before
adopting a floor. Remove `scheduled_game_seed` and restore `pitch_location_error_floor = 0.0` for ordinary processing.

## Diagnostic references and migrations

For a controlled 0.05 s / 0.01 s diagnostic comparison, apply
[`add_fielding_air_probe_comparison.sql`](../migrations/upgrades/add_fielding_air_probe_comparison.sql)
once to an existing probe-enabled DB, then run new games.
See [`docs/fielding_air_probe_comparison.md`](fielding_air_probe_comparison.md) for queries.

The normal airborne search now uses 10 ms ticks with a shared event-boundary tolerance.
See [`docs/air_catch_search_validation.md`](air_catch_search_validation.md)
for before/after queries and interpretation (no additional DB migration).

Swing/take decision changes and the one-time diagnostic DB upgrade are described in
[`docs/swing_decisions.md`](swing_decisions.md).

Independent length/thickness miss classification and count/zone/timing queries:
[`docs/contact_miss_diagnostics.md`](contact_miss_diagnostics.md).

Timing-position sensitivity at 100/75/50/0% with fixed contact geometry:
[`docs/timing_contact_probe.md`](timing_contact_probe.md) (one-time bat-angle column upgrade).

75% timing-position trial and before/after contact-quality checks:
[`docs/timing_position_trial.md`](timing_position_trial.md).

HLA component attribution and Marginal timing-resample comparison:
[`docs/hla_components.md`](hla_components.md).

Signed contact-normal HLA trial, migration and before/after checks:
[`docs/contact_normal_hla.md`](contact_normal_hla.md).

EV x VLA, first-ground response and energy-audited tangential collision prototypes:
[`docs/ground_spin_diagnostics.md`](ground_spin_diagnostics.md).

Axial impact attribution: local velocity, rigid recoil and positional effective restitution:
[`docs/axial_response_diagnostics.md`](axial_response_diagnostics.md).

Finite-barrel coupled normal/tangential impulses and spin consistency:
[`docs/finite_barrel_diagnostics.md`](finite_barrel_diagnostics.md).

Single-experiment collision references and read-only per-pitch spin reconstruction:
[`docs/collision_validation.md`](collision_validation.md).

## Investigating excessive offense

The career batting table's `AB` counts terminal at-bats, excluding walks, hit by
pitch, takes, swinging strikes, fouls and nonterminal wild pitches. Cache version
4 corrects the previous pitch-record count used as `AB`. Existing databases
rebuild their derived caches once on the first statistics read; saved game logs
and home-run counts are preserved. This corrects the displayed denominator, not
an excessive number of simulated home runs. Sacrifices are not separately
recorded by the current result model.

Run the read-only audit against your saved database (no contact-state logging
or new simulated games required):

```sh
export SABERBB_DB="/path/to/saberbb.db"
python3 tools/diagnostics/offense_audit.py > offense_audit.json
# Optionally restrict the raw-log investigation to one season:
python3 tools/diagnostics/offense_audit.py --season 2026 > offense_audit_2026.json
```

The JSON separates pitch records, PA, AB and HR, reports the HR leader by game,
compares raw records with per-game caches and career totals, and summarizes EV,
launch angles, contact offsets and home-run geometry. `cache_mismatches` can show
incorrect AB values in version-3 caches; compare `raw_hr` and `cached_hr` separately.
The GUI player batting table currently covers all seasons, whereas the standings
can be season-filtered. The audit opens the database read-only and never rebuilds
caches. Normal game results still use `calculate_batted_ball_with_metrics`; the
Intent execution/contact/collision response path is diagnostic shadow data and
does not yet replace that live result calculation.

To see whether batting leaders avoid reaching two strikes or make more contact
afterward, run the two-strike audit against the same completed season:

```sh
python tools/diagnostics/offense_audit.py --season 2026 --league-batting --two-strike-batter-id 584 --two-strike-batter-id 521 --two-strike-batter-id 621 --two-strike-batter-id 616 --two-strike-batter-id 627 > two_strike_2026.json
```

Use `--two-strike --top 10` in place of the IDs to select the qualified batting
leaders. Compare `two_strike_reach_rate` and `strikeout_per_two_strike_pa` with
`other_batters`. Use the pitch outcomes, `by_count`, and `by_zone` to examine
swinging and called strikeouts, fouls, and fair contact. Pitch totals can include
part of an unfinished plate appearance, while reach rates use completed plate
appearances with a recorded count.

To locate where unusually low swing errors arise, run the swing error audit
against the same saved season:

```sh
python tools/diagnostics/swing_error_audit.py --season 2026 --batter-id 584 --batter-id 521 --batter-id 621 --batter-id 616 > swing_error_stages_2026.json
```

For each strike count, compare `target` and `reference` under `by_strikes`. The
reference excludes the requested batters and is weighted to their distribution
within shared cells of ball count, pitch type, speed and plate location. Check
`target_matched_fraction` and `coverage` for missing logs and sparse cells. Misses
and fouls are included. Ordinary game logs suffice.

`before_adaptation`, `after_adaptation` and `after_execution` show the signed
mean, mean absolute error and 90th percentile of absolute error. Horizontal
error at these stages excludes the displacement caused by timing. The final
world X, timing displacement and bat-frame offsets appear under
`contact_geometry`. The after-execution stage includes the applied aim and
contact-policy adjustments.

To isolate the contribution of the batter's timing ability, replay scheduled
swings against the same pitch, expected pitch and observation-noise draws:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --paired-batting-eye-timing > batting_eye_timing_2026.json
```

Under `paired_batting_eye_timing.by_batter`, compare `live` with `median_eye` for
each pre-pitch strike count. The reference is the median of current non-pitcher
batters on the full season rosters, after the usual scheduled-game adjustment.
It enters only the pitch timing estimate. The original swing decisions and
the rest of each simulated game follow the live arm. `timing_error_ms` shows
the error at each stage, and `whiffs_gained` and `whiffs_lost` count paired
outcome changes. The report covers swings, including misses and fouls.

To screen smaller changes, add the observation-noise floor sweep:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --paired-batting-eye-timing --pitch-timing-noise-floor-sweep > pitch_timing_noise_floor_2026.json
```

`paired_pitch_timing_noise_floor` compares the live model with minimum
longitudinal position noise at 35%, 45%, and 55% of the median hitter's
standard deviation before applying any floor. The same normal draws enter all
arms. Each trial substitutes its own floor for the live floor. That floor
applies to both sampled observations and the estimator's assumed uncertainty.

Use `pooled_by_strikes` and `by_batter` to compare paired whiff and home-run
transitions, hard fair contact, and timing errors by count. The report
includes the actual floors in millimeters and the baseline noise by batter.
Values are chosen for screening. The live decision determines subsequent
pitches in all arms.

To compare the fixed floors over full games, run the scheduled comparison:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 7,42,20261108 --pitch-timing-noise-floor-comparison --pitch-timing-noise-floor-batter-ids 584,616 > pitch_timing_noise_floor_season_2026.json
```

The arms use fixed floors of 0, 18.9, and 23.1 mm. They share the schedule,
each game's initial seed and the saved pregame history, and each replay
follows its own outcomes from first pitch to last. This comparison uses the
observation-based pitch timing model with `simulation.observe_pitch_timing=true`.

Compare the pooled league batting average, strikeouts per PA and home runs
per PA. Each seed report includes `qualified_batting` and the requested
`tracked_batters`, with their batting lines and qualification status. As in
the other scheduled comparisons, diagnostic AB includes sacrifice-fly outs.

The observation-based timing model uses a 23.1 mm longitudinal noise floor in
scheduled games. To examine how the remaining batting-average leaders turn
balls in play into hits under that setting, run:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627,521 > batted_ball_hit_conversion_2026.json
```

The audit groups non-home-run balls in play and home runs by exit speed,
vertical launch angle and stadium-relative horizontal direction. The hit rate
counts singles, doubles and triples per non-home-run ball in play. For each
batter and each band, the comparison uses the other players' hit rate. It then
weights those rates by the batter's own mix of balls in play. The weighted
rate estimates how much that mix contributes, and the gap between the batter's
actual rate and the weighted rate measures the remaining within-band
difference. The rates apply to common bands with known launch data, so check
`batter_bip_coverage` alongside both differences. Within-band differences can
still reflect factors such as running speed, spin or opposing defenses.
Home-run counts and detailed pooled band counts are also included.

To follow the outcome of the 20–35° launches in the same scheduled replay,
add the upper-angle report:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627 --upper-angle-batted-ball-diagnostics > upper_angle_batted_ball_2026.json
```

The `upper_angle_batted_ball` report includes fair launches with vertical
angles in [20°, 35°). It uses the recorded outcomes and primary fielding
and running records at the same pitch sequence. The pooled report breaks
out counts by launch band, stadium and first-bounce location. A simulated
bounce after the fielder's interception is excluded from the landing table.
A fence clearance after a bounce on the unfielded trajectory can still
be caught in the actual play, so the trajectory count and awarded
doubles are separate. The stage counts can overlap.

`matched` compares the batter with the other players, first using 2.5 m/s
exit-speed bands, 2.5° vertical-angle bands and horizontal direction, then
adding backspin and sidespin, and finally matching stadium. Expected stage
counts use the reference event rates weighted by the batter's launches in
each band. Each band needs at least five reference launches. Check
`batter_launch_coverage` before comparing the matching levels, which can
cover different subsets. Within-band differences can still reflect
defender positioning, finer launch variation and unmeasured context.

Use `home_run`, `wall_impact_before_interception`,
`clean_outfield_air_catch` and `bip_hit_rate` to locate where the outcomes
diverge. Separately, `landed_outfield_hit_batter_at_second_rate` counts
batters on second base in the primary running record per landed outfield
hit with a recorded batter base. Awarded doubles are outside that
running denominator. The recorded base and the official double count
can differ when a subsequent advance is scored separately.
`second_base_by_matched_landing_and_stadium` compares this rate with the
league among landed outfield hits with a known batter base, matching the
first-bounce distance, direction and stadium.

Add the fence-play detail to trace one batter's individual plays:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627 --upper-angle-batted-ball-diagnostics --upper-angle-fence-play-diagnostics > upper_angle_fence_plays_2026.json
```

The `upper_angle_fence_plays` report covers the same [20°, 35°) vertical
angle range. A play qualifies when the unfielded trajectory contacts or
clears the fence, or when its first bounce is within 12 m of the fence.
This uses the trajectory before considering the actual catch, so a fly
out recorded in front of the fence can be included. The report compares
near-fence plays with other batters in the same launch, spin and stadium
bands, requiring at least five reference plays per band.

For each tracked play, the integrated flight supplies the first fence
event, its signed height relative to the top of the fence, and each
outfielder's best arrival margin before the first bounce or fence
contact. A positive arrival margin means the fielder can arrive before
the ball at a point within reach. The required risk margin is reported
separately. The flight replay checks the original trajectory result and
positions before using the integrated probe. It does not draw random
values. The recorded fielding result and candidate search are reported
alongside it, with absent records kept distinct from failed searches.
The unfielded fence event is a projection and can follow an actual catch.

Use the `air_path` counts to distinguish arrived-too-late, below-risk,
and viable but outside ordinary filters. An integrated opportunity
is geometric feasibility. The actual search also uses its own sampled
trajectory and can stop early, reject a candidate or encounter a
fielding error. Check the recorded candidate search and result before
attributing a difference to any one of these mechanics. Individual
plays appear in the pooled report for the tracked batter IDs.

To check whether carry differences extend beyond fence plays, add the
league-wide fixed-launch comparison to the scheduled replay:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627,521 --flight-carry-diagnostics > flight_carry_2026.json
```

The report pairs all recorded fair launches with usable launch data,
including ground balls, shallow flies, outs and home runs. It keeps each
launch's exit speed, three-dimensional direction, spin, initial height
and stadium wind fixed. Distances and times stop at the first ground
contact in free flight, before a wall or fielder can affect the outcome.
Actual batting results remain available as pooled grouping labels.

Compare `current_minus_published_2017` in `by_spin_direction` and the
pooled `by_launch_band`. Negative signed backspin denotes a topspin
component. Positive differences mean the current model carries farther
or stays airborne longer. The RK4 control repeats the current force laws
with the reference solver and helps distinguish integration differences
from lift magnitude and spin-axis assumptions. See the
[fixed-launch audit](diagnostics/flight_and_ground_validity.md) for the
reference and its limitations. The separately reported [90, 110] mph
and [20°, 35°] subset is a comparison window. Results outside it are
sensitivity tests. Both subsets compare against a measurement-fitted
model rather than individual measured trajectories. The status counts
include launches that could not be paired.

To replay the effect of lift on individual plate appearances in the actual
stadiums, enable the paired airborne-lift diagnostic:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627,521 --paired-airborne-lift-diagnostics > paired_airborne_lift_2026.json
```

Each replay uses the realized launch and a separate fork of the same RNG at
the start of fielding. It keeps the fielders, baserunners, park, initial
speed, angles, spin and drag fixed. The control replays the original
trajectory and must match the recorded batting result and clean airborne
catch flags. The reported comparisons use contacts reproduced under the
control with an outcome in all three trials. The status counts record the
first reason a contact was excluded.

| Trial | Change to airborne lift |
| --- | --- |
| `published_strength` | Use the Nathan 2017 coefficient based on the spin parameter, with the live direction convention |
| `fixed_spin_axis` | Keep the live full-transverse strength law and use a world-fixed axis initialized from the relative air velocity at launch. Its cross product with relative air velocity supplies the direction and transverse fraction |
| `combined` | Apply both changes |

All trials use the existing stadium integrator and apply the intervention
until the first ground or fence contact. The model continues with the
ordinary lift after that event. Interception and running use each trial's
trajectory, and only the live results advance the scheduled game.

In `paired_airborne_lift`, inspect the transitions and gains/losses in
hits, home runs and clean airborne outfield catches. The captured contacts
include foul launches, so both foul-to-fair and fair-to-foul transitions
can be measured. Later pitches and lineup decisions still depend on the
live result. Net changes describe the fixed set of observed contacts.
The pooled report includes joint exit-speed, vertical-angle and signed
backspin bands. This is a model sensitivity test, with broad-angle
results extending beyond the usual 90–110 mph and 20–35° comparison
window.

To inspect individual top-spun drives that change between an out and a
single with the published strength arm, add the line-drive trace:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627,521 --paired-airborne-lift-diagnostics --lift-line-drive-transitions > lift_line_drive_transitions_2026.json
```

The report selects verified pairs at launch angles in [10°, 20°) and
negative signed backspin. It includes league summaries for both directions
and a pooled list of plays with the game, seed, pitch sequence and batter
ID. Each pair includes the unfielded first bounce, the selected fielding
record and the throw clock when the defense played the batter at first.
A bounce on an unfielded trajectory may occur after an actual catch.
Treat the per-play ball and fielding records as distinct observations.

For each flight, an independent integrated probe uses the same initial
defensive alignment and reports the best arrival slack above the fielder's
required risk margin. Outfield and non-outfield probes are reported
separately. The probe measures geometric opportunities before wall
or ground contact. The actual fielding search also applies candidate
filters. Compare the paired bounce and margin deltas, the out type and
the counts of lost or gained outfield opportunities. The time to ground
or wall ends at the earlier contact, and the separate first-bounce time
can include flight after a wall impact. A difference summary includes
only pairs with both measurements. A positive first-base throw margin
means the modeled defensive play arrives before the runner.

### Paired outfield depth sweep

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --batted-ball-hit-conversion-batter-ids 627,521 --outfield-depth-sweep > outfield_depth_sweep_2026.json
```

In `pooled.outfield_depth_sweep` and the per-seed reports, compare the baseline
with offsets of −6, −3, +3 and +6 m. Positive offsets move all three outfielders
farther from home plate at their usual angles. Each replay uses the same launch,
trajectory, game state and initial fielding RNG, including for balls that never
reach the outfield. A pair enters the common denominator only when the 0 m
control reproduces the observed batting and airborne-catch outcomes and all four
alternatives resolve. `statuses` counts the contacts and any replay failures.

Use `league.fair` and the corresponding profiles for the specified batters to
compare gains and losses in outfield air catches, hits and home runs. The
`batting_result_transitions` tables show which outcomes replace each other.
The fair depth bands use the projected first ground or wall contact of the
unfielded ball, which can be later than an actual catch. The pooled report also
crosses these bands with vertical launch angles. `overall` includes foul
contacts, which are available separately in `foul`.

The scheduled game advances using its ordinary results and opens the source
database read-only. The replay counts measure effects on the fixed set of
contacts and can be used to choose a depth to test in a full-season experiment.

Scheduled games start the outfielders 6 m deeper than their unshifted
positions and subtract 0.10 seconds from their preparation time after
fatigue, with a floor of zero. The depth diagnostics use their explicit
offsets relative to the unshifted positions.

### Full-game outfield depth comparison

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --outfield-depth-comparison --outfield-depth-batter-ids 627,521 > outfield_depth_comparison_2026.json
```

The three arms play the same regular-season schedule at 0, +3 and +6 m. The
fielding trial applies to both defenses throughout each game. Each game starts
with the same derived seed and saved pregame history in every arm. Fielding
outcomes can change later plate appearances, so home-run totals can change
across games. Each scheduled game reads its own pregame history from the source
database. The comparison does not save any results.

Use `arms[].outfield_depth_offset_m` to identify the arm. Compare league batting
average, BABIP, home runs per PA, singles and doubles in `pooled.league` and the
individual seed reports. `pooled.tracked_batters` includes the requested hitters.
Each seed's `qualified_batting` includes the highest qualified batting average
and the number of qualified hitters at or above .400.

### Paired batter-specific outfield alignment

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --outfield-alignment-audit --outfield-alignment-batter-ids 627,521 > outfield_alignment_2026.json
```

The alignment baseline in this diagnostic starts all three outfielders at
+3 m relative to their unshifted position. A separate scouting seed plays the same
schedule at that depth. Its batter profiles are fixed before the evaluation
seeds. The scouting sample uses fair non-home-run balls in play. A batter
qualifies for extra depth with at least 50 measured first impacts and a share
at 100 m or deeper at or above the scouting league's 75th percentile. The spray
sample requires a launch angle of at least 10° and a recorded launch direction.
A batter qualifies for pull-side shading with at least 30 spray samples, a
share pulled 15° or more at or above the scouting league's 75th percentile,
and more pull-side than opposite-field samples (same 15° boundary). Both
percentiles are calculated among batters meeting the respective sample minimum,
and are recorded in `outfield_scouting`.

The `depth_only` arm places all three outfielders at +6 m relative to their
unshifted position for eligible batters. The `pull_side_only` arm shades the center
fielder 4° toward the eligible batter's pull side, closing the gap to that
corner outfielder. The `combined` arm applies both decisions independently.
The full scheduled game advances at the fixed 3 m baseline. Alternative
plays reuse the original trajectory and starting fielding RNG.

In `pooled.outfield_alignment`, compare hit and catch gains and losses in
`league.fair` and the tracked `batters`. The spray and depth breakdowns count
where hits are prevented or conceded. The eligibility breakdown includes
contacts from batters assigned the standard alignment, so the league totals
describe the entire evaluated cohort. The per-seed reports use the same
scouting profiles. The comparison opens the database read-only.

### Full-game batter-specific outfield depth

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --outfield-depth-policy-comparison --outfield-depth-policy-batter-ids 627,521 > outfield_depth_policy_2026.json
```

The `fixed` arm plays every batter at +3 m. In the `batter_specific` arm, both
teams play at +6 m against the depth-eligible batters and at +3 m otherwise.
This comparison reuses the separate scouting seed and depth classification
from the paired alignment diagnostic. The profiles are reported once in
`outfield_scouting`. The two arms keep the ordinary outfield angles.

Both arms start each scheduled game with the same seed and saved pregame
history. The game advances using the arm's fielding results, so later batting
opportunities and home-run totals can differ. Each game reads its own pregame
history from the source database. The comparison opens it read-only.

Use the `pooled.league` and per-seed `league` summaries to compare batting
average, BABIP, doubles and home runs per PA. `tracked_batters` includes the
requested hitters. Each seed's `qualified_batting` records the qualifying
batting leaders and the number at or above .400.

### Paired middle-infield positioning on grounders

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --infield-position-audit --infield-position-batter-ids 521,627 > infield_position_2026.json
```

The simulated control uses +3 m outfield depth and standard infield positioning.
The audit replays each fair in-play grounder with the same launch, runners and
starting RNG. The shortstop and second baseman each move by 4° at their normal
distance from home, either toward second base, toward their respective foul
lines, or toward the batter's pull side. Pull-side positioning uses batting
handedness. The shifted replays are isolated from subsequent pitches.

Read `pooled.infield_position.league.overall` and `by_spray`, with corresponding
profiles for tracked batters. Each trial reports gains and losses against the
same verified grounders. `infield_pickups` counts non-fly recoveries within 50 m
by infielders, `outfield_singles` counts singles retrieved by outfielders, and
`batter_outs_at_first` includes outs on the batter on either leg of a play.
`outfield_single_conversions` follows the same baseline outfield singles
through the infield pickup and first-base out stages.
The spray bands split the launch angle at 15° to either side of center relative
to batter handedness. `statuses` reports the matched denominator and any
replay failures. The source database is read-only.

### Full-game middle-infield positioning

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --infield-position-comparison --infield-position-comparison-batter-ids 521,627 > infield_position_comparison_2026.json
```

The full-game comparison plays the same regular-season schedule at 0° and 4°
of middle-infield movement toward second base. Both defenses use the selected
positions for every play and the outfield stays at +3 m in both arms. Each game
starts with the same seed and saved pregame history. Its subsequent pitches
follow its own outcomes, so home-run totals can differ across arms. The source
database is read-only.

Compare `league` for batting average, BABIP, singles and home runs per PA,
`league_fielding.double_plays` for batting results scored as `DoublePlay`, and
`tracked_batters` for the selected players. These metrics appear in the pooled
and per-seed reports. The per-seed reports also include `qualified_batting`.

### Singles at the inward middle-infield baseline

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --single-profile-batter-ids 521,627 > single_profile_2026.json
```

The diagnostic plays full games with the outfield at +3 m and both middle
infielders 4° toward second base. The source database is read-only. The
`single_profile` report shows singles per ball in play by trajectory and
batter-relative direction, plus the infield/outfield split of recorded
retrieving positions. The pooled report also includes exit-speed bands.

For each tracked batter, the reference removes their own results from the
league. The report weights that reference's single rate in each matched cell
by the batter's own ball-in-play counts. `mix_difference` measures the change
from that weighting. `within_cell_difference` compares the batter's actual
single rate with the resulting expectation. The report gives both comparisons
with and without exit-speed bands, and reports coverage when a launch is
unknown or lacks a league comparison. Home runs are outside this diagnostic's
balls-in-play denominator.

### Fielding hard liners to center

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --single-profile-batter-ids 521 --center-liner-fielding > center_liner_fielding_2026.json
```

Use the same `SABERBB_DB` and seeds as the singles profile. The extra report
selects the existing liner cell with exit speed in [45, 50) m/s and absolute
launch direction below 15°. It groups outcomes for the league, the selected
batters, and the league excluding each selected batter. Compare `Single` and
`Out` for launch angle, projected first ground contact, airborne opportunity,
and recorded interception. Other outcomes stay in the report to reconcile the
full cell. The pooled report includes individual plays for selected batters.

The projected landing uses the unfielded trajectory, including on caught balls.
The best net airborne margin uses the reconstructed flight already evaluated
by the fielding resolver at 10 ms intervals. It subtracts the outfielder's
reaction and travel time and their required margin from the time of a sample
within reach height before first ground or fence contact. The opportunity
summary distinguishes the time and height checks from the ordinary lane and
distance filters. A viable sample is a diagnostic estimate. The separately
recorded interception shows what the game actually selected.

### Center fielder depth sweep

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --single-profile-batter-ids 521 --center-field-depth-sweep > center_field_depth_sweep_2026.json
```

Use the same `SABERBB_DB` and seeds as the singles profile. The `-3` and `-6`
trials move only the center fielder 3 m or 6 m toward home from the +3 m
baseline. Both trials reuse the live launch, pre-fielding state, and initial
fielding random state. Check `statuses` for replay coverage. The
`batting_result_transitions` matrix reports the observed result followed by
the trial result, including unchanged plays. Read `center_hard_liners` for the
45–50 m/s center-direction liner cell and `overall` for the full cohort,
including deeper outs that turn into extra-base hits. The depth bands use
projected first ground or wall impact. Both pooled and per-seed reports
include league and selected batter totals.

### Full-game comparison of batter-specific center field depth

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 73,101,20261204 --single-profile-batter-ids 521 --center-field-depth-policy-comparison > center_field_depth_policy_2026.json
```

Use the same `SABERBB_DB` as the depth sweep. Each arm plays the same schedule
and seeds with its own outcomes through the end of each game. The `-3` arm
moves only the center fielder, only while one of the selected batters is
active. Both arms start from +3 m outfield depth and 4° inward middle infield.
Compare `tracked_batters` for batting results, `league.runs` for total scoring,
and `center_field_depth_policy.by_batter` for runs on each hitter's batted plays
and advances by existing runners who remain on base. Compare rates using each
arm's own batted plays, since the games can diverge.

To investigate a specific outlier, select the displayed PA and HR or supply
`--batter-id ID`. Omit `--season` when matching the career batting screen.

```sh
python3 tools/diagnostics/offense_audit.py --batter-line 525 118 --top 5 > batter_outlier.json
```

This compares the selected batter with their current teammates with the most
plate appearances. The report includes raw and cached totals, batter attributes,
contact rates per swing, exit speed and launch angle distributions, and home-run
rates by stadium. It also flags home runs with unexpected saved trajectories.

Add `--batted-balls` to compare home runs, doubles and outfield fly outs for
a specific batter and their teammates.

```sh
python3 tools/diagnostics/offense_audit.py --season 2026 --batter-id 627 --batted-balls > batter_627_flight_audit.json
```

In `batted_balls.plays`, use `cohort`, `result` and `outfield_fly_out` to compare
the same exit-speed and angle ranges. Each row includes the initial spray angle,
trajectory endpoint, saved first-bounce and fence-impact checkpoints, and the
first fielding record when available. Outfielder candidate logs join on
`game_id` and `count_seq`, and stadium geometry joins on `stadium_id`.
Check the order of the saved timestamps before treating a projected bounce or
wall impact as part of the fielded play.

Use the original season database in `SABERBB_DB` to reconstruct spin and
inspect the difference between singles and doubles. This reads the database
without creating or modifying records.

```sh
cargo run --locked --release --example long_hit_audit -- --season 2026 --batter-id 627 > batter_627_long_hit_audit.json
```

- `flight_replay_coverage` counts cases with matching trajectories, missing
  inputs, and reconstruction mismatches. The replay uses saved bat speed,
  contact offsets and incoming pitch spin with the current flight model and
  stadium geometry. It checks the flight category, endpoint and duration.
- `spin_comparison` swaps only the backspin of each verified target contact
  with each verified teammate contact at the same stadium within 1 m/s EV,
  2° VLA and 5° HLA. Each matched target contact contributes its own average
  fence-clearance rate. Compare the resulting expected fence clearances with
  verified baseline clearances on the same subset. The replay varies flight
  only, so it reports fence clearances separately from scored home runs.
- `plays` links to the flight audit by `game_id` and `count_seq`. The first
  defensive play records completion time, throw destination and any targeted
  runner. The logged batter-to-second time is available only when the throw
  targeted the batter at second. The roster estimate applies the running model
  to current speed and batting side. Comparing it with recorded defense time
  uses the actual defensive play, which can end at another base.
- `running_comparison_ev_40_to_50_vla_20_to_30_after_outfield_wall` summarizes
  those timing observations and throw destinations by cohort and hit result
  for singles and doubles that reached the fence before the outfielder.

To compare exit velocity for saved contacts at the same effective bat speed:

```sh
python3 tools/diagnostics/offense_audit.py --season 2026 --batter-id 627 --contact-ev 34 > batter_627_contact_ev.json
```

Under `contact_ev.cohorts`, compare the selected hitter with their active
teammates. `matched_bat_speed_hard_lift` filters to EV at least 40 m/s and
launch angles from 30° inclusive to 40° exclusive. The adjacent 30°–40°
section includes the slower contacts in the same angle band. `by_intent`
uses the saved contact-state decision and reports unavailable records as
`Unknown`.

`geometry_from_saved_ev` separates the estimated pre-loss EV and the
signed length and thickness losses. `reconstruction` compares two power
profiles using the uncompressed current roster value and the current
season roster median with 25% of the power difference retained in the
collision coefficient. Check each cohort's replay coverage before
comparing the pitch, power, depth and contact terms. Current roster values
or the live collision model may differ from the original game inputs.

To test how much one batter's swing speed contributes, replay swings from
new seeded games using the same pitch, count, runners, and fielders at each
candidate speed:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --swing-speed-batter-id 150 --swing-speed-ms 33.72,34.5,35.5 > swing_speed_comparison.json
```

This samples the player's team's first 36 scheduled games for each seed.
Alternatives replay one swing at a time, while the current swing speed drives
the continuing game. Compare home runs and other hits per swing or fair
contact. The report also shows the current roster's speeds and paired samples
from the configured generator before and after upper-tail compression.
New batters retain their sampled swing speed up to 35.0 m/s. Above that
point, the generator smoothly compresses samples toward 35.5 m/s.
Normal game processing and analysis add 2.0 m/s to the loaded roster's
`swing_speed` and subtract 0.25 from `batting_eye` before lineup selection.
These adjustments apply to newly played games and use the stored roster as
input each time. The report opens `SABERBB_DB` read-only.

To measure bat control during swing execution, replay the same live swings
with bat control shifted by -2, -1, +1, and +2 relative to each player's
saved value. The zero-delta arm is checked against the live game. To report
only one batter, add `--paired-bat-control-batter-id` and their ID.

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --paired-bat-control --paired-bat-control-batter-id 7440 > bat_control_7440_2026.json
```

The report gives misses, fair contacts, home runs and the number of fair
balls with exit speed at least 40 m/s and vertical launch angle in [20°, 50°).
Compare that last count per 100 swings and use the paired gains and losses
to see how many individual swings moved into or out of the window. Results
are shown for all swings and by intent. The scheduled games and actual
swing decisions follow the baseline roster.

Add `--paired-bat-control-live` to use the application's scheduled-game settings
and the saved pregame history for each regular-season game. The diagnostic
seeds control the replay. With default settings, the bat-speed cap is 34 m/s
and the collision calculation retains 25% of each batter's power-coefficient
difference from the season roster median. The report records the applied
settings under `paired_bat_control.simulation`.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --paired-bat-control --paired-bat-control-live --paired-bat-control-batter-id 627 > batter_627_paired_bat_control_live.json
```

Compare each arm with the zero-delta arm. The live report includes home runs
gained and lost and the mean absolute length and thickness offsets for all
swings. It also reports those offsets for the fixed set of zero-delta fair
contacts with exit speed at least 40 m/s and vertical launch angle in
[30°, 40°). Both offset comparisons include swings that miss in a trial.

To check a high-contact batter such as 521, compare the zero-delta and
`bat_control_delta: -1.0` arms. Live `contact_outcomes` includes singles and
doubles, the low-angle 10–15° band for 45–50 m/s fair flights, and 45–50 m/s
balls in play classified as liners with absolute launch direction below 15°.
Compare counts per swing and the fraction of the hard center liners scored
as singles. The replay uses the original swing decision and intent.

To separate timing from spatial execution, use the same scheduled swings
in four arms. Reduce neither ability, only `swing_timing`, only `bat_control`,
or both by one point.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --seeds 73,101,20261204 --paired-bat-control --paired-bat-control-live --paired-bat-control-axes --paired-bat-control-batter-id 521 > bat_control_axes_521_2026.json
```

Each arm reports its `spatial_delta` and `timing_delta` under
`bat_control_axes`. Timing changes both the time correction and the existing
execution noise in time. Spatial execution changes position correction,
position noise and bat angle. Pitch prediction and swing intent are shared.
The contact model still maps early or late arrival onto different contact
points on the bat. Use `contact_outcomes` and `whiffs` to compare the arms.

New players draw these abilities independently. Existing database players
without an explicit timing ability receive a stable, player-ID-based draw
from the same timing distribution. Reading an old database does not require
a schema write. The timing column is added when a new batter is saved.

Compare the upper part of the bat-control correction over a regular season:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 7 --bat-control-correction-comparison --bat-control-correction-batter-id 627 > bat_control_correction_2026.json
```

The three arms retain 100%, 75%, or 50% of the correction above the 50%
midpoint in `adapt_to_pitch`. They use the scheduled-game settings, the same
game IDs and seeds, and the source database's pregame history for each game.
Each simulated game follows the outcomes in its own arm. The selected batter
ID adds a report for that hitter to the league-wide sample.

Under `arms[].pooled`, compare league batting average, strikeouts per plate
appearance, and home runs per plate appearance. For the selected hitter, also
compare fair launches at EV ≥45 m/s and fair launches at EV ≥40 m/s with
VLA in [30°, 40°). Use `--seeds 7,42,20261108` for three replications.

To check 75% on independent seeds and isolate position correction in full games:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 137,241,20261205 --bat-control-correction-comparison --bat-control-correction-axes --bat-control-correction-batter-id 521 > bat_control_correction_axes_holdout_2026.json
```

The three arms are `baseline` (position and timing 100%), `both_75`
(both 75%), and `spatial_75` (position 75%, timing 100%). Percentages apply
to the part of pitch-displacement correction above 50%. Position here refers
to horizontal and vertical pitch-displacement correction. Player ability
values, execution-noise scaling, and bat-angle calculations stay at their
ordinary settings. Compare league BA, K/PA and HR/PA, and the selected hitter's
BA, singles per PA, K/PA and HR. Each arm follows its own results within a game.
Normal scheduled games retain 75% of the upper correction on both axes by
default. Change **Upper bat-control spatial retention** and **Upper bat-control
timing retention** independently in Balance Settings.

Both accept 0 through 1. For example, timing 1.0 leaves timing correction at
full strength while spatial 0.75 reduces the upper spatial correction. The
explicit comparison arms keep their listed settings regardless of the
configured values.

This command also reports batting-average bands and the highest batting
averages among qualified hitters for each seed. Qualification uses 3.1 PA
per simulated team game, rounded half up.

Use comma-separated batter IDs to compare batting-average drivers for several
hitters in the same runs:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 137,241,20261205 --bat-control-correction-comparison --bat-control-correction-axes --bat-control-correction-batter-ids 521,627,621,584 > bat_control_batting_average_drivers_2026.json
```

`batting_average_drivers` compares each batter with the rest of the league
in that arm, per seed and pooled. H/AB equals HR/AB plus BIP/AB times BABIP,
with BIP defined as AB minus strikeouts and home runs. The report splits the
batting-average gap into strikeouts, home runs, and non-home-run hit conversion.
The conversion contribution is also split by singles, doubles, and triples.
The product terms are allocated symmetrically using the two sides' mean
BABIP and BIP/AB. The decomposition is descriptive. It is null when either
side has zero balls in play.

For the narrower two-strike trial, start by replaying the same swings in
scheduled games, using their original pitches, swing decisions, intents, and
starting RNG states:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --paired-bat-control --paired-bat-control-live --paired-bat-control-two-strike > two_strike_correction_paired_2026.json
```

Under `paired_bat_control.by_batter`, compare whiffs, fouls, fair contacts, and
home runs gained and lost. The three arms retain 100%, 90%, or 80% of the
correction above 50%. Only two-strike swings enter this report.

Then run full games with that same two-strike intervention. The original
season database supplies the schedules, rosters, and pregame history:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 7,42,20261108 --bat-control-correction-comparison --bat-control-correction-two-strike --bat-control-correction-batter-id 584 > two_strike_correction_season_2026.json
```

Compare the league strikeout and home-run rates under `arms[].pooled.league`.
Each seed report shows the batting average leaders and the count of qualified
.400 hitters under `qualified_batting`. Qualification uses 3.1 plate appearances
per team game, rounded half up. The example's AB counts sacrifice-fly outs as
at-bats, so use the baseline arm as the reference for batting average.

Set `SABERBB_DB` to compare the bat-side contribution to exit speed in
scheduled games.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 7 --bat-transfer-comparison --bat-transfer-batter-id 627 > bat_transfer_2026.json
```

New profiles use **1.0** in the GUI and lab (absolute bat coefficient **0.98**). Existing database settings
are preserved. To adopt this value without resetting other settings, open
**Balance Settings → Swing speed → Advanced settings → Bat contribution to exit speed**,
enter 1.0 and save. The swing-speed multiplier remains 1.0. Stored settings, logs and diagnostics use the absolute coefficient. This affects future
games only. The comparison
arms explicitly select 1.00, 0.99, and 0.98. The scale multiplies the bat term
after contact evaluation. The pitch contribution, contact retention, and
spin formulas use their regular-game settings.
Every arm uses the same schedule, seeds, and source pregame history.
Each simulated game follows its own outcomes, including later plate
appearances after the first differing batted-ball result.

Under `arms[].pooled.league`, compare `ba` and `hr_per_pa` and check
`strikeouts_per_pa` and `babip`. Under `arms[].pooled.selected_batter`,
compare total home runs and the fair-ball count and home-run count for
EV ≥40 m/s and VLA in [30°, 40°). Use `--seeds 7,42,20261108` to compare
per-seed results and pooled counts across three replications.

Across those three seeds in the 2026 comparison, the 0.98 arm reduced
league batting average from .321 to .311 and home runs per plate
appearance from 1.77% to 1.16%. Strikeouts per plate appearance went
from 33.17% to 32.88%. Batter 627 hit 123 home runs over the three
replications, down from 190 in the 1.00 arm.

To test whether retaining more player power restores home runs after a
roster rebuild, compare 25%, 37.5%, 50%, and 75% under the scheduled game
pipeline. Set `SABERBB_DB` to the rebuilt roster's database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --seeds 137,241,20261205 --bat-transfer-comparison --scheduled-power-sweep > scheduled_power_sweep_2026.json
```

For each seed, compare `top_home_run_hitters`, `qualified_batting`, and
`league`. The league launch counts show how often hard fly balls are
created and how many become home runs. The diagnostic reads the same
database history for every arm. Omit `--games` to replay the available
regular-season schedule or pass a count of individual games across all
teams.

Scheduled games use a roster-independent collision curve. At neutral contact
depth the bat-speed coefficient is `1.16 + 0.08 * sigmoid(swing_power)`.
Contact depth adjusts the contribution above 1.12 using the existing
front/deep contact multipliers. The retired roster-retention setting is
accepted when reading older configuration files and databases.

The power and home-run sweeps above and below use historical roster-relative
curves for comparison.

To compare the historical 75% collision-power retention with full retention
at bat transfer scales of 0.98, 0.99, and 1.0, run the home-run sweep:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --seeds 137,241,20261205 --bat-transfer-comparison --scheduled-home-run-sweep > scheduled_home_run_sweep_2026.json
```

Compare the home-run leaders and the highest qualified batting average per
seed. Actual season play can use a different random seed and its saved
results become the history for later games. To confirm the settings for a
normal round, check `bat_transfer_scale` in the `process_game_round() started` log.

To replay how attack angle changes launch outcomes, set `SABERBB_DB` and run:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --paired-attack-angle --paired-attack-angle-batter-id 7440 > attack_angle_7440_2026.json
```

The four arms apply 0°, −5°, +5°, and +10° to the live attack angle.
The report tracks which of the same baseline hard low-angle fair contacts
(EV ≥45 m/s, VLA [5°, 15°)) move into the power window and whether they
retain EV ≥45 m/s. Omit the batter ID to report all sampled swings. That
report also highlights the batter with the most sampled LineDrive swings.

To compare a 5° increase for LineDrive with and without the timing-induced
vertical contact displacement, add `--line-drive-attack-timing`:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --paired-attack-angle --line-drive-attack-timing > line_drive_attack_timing_2026.json
```

Compare the 0° and +5° arms within each timing setting. The report includes
adjusted solid, weak and marginal contact counts, including foul contacts.
The timing calculation uses the same signed error and local pitch and bat
paths as the pitch–bat timing diagnostic. The original game and its selected
swings supply the replay inputs.

To compare batting balance across regular-season games, leave `--games`
unset for the full schedule and run the four-arm comparison at +2° or +3°:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-line-drive-attack-deg 2 > batting_balance_plus2_2026.json
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-line-drive-attack-deg 3 > batting_balance_plus3_2026.json
```

The four arms are the current model, upper-tail compression only, the
LineDrive angle increase only, and both changes. Compression halves the
excess above the observed 90th percentile of each of `bat_control` and
`batting_eye` in the sampled rosters. The angle change applies during
LineDrive execution with the default timing geometry used by the live game.
Qualification uses 3.1 PA per sampled team game, rounded per seed. The
report includes batting average bands and rates per 100 plate appearances.

To test lowering the two batting abilities, use the ability limits mode:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-ability-limits --balance-ability-mean-drop 0.5 --balance-ability-cap 1.0 > batting_ability_limits_2026.json
```

It compares the current model, subtracting 0.5, capping at 1.0, and
subtracting then capping. Both settings apply to `bat_control` and
`batting_eye`. Each arm reports the resulting roster means and maxima.
The standard game logic builds lineups from the trial rosters.

To compare the ability decrease with a LineDrive angle increase, supply
an explicit angle instead of a cap:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-ability-limits --balance-ability-mean-drop 0.5 --balance-line-drive-attack-deg 2 > batting_mean_drop_plus2_2026.json
```

The four arms are current, mean decrease only, angle increase only, and
both changes. The cap option conflicts with this angle combination.

To compare the recalibrated batting model and a 2° increase in saved
attack angles across both batting intents, run:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-model-calibration > batting_model_calibration_2026.json
```

The four arms compare the legacy model, the angle increase, the calibrated
model, and both changes. The angle arms shift the diagnostic roster's
existing values to reproduce a shift in the generation mean without
resampling players. Use a roster generated under the old angle distribution
to test the 3.5° to 5.5° change.

To compare LineDrive execution angles at 0°, +3°, +6°, and +9° on the
regular-game batting model, run:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-attack-angle-sweep > attack_angle_sweep_2026.json
```

Set `SABERBB_DB` to the same roster and schedule database. The command replays
the full regular-season schedule for each seed. Each arm reports fair-ball
outcomes at exit speeds of at least 45 m/s in the 7–15° and 30–40° launch
bands, alongside the home-run leader's total, the highest qualified batting
average and the number of qualified batters at .400 or higher.

Use a split sweep to compare the same +6° LineDrive lift with different
offsets to the roster's base attack angle:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-attack-angle-sweep --balance-split-attack-angle > attack_angle_split_2026.json
```

The three alternatives apply +6° to LineDrive only, +3° to base attack angle
and +3° to LineDrive, or +6° to base attack angle alone. The latter two also
raise the ContactFirst execution angle by +3° and +6° respectively. Each
trial uses a cloned roster and independent games with seeded lineup selection.
Compare home runs per 100 PA and the HR leader total within each seed.

To compare the two swing attributes with the same regular-season schedules:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-swing-attributes > swing_attributes_2026.json
```

The three arms use the saved roster, a +1 shift to `swing_power`, and a
+1 m/s shift to `swing_speed`, respectively, on cloned rosters. They use
the regular-game lineup, pitching and substitution policies. Pregame workload
and pitching statistics come from the source database and are fixed across
arms, so use the database with the completed season or rounds of interest.
Simulated games do not advance those histories. The source is read-only.
If the tool reports a stale statistics cache, rebuild it with the normal app's
`--rebuild-stats` command before retrying.

Each control-seed report also replays its fair balls at the two revised
exit speeds with contact offsets, launch angles and spin held fixed. Compare
gained and lost home-run trajectories, including gains from original
doubles, on the common paired population. The original exit-speed and
launch-angle bands identify where those changes occur. In the full-game arms,
compare HR per 100 PA, the home-run leader total and misses per actual swing.

Once swing speed is the candidate, compare 0, +1.0, +1.5 and +2.0 m/s
with the same source database, schedule and seeds:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-swing-attributes --balance-swing-speed-sweep > swing_speed_sweep_2026.json
```

The speed sweep reports each seed's home-run leader total and the number of
seeds in which the leader reaches 20 home runs. It also reports both the
per-seed and pooled rates of whiffs per swing. This mode runs full games
without the fixed-contact trajectory replay.

To test a small angle and power increase on top of the live swing-speed bonus:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-swing-attributes --balance-angle-power-tuning > angle_power_tuning_2026.json
```

All four arms use the live swing-speed bonus. Compare the baseline, +1° to
roster `attack_angle`, +0.25 to `swing_power`, and both increases together.
Each seed reports the home-run leader, the number of hitters with at least
10 home runs, and league batting outcomes, including doubles and batting
average. The roster changes exist only for the replay.

To compare lower bat control and batting eye with the live swing-speed bonus:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-swing-attributes --balance-live-batting-abilities > live_batting_abilities_2026.json
```

The three alternatives drop `bat_control`, `batting_eye`, or both by 0.5
on the cloned roster. Compare league batting average, the qualified batting
average distribution, strikeouts, walks, and the number of 10-HR batters.
The baseline's home-run leaders are tracked across arms within each seed
to compare their playing time and home runs per 100 PA.

For a finer batting-eye comparison at the live swing-speed bonus:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --batting-balance-comparison --balance-swing-attributes --balance-live-batting-abilities --balance-batting-eye-sweep > batting_eye_sweep_2026.json
```

Use the same source database and seeds as the ability comparison. The
three arms are the live-speed baseline, `batting_eye` −0.15, and
`batting_eye` −0.25. All use the saved `bat_control` values. The −0.25
arm matches the batting-eye adjustment used by normal game processing.

To inspect which batting averages fall short of the plate appearance
requirement, run the current arm by itself:

```sh
cargo run --release --example offense_season_check -- --season 2026 --batting-balance-comparison --balance-current-only > batting_pa_distribution_2026.json
```

Each seed reports player rows with PA, AB, batting average, and PA shortfall.
The same rows are cross-tabulated by batting-average band and percentage
of each player's required PA. Players with PA and zero AB are counted
separately within each PA band. The four-arm comparison also includes these
reports for each arm.

To investigate a season with high batting averages and few home runs:

```sh
python3 tools/diagnostics/offense_audit.py --league-batting --season 2026 --top 9 > league_batting_2026.json
```

Omit `--season` to use the latest season with completed regular-season games,
matching the GUI qualified batting filter. The audit reads the saved games and
uses 3.1 PA per game played by a batter's current team, rounded to a whole PA.
`league`, `top_qualified`, and `top_qualified_pool` report K/AB, BABIP, and
in-play hit rates by saved launch-angle band. BABIP includes sacrifice flies.
The launch-angle bands use the saved angle without spin correction. The pool
and league rates use summed counts. `league_ev_vla` and `league_power` report how
often high-EV batted balls occur and how often they become home runs or reach
the wall in the air. Wall impacts with missing fielding time are counted
separately within the wall-impact total. The report requires ordinary saved
game logs and reads them without replaying games.

To compare a batter's outfield hit and double rates on similar contacts,
set `SABERBB_DB` to a database containing the saved games.

```sh
python3 tools/diagnostics/offense_audit.py --league-batting --season 2026 --outfield-hit-batter-id 627 > outfield_hits_627_2026.json
```

`outfield_hit_audit` covers non-HR balls in play with EV [40, 47.5) m/s
and vertical launch angle [15°, 50°). Compare the target's observed hit
rate and recorded outfield catch rate with the expected rates under
`matched`. The reference pools all other batters and uses the target's
distribution across matching EV/VLA bins, then also matches signed
horizontal direction and stadium. Check the target ball counts as
matching tightens. Each included bin needs at least 20 reference balls.
Missing fielding records reduce catch coverage. The conditional double
comparison excludes recorded ground-rule doubles, and the remaining
double rate reflects the play and the runner.

To measure how swing power, swing speed and batting eye work together on
the same pitches, use the fixed-swing ability audit with `SABERBB_DB`.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --seeds 7,42,20261108 --joint-batting-ability-batters 909,938,995 > joint_batting_ability_2026.json
```

The eight masks use roster medians for clear bits and live values for set
bits, in power, speed and batting-eye order. Mask 7 must reproduce the
official swing. The pitcher, game situation, swing decision, intent, and
random draws are held fixed. Compare outcomes per swing, including solid
contacts, hard fair balls, home runs, and doubles. The paired results do
not predict full-season batting averages.

The eye/timing replay also compares the four live-or-median combinations
with power, speed, and the other abilities held live. The roster screen and
fixed swings enumerate every two-or-more subset strictly above its own P80
across power, speed, eye, timing, bat control, and attack angle. Each subset
has a simultaneous median reset for attribution and a separate OR trial
that halves the excess above P80 on the strongest qualifying axis only.
Strength is measured against that axis's median-to-P80 span. For eye and
timing, the stronger of the individual and group policies is used once.
A candidate masked by the observation floor or existing compression is
skipped so another member can qualify. Attack angle is included as a geometric upper tail.

The timing experiment compares individual-only compression with a choice
between it and an independent group floor. Any one of batting eye, swing
timing, or bat control reaching its roster 80th percentile allows the
30 mm group floor. The trial chooses whichever of the two policies gives
the larger effective timing observation noise and applies only that one.
Spatial tracking, swing speed, and swing power keep their live values in
both timing arms. Ordinary gameplay uses its saved settings.

To test whether ground-ball defense or line-drive contact lift can lower
high batting averages while preserving home runs, run the saved-settings
comparison using the database in `SABERBB_DB`.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --seeds 7,42,20261108 --scheduled-batting-balance-batter 909 > scheduled_batting_balance_2026.json
```

This compares the baseline, the experimental force play at first from right
field, and a 15 mm LineDrive contact offset. Each trial starts from the same
saved pregame history and per-game seeds. Trial results do not feed the next
game, and injuries are omitted. The report includes league and target
batting lines, the top qualified batting average, the maximum home-run
count, and hit rates on hard grounders and low liners. Baseline reports include first-base
timing and infield interception diagnostics. The trials do not change
ordinary gameplay or write to the source database.

To inspect every non-home-run fair ball in the narrower EV [40, 45) m/s
and vertical launch angle [25, 50) degree band, run the single-batter
fielding audit against a database with completed games.

```sh
python3 tools/diagnostics/analyze_fly_fielding.py --season 2026 --batter-id 909 > fly_fielding_909.json
```

The script reads `SABERBB_DB` in read-only mode. It outputs the selected
batter's play records and comparison counts for all other batters. The
direction, first-bounce distance, wall contact, and saved outfield candidate
diagnostics explain how plays were resolved. A projected first-bounce distance
may be present on a caught fly. Missing candidate and fielding logs are
reported as unknown where needed.

Add a repeatable `--outfield-air-batter-id` to inspect why the outfielders
could or could not catch balls in that same window.

```sh
python3 tools/diagnostics/offense_audit.py --league-batting --season 2026 --outfield-air-batter-id 627 --outfield-air-batter-id 584 > outfield_air_2026.json
```

`outfield_air_audit` reports league totals and each selected batter's hits,
recorded outfield catches, and other outcomes. Shared EV/VLA and signed
direction bands compare the selected batter with the other hitters.
Compare `complete_balls` first. Each search needs records for all three
outfielders. Older games can have normal search records without fine or
coarse probe records. Missing records carry no diagnosis.

For hits with complete logs, check the deepest stage reached by any
outfielder. The candidate may have been filtered out, missed the height or
arrival window, or failed the reaction margin. Compare the saved normal
search with the [air probe](fielding_air_probe.md) to find opportunities
missed by the ordinary search. Probe flags can overlap. The saved best
arrival margin and ball time give fielder preparation plus travel time.
`example_hits` gives game and pitch keys for up to ten flagged plays per batter.

Use `outfield_air_audit.league.hit.filter_trials.fine_probe` to compare
filter settings on the same saved hits. The same fields appear for
each batter and in the shared geometry comparisons. Each arm applies a
different mask to the very same probe-qualified outfielders. The
`current_filters` arm requires both original conditions, `without_direction`
keeps the distance filter, and `without_distance` keeps the direction
filter. `without_both` measures the full set of opportunities.

`additional_vs_current` deduplicates by ball in each arm. The two
single-filter gains may overlap when different fielders qualify on the
same ball. The report counts that overlap and also counts balls requiring
both filters to be removed. `coarse_probe` runs the same comparison at
0.05 s. The 0.01 s and 0.05 s profiles each report coverage. Compare
these geometric opportunities with the recorded outcomes before
changing live filters.

Compare the actual game outcomes after adding a supplemental airborne
search for outfielders rejected by the direction filter.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds 7 --outfield-air-direction-comparison --outfield-air-direction-batter-id 627 > outfield_air_direction_2026.json
```

Both arms share the regular-game schedule, source pregame history,
random seeds, and the same scheduled bat transfer scale. Scheduled
games first expand the outfield search by 2° per side, then allow additional
airborne candidates beyond either filter as described in "Paired airborne
candidate filters". Explicit angle comparisons isolate the original angle
search and skip that final pass. The angle-only search keeps the
distance filter and considers direction-excluded outfielders when the
ordinary search produced no airborne attempt.
The search ends at the first bounce or fence impact. Catch errors,
selection timing, and pickup handling use the regular game logic.
Game outcomes can diverge within each game. The source database is read-only.

Compare `arms[].pooled.league_fielding.outfield_fly_outs` with `ba`,
`babip`, `double`, and `hr_per_pa` under `arms[].pooled.league`.
The fielding report also counts successful catches by originally
direction-excluded outfielders. As in the other scheduled-game comparisons,
the batting totals count sacrifice-fly outs as at-bats. Use
`--seeds 7,42,20261108` to aggregate three replications.

Add `--outfield-air-direction-sweep` to compare the usual direction limit,
5° and 10° added to each side, and unlimited directions. The extra angle
only applies to the supplemental airborne search. Its distance and
flight-event limits are the same in all three trial arms.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds "7,42,20261108" --outfield-air-direction-comparison --outfield-air-direction-sweep --outfield-air-direction-batter-id 627 > outfield_air_direction_sweep_2026.json
```

The four arms report `outfield_air_direction_extra_deg` as 0, 5, 10, or
`null` for unlimited directions. Compare `ba`, `babip`, and
`doubles_per_pa` in `arms[].pooled.league`, alongside the extra catches
and the per-seed results.

Use `--outfield-air-direction-small-angle-sweep` for the current limit and
1°, 2°, 3°, and 5° added to each side. Each arm reports its expansion in
`outfield_air_direction_extra_deg` and uses the same supplemental search,
distance filter, and flight-event limits.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 360 --seeds "7,42,20261108" --outfield-air-direction-comparison --outfield-air-direction-small-angle-sweep --outfield-air-direction-batter-id 627 > outfield_air_direction_small_angle_2026.json
```

The 2° arm in this 2026 comparison reduced league batting average from
.311 to .295 and BABIP from .470 to .444. Doubles per plate appearance
went from 7.93% to 6.72%, compared with 6.17% in the 5° arm.

Add `--pitcher-matchups` to count qualified batters by batting-average band and
compare each qualified batter against the recorded opposing pitchers.

```sh
python3 tools/diagnostics/offense_audit.py --league-batting --pitcher-matchups --season 2026 > pitcher_matchups_2026.json
```

The comparison uses the saved season pitching cache. Qualified pitchers have at
least one inning per completed team game and are split at unrounded ERAs of 2
and 4. Each group reports its share of league outs, ERA and runs allowed per
nine innings. Batting splits include PA, batting average, K/AB, BB/PA, BABIP and
HR/PA. Pitching tiers use the same season's results, so the splits describe
recorded matchups. Check cache coverage and sample sizes before comparing rates.


To investigate hard low-angle singles and the vertical contact that creates
hard fly balls, use the same database and qualification settings:

```sh
python3 tools/diagnostics/offense_audit.py --league-batting --hard-contact --season 2026 --top 9 > hard_contact_2026.json
```

Under `hard_contact`, compare the selected batting leaders with all other
batters. The low-angle tables cover EV of at least 45 m/s and launch angles
from 0° up to 10°. They report singles and outs by exit speed, launch angle,
field-relative direction, first bounce, and the first recorded fielder and
play at first base. `low_angle_shared_geometry` applies the same mix of
EV, launch-angle and direction bins to both cohorts where both have data.
Use the retained ball counts to judge coverage. The first-base split uses
the first recorded GrounderPlay targeting the batter at first. Its field
completion clock can include handling, and delivery can include a carry
to the base. Other targets and missing observations retain their own counts.

`hard_by_launch_angle` summarizes the signed contact offset, adapted
vertical offset and execution error by launch-angle band. Use
`hard_by_vertical_offset` to compare the resulting angles and home-run
counts within each hard-contact EV band. Missing measurement columns or
values remain unknown. The report uses ordinary saved logs. Candidate
reachability and unattempted first-base plays require replay diagnostics.

For extra-base hit diagnostics on ordinary saved games:

```sh
python3 tools/diagnostics/offense_audit.py --season 2026 --extra-base > extra_base_audit_2026.json
```

The optional report adds EV × launch angle bins with home-run counts and
rates. It also groups non-HR outcomes by wall impacts, deep first bounces
in nominal outfield gaps, and other fielding locations. Saved fielding time
excludes projected wall impacts and bounces that would occur after the ball
was fielded. Timing summaries show the first fielding and batted-ball
throw, with batter running time only when the batter was the target.
The logs do not retain fence-crossing height or arrival times for bases
the batter did not attempt. The report works without contact diagnostics. It lists each recorded triple
with season, game ID, count sequence and batter ID. Triple discrepancies are
checked per game/player in the requested scope and across all seasons in the
career cache. A null check indicates a missing cache or column.

## Lift sensitivity and outfield advance clocks

```sh
cargo run --release --example attack_angle_ablation -- --season 2026 --lift-sweep > lift_sweep_2026.json
cargo run --release --example offense_season_check -- --season 2026 --games 36 --outfield-advance-diagnostics > outfield_advance_2026.json
```

The lift sweep uses the same baseline-matched saved contacts for all four
vertical launch angle shifts (-3°, 0°, +3°, +6°). Exit speed, horizontal launch
angle, spin, and stadium geometry stay fixed. The report counts home runs and
airborne wall impacts and compares the attack-angle, bat-tilt and vertical
contact contributions across baseline fair contacts at 40 m/s or above.
Angle attribution uses current batter data. Treat large reconstruction
residuals as unresolved. The sweep measures flight sensitivity, including
possible fair/foul changes, without modeling how a swing adjustment changes EV.

The outfield check uses fresh seeded games and observes the live batter's
second- and third-base clocks, grouped by location, batting result and live
throw target. Both modeled routes start at the actual fielding position.
For plays originally thrown to second with a known receiver, the model
recalculates the return to second without a tag there, then adds the
receiver's preparation, throw to third and tag allowance. The original
defensive clock and the route using the recorded return to second remain
available for comparison. The fastest tested route uses the recalculated
routes from the actual fielding position. Deep-gap and wall-impact doubles
and triples include per-play fielding, throw and batter arrival times.
These timing estimates do not choose new throws, model new runner
decisions or award extra bases. A positive margin means the batter
arrives before the modeled defense.
For wall-impact and deep-gap plays, `deep_extra_base_plays` and
`deep_single_plays` include the selected fielder's starting point, recovery
position, and straight-line displacement, plus bounce and wall events up to
ball control (before handling delay for final pickups). The projected stop position and time describe the uninterrupted
ball path. Final-pickup rows also show search start, modeled travel, waiting
and handling times, and the fallback indicator. Pickup phases are available
only when the live resolver recorded a pickup snapshot.
When final pickup starts at the wall after an earlier first bounce,
`recovery.pre_fence_search` uses the same ball interpolation, selected
fielder, and 0.05 s search step from first bounce up to the wall. It reports
the first reachable point and time gained if one exists. Modeled recovery
uses ordinary rolling-ball handling and the original handling draw when
available. This is a pickup-only comparison with the original play held
fixed; it does not recalculate the throw or batting result.
The observer consumes no random numbers and does not write game results.

For a paired comparison within the same play, read
`outfield_advance_diagnostics.fixed_pickup_comparisons` in the baseline
`--outfield-advance-diagnostics` report. It includes outfield triples and
wall plays where the originally selected fielder could reach the ball before
impact. Both replays hold the batter, other runners, selected fielder and
throw target/cover assignment fixed. They compute defense from the respective
pickup position and ready time, then rerun the normal outfield running
resolver. The pre-fence pickup reuses the original handling draw. A null
`pre_fence` means no complete earlier pickup could be reconstructed.
The live outcome is also recorded because the original throw clock can use
the projected stopping point. Direct routes to second and third and, when
the live target was second, the relay via second are timing comparisons;
they do not select a new throw target or change the replayed running ruling.
Positive ball-minus-batter margins mean the batter arrives first.

The same report includes `outfield_advance_diagnostics.third_base_advance`.
For recorded deep-gap and wall-impact doubles where the live system planned
to stop at second and the defense threw to second, it counts hypothetical
attempts when the batter leads the fastest tested route to third by more
than 0, 0.1, or 0.2 seconds. Counts follow the order of
`required_batter_leads_sec`. Candidate rows list the tested arrivals from
contact, the observed return to second, and the base-occupancy mask (first
= 1, second = 2, third = 4). These are retrospective timing decisions
using the realized recovery and covering assignment. They are not
recorded attempts or a prediction model using only what a runner knows
when rounding second.

Each candidate's `runner_clearance` reports the lead runners' modeled
third-base and home arrivals if they continue running, plus their progress
at the batter's modeled second-base arrival. The clearance screen requires
all lead runners to be projected home before the batter reaches third as
a sufficient condition. A runner who holds at third blocks the advance,
so a passing screen depends on the lead runners continuing. It does not
model their actual decision to hold or their commitment point past third.
The reactive relay clock separately assumes the second-base receiver
initiates the throw to third only after both the batter rounds second and
the ball reaches second. The threshold comparison still uses the fastest
tested route, which allows the defense to act before seeing the batter round.

## Pre-fence pickup trial

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --pre-fence-pickup-comparison > outfield_pre_fence_trial_2026.json
```

Both arms use the same schedules, rosters and per-game starting seeds.
The experimental arm lets outfielders in final-pickup recovery search from
the first bounce to the projected wall impact. It uses ordinary pickup
handling and computes the throw from the selected pickup position. It then
runs the normal baserunning resolver with the new defensive time.
Compare `total` and `pre_fence_pickup` within each seed for hit counts,
doubles and triples per plate appearance, selected pre-fence pickups and
recorded running outs by event. A changed play can change later random draws
within its game. The comparison reads `SABERBB_DB` and saves no game results.

## Signed vertical contact sweep

```sh
cargo run --release --example attack_angle_ablation -- --season 2026 --vertical-contact-sweep > vertical_contact_sweep_2026.json
```

The sweep shifts saved world-vertical contact by -10 to +30 mm in 5 mm steps.
The saved horizontal offset, timing depth, bat tilt, pitch and stadium stay
fixed. The live bat-frame projection, contact limits, exit-speed, launch-angle
and spin calculations determine each trajectory. Baseline geometry, EV, HLA
and flight must match before a contact enters the comparison. Current batter
power is checked through the EV replay. The report counts geometric misses,
changes in the hard-hit lift window (fair, EV at least 40 m/s, VLA 20–50°), exit
speed changes for contacts entering that window, and home runs. The pool contains
recorded positive-EV contacts, so a trial can lose a contact but does not recover
original misses. Treat results as fixed-swing sensitivity, without modeling
swing selection, fielding, or game outcomes.

To add saved swinging misses and compare shifts of 0, +10, +15, and +20 mm:

```sh
cargo run --release --example attack_angle_ablation -- --season 2026 --vertical-contact-sweep --all-swings > all_swing_vertical_sweep_2026.json
```

Use `comparable_swings` as the common denominator. For each shift,
`lost_contacts` and `recovered_contacts` give the paired transitions, and
`geometric_misses` includes original misses that remain misses. Recovered
contacts use the current batter's swing parameters and reproducible draws
from the live face-angle distribution, held fixed across shifts for each
swing. Their fair trajectories and home runs are estimates. The sweep holds
the set of swings fixed and does not model a change in swing decisions or
when a batter would select a power intent.

To compare the 0 mm and +4 mm trajectories on the same simulated swings:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --vertical-contact-sweep > vertical_contact_paired_cohorts_2026.json
```

In each seed's `paired_zero_to_plus_four_mm` report, compare entries, exits,
and retained swings for fair [40, 47.5) m/s, [10, 15) degree line drives and
for [20, 30) degree home-run trajectories. `entered_from` and `exited_to`
show the flight bands on the other side of each transition, including
geometric misses. `by_baseline_inputs` gives both transition counts against
the same swing count in each joint band of vertical contact displacement,
actual bat angle, and baseline exit speed. The input displacement includes
the existing swing intent offset. The reported trajectories do not rerun
fielding or scoring.

To compare the original contact window with a smaller correction on swings
below 47.5 m/s of baseline exit speed:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 113,271,20261109 --vertical-contact-sweep > vertical_contact_window_ev_replay_2026.json
```

Read `window_exit_speed_comparison` for the baseline, the [10, 30) mm window
with +4 mm, and the same window with +2 mm below 47.5 m/s and +4 mm at or
above 47.5 m/s. A baseline geometric miss has no exit speed, so the last
policy keeps +4 mm for misses in the window. The three policies use the same
comparable swings. Compare the fair trajectories at [45, 47.5) m/s and
[20, 25) degrees, the home-run trajectories, and the low line drives. These
are flight counts and do not determine official doubles.

## Vertical contact offsets in full games

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --vertical-contact-comparison > vertical_contact_comparison_2026.json
```

The comparison reads `SABERBB_DB` and runs 36 scheduled games per seed
under each of two conditions. The 0 mm trial uses current behavior. The
+4 mm trial adds 4 mm of world-vertical displacement to every swing,
including swings with the existing LineDrive offset. Both trials run the
normal game loop with the same schedule, rosters and starting seed per
game. Once plays change, later game situations and RNG draws can diverge.
The command saves no game results to the database.

In `vertical_contact_trials`, compare each trial's pooled `total` and its
seed-level `reports` for singles, home runs, and strikeouts per plate
appearance, and BABIP. `vertical_contact_outcomes` reports whiffs per swing
and the recorded batting results in the [7°, 10°) and [10°, 15°) bands
for fair balls with exit speed at least 45 m/s.

Add the contact-Z window policy as a third full-game trial:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --vertical-contact-comparison --vertical-contact-window > vertical_contact_window_2026.json
```

The third trial applies +4 mm only for pre-trial world-vertical contact
positions in [10, 30) mm. The pre-trial position includes the normal swing
intent offset and is evaluated before the added 4 mm. Reports identify the
policies as `baseline`, `uniform`, and `contact_z_window`. They add slugging
(total bases per at-bat), extra-base hits per plate appearance, official fair
outcomes at [40, 47.5) m/s and [10, 15) degrees, and official home runs at
[20, 30) degrees. All three trials include fielding and baserunning.

To repeat the comparison on three starting seeds independent of the default
set while keeping the same 36 scheduled games per seed:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 113,271,20261109 --vertical-contact-comparison --vertical-contact-window > vertical_contact_window_holdout_2026.json
```

Compare `hr_per_pa` and `doubles_per_pa` for each seed and in the pooled
trial totals. The `vertical_contact_outcomes.by_exit_speed_launch_angle_direction`
table records all official fair outcomes for each joint band. Divide a band's
`double` count by the corresponding trial or seed's `total.pa` to compare its
contribution to the overall doubles rate. Divide by the band's `plays` to
compare how often a fair ball in that band became a double. HLA is relative to
the stadium, with negative angles toward third base and positive angles toward
first base.

To compare the exit-speed-dependent window in full games alongside baseline
and the +4 mm window, use the same holdout seeds as the fixed-swing replay:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 113,271,20261109 --vertical-contact-comparison --vertical-contact-window --vertical-contact-window-ev > vertical_contact_window_ev_games_2026.json
```

The third policy uses the pre-trial contact geometry to calculate exit speed
without consuming random draws. Within [10, 30) mm, it applies +2 mm below
47.5 m/s and +4 mm at or above it. A pre-trial geometric miss keeps +4 mm in
the window. The three policies run fielding and baserunning. Compare official
singles, doubles and home runs per PA, plus `mid_speed_20_to_25_deg` for the
45–47.5 m/s band and `high_ev_home_runs_20_to_25_deg`.

Replay the two contact-window policies on the same swing and the same initial
fielding and baserunning state:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 113,271,20261109 --vertical-contact-paired-fielding > vertical_contact_paired_fielding_2026.json
```

The +4 mm window games supply the pitches, swings and initial play states.
This counterfactual uses the historical automatic ground-rule double award.
The audit branches only where the exit-speed-dependent policy uses +2 mm
and includes the pair if either resulting fair flight has exit speed
[45, 47.5) m/s and launch angle [15, 25) degrees. Both branches use the normal
fielding and baserunning paths. Only the +4 mm result advances the live game.
The paired results estimate the change for these fixed situations.

In `vertical_contact_paired_fielding.total.transitions`, check the
`20_to_25_deg:Double` row for plays that move into `15_to_20_deg:Double`,
become other results, or stay in the same band. Check the other rows for
new doubles in the lower band. Each seed report includes the paired plays,
with ball flight, fielding and runner events for both policies. Set
`SABERBB_DB` as for the other diagnostics.

Pairs with a ground-rule double in either branch include a `fence_audit`.
Compare the first bounce in each branch's `ball` and the signed
`height_above_fence_m` in each fair-fence event. Fence event heights are
measured at the integrator's decision tick, before any reflection. An empty
event list means the flight did not reach a fair fence above ground.

In `total.fence_audit.flat_ground_rule_double_to_ev_direct_catch`, the
opportunity counts refer to the +4 mm branch of the transition. The integrated
path counts evaluate reach and risk before the first bounce or fence contact.
The fielding replay uses the normal estimated path, candidate filters and
error draws from the same post-launch RNG state. The diagnostic leaves the
official game results intact.

Standard games apply the exit-speed-dependent vertical contact window.
Measure world-vertical contact after the intent offset and before the window
shift. Swings in [10, 30) mm get +2 mm below 47.5 m/s of estimated pre-shift
exit speed, and +4 mm at or above 47.5 m/s or on a pre-shift geometric miss.
Swings outside the window get zero additional shift.

The full-game vertical contact comparison still selects each policy
explicitly. The fixed-swing sweep uses zero additional shift for its live
reference games so each replay starts from the uncorrected window input.

A clean direct catch takes precedence in standard games when the projected
trajectory would clear the fence after a bounce. Compare the three contact
policies with this rule on using a separate set of starting seeds:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 503,1009,20261120 --vertical-contact-comparison --vertical-contact-window --vertical-contact-window-ev > vertical_contact_ev_holdout_catch_2026.json
```

Compare doubles and home runs per PA for the pooled trials and each seed.
Each trial reports the catch rule setting and the number of trajectories
that ended in an awarded double or a catch before the bounce.

Compare the ground-rule-double catch rule off and on for each contact policy:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --seeds 113,271,20261109 --vertical-contact-comparison --vertical-contact-window --vertical-contact-window-ev --ground-rule-double-catch-comparison > ground_rule_double_catch_2026.json
```

The rule prioritizes a clean direct catch before the first bounce when the
trajectory would otherwise clear the fence after a bounce. The replay uses
the ordinary fielding resolver. An awarded double keeps the pre-replay
random stream. Pair entries under `vertical_contact_trials` by `policy`
and compare the two `ground_rule_double_catch_enabled` values. The
`ground_rule_double` counts report awarded doubles and actual catches on
qualifying trajectories. Compare `total.doubles_per_pa`, `babip`, `hr_per_pa`
and `runs` to measure the full-game effect. Later plays can diverge when
the rule changes an outcome.

Add the fair-launch audit to compare official outcomes across all exit-speed
and launch-angle bands. The CSV sums the backspin bands and seeds before
dividing by each trial's plate appearances. Rows are ordered by the change in
singles per 100 PA. Sort by `delta_home_runs_per_100_pa` to see the bands where
home runs increased most.

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --vertical-contact-comparison --fair-launch-diagnostics > vertical_contact_launch_2026.json
python tools/diagnostics/vertical_contact_launch_compare.py vertical_contact_launch_2026.json > vertical_contact_launch_2026.csv
```

To check how many of the singles at 40–47.5 m/s and 10–15° could become outs:

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --vertical-contact-comparison --vertical-contact-fielding-diagnostics > vertical_contact_fielding_2026.json
```

Each trial and seed has a `low_line_drive_fielding` report for the half-open
bands [40, 47.5) m/s and [10, 15) degrees. It counts direct catches under the
current, half, and zero catch margins. The full airborne probe also counts
plays where reach was possible only for fielders excluded by the live lane or
distance filter. The first-base model uses the actual ball
control position and time, and tests both a receiver already at first and cover
that starts at ball control. A modeled infield carry can beat the throw. The
combined count deduplicates singles where both a zero-margin catch and the
late-cover first-base play could get an out. These are fixed-play estimates
with game scoring held at the realized result.

## LineDrive intent lift in full games

Normal games apply a +20 mm world-vertical contact offset when a swing has
the selected `LineDrive` intent. `ContactFirst` uses 0 mm. The shift feeds
the existing contact-geometry and flight calculations. It affects newly
simulated games. The diagnostic below can override the standard value for
comparison.


```sh
cargo run --release --example offense_season_check -- --season 2026 --games 36 --line-drive-lift-comparison > line_drive_lift_2026.json
```

Omit `--games` to use the entire schedule for the specified season. To run
only the control and the two shortlisted offsets on that schedule:

```sh
cargo run --release --example offense_season_check -- --season 2026 --line-drive-lift-comparison --line-drive-lift-offsets 0,10,20 > line_drive_lift_full_2026.json
```

Each condition (default 0, +10, +15, +20 mm) uses the same source rosters, schedule
and per-game starting RNG seeds. The trial applies a positive vertical
contact shift before geometry and flight calculation, only on swings with
the existing `LineDrive` intent. The usual player/manager selection decides
when that intent is used. After a result changes, later game states, decisions
and RNG draws may diverge. Results stay in memory and the source DB is read-only.

Each trial reports HR/PA, doubles and triples per PA, runs per game, overall
whiffs per swing, and whiffs per LineDrive swing. The LineDrive swing count
shows how often the intervention was eligible. Whiffs include swinging
third strikes, using the contact result before official scoring. The 0 mm
condition reproduces the previous contact offset, and +20 mm matches the
current standard.

## Paired ContactFirst and LineDrive approaches

Set `SABERBB_DB` to the roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-approach-comparison > contact_approach_2026.json
```

The live control reproduces the selected aim. The other two arms replay
each swing with the current ContactFirst or LineDrive vertical offset
(0 mm or +20 mm). They share the original pitch, swing decision and
pre-contact random state. Contact, the EV-dependent vertical window,
flight, fielding and running are evaluated again. The live baseline
supplies later pitches.

Read `contact_approach_comparison.pooled[*].summary.all` for the matched
population. The intent subgroups describe the original intent. The
adjusted contact type counts distinguish misses, marginal, weak and
solid contact. The direct transition table shows whether the same
swing moves between miss, foul, fair hit, fair non-hit, and interrupted
fair play. The resolved-fair hit rate includes home runs and uses
recorded non-foul outcomes on non-foul flights. See `reports` for
results by seed.

`contact_approach_comparison.contact_launch_profiles.approaches` breaks
down fouls and fair launch angles by adjusted contact type. It shows
how frequent each contact type is among launches and how often its
fair launches are below 40°, from 40° through 50°, or above 50°. The last
band is an angle-based pop-up proxy. A launch ruled foul goes in the
foul column regardless of angle. Fair trajectories without a recorded
batting result contribute to the fair angle bins and are also counted
under `fair_unresolved`. The optional two-strike protection report
includes the same profile for the baseline, trial, and rescued swings.

Within each contact type and the overall row, `launches_by_vla_and_hla_deg`
crosses the three raw vertical angle bands with signed horizontal launch
angle from center field. It shows the center, both sides near the foul
lines, and launches farther outside or back toward the stands. Every
cell counts both fair and foul launches. Those outcomes use the actual
ruling or trajectory, so they can differ from what the initial
horizontal angle alone suggests. The horizontal bins use ±30°, ±45°,
and ±90° as cutoffs. At ±45° the angle is in the outside band.

`contact_approach_comparison.pitch_spin_impact` shows the live arm's
contact-height and high-angle frequencies by pitch type and by
vertical break relative to the predicted pitch. It also counts
`PopUp` classifications with 0%, 10%, 20% (current), and 40% pitch
spin transfer, holding launch angle, collision spin, and the baseline
fair/foul rulings fixed. The sensitivity measures the classification
effect. These fractions are trial values for comparison.

Add `--vertical-prediction-break-comparison` to compare live swings with
the signed vertical prediction break scaled by 0, 0.5, and 1 before bat
control. The trials keep the pitch-location bias, horizontal and timing
inputs, and original batting intent. The example recomputes contact,
flight, and fair/foul. Each pitch-spin group reports
`vertical_prediction_break_replay`, including the paired gains and
losses above 50° relative to the exact live arm.

Use `contact_approach_comparison.paired_contact_quality` to compare the
four pooled contact/miss combinations. In `contact_first_only_contact`,
check how often ContactFirst produces a foul and how much EV it retains.
In `both_contact`, compare the two sets of bat-local offsets and the
adjusted contact-type transitions. Offset means and histograms use all
pairs in each cohort, including the projected offsets of misses. Foul
rates use contacts, and retention uses launches, including fouls. The
retention fraction is the modeled EV after the contact offsets divided
by the modeled pre-offset EV, with zero additional length loss. Use
`retention_launches` as the denominator for the 80% and 95% counts.

`contact_approach_comparison.two_strike_by_location.by_zone` covers all
pitches thrown with two strikes. The normalized distance from the
strike-zone rectangle is zero in the zone, including its boundary.
Distances above zero through 0.15 are grouped separately from farther
outside pitches. Read `live` for pitch counts, including takes, and
swing rates grouped by the plan computed before the swing decision.
Read `paired_swings` to compare the contact outcomes of the two aims
on the same swings within each zone. Whiff, foul, and SolidContact
rates use all swings as the denominator. Foul and SolidContact
can overlap.

To test contact protection on the same two-strike ContactFirst swings,
add `--two-strike-contact-protection`:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-approach-comparison --two-strike-contact-protection > contact_protection_2026.json
```

Read `contact_approach_comparison.two_strike_contact_protection`. The
baseline uses the live ContactFirst swing. The three trials apply an
edge correction of up to 12 mm, reduce correction close to the center
by up to 14 mm, or combine both. These trial amplitudes apply to the
realized bat-local thickness error after the existing aim and vertical
policy. All trials reuse the same pitches and live swing decisions.
The standard contact classifier measures the resulting geometry.
Use the contact-type transition table for weak and marginal contacts,
the rescued-whiff outcomes for foul and fair results, and the paired
retention means for changes from solid to weak or marginal contact.

## Count-based batting intent comparison

Set `SABERBB_DB` to the roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --count-intent-comparison > count_intent_2026.json
```

The two arms run full games from the same rosters, schedule and starting
seeds. The experimental arm samples the batter's existing situational
weights at zero or one strike when the manager leaves the choice to the
batter. It multiplies the LineDrive weight by 1.5 before normalization
as an experimental setting. Two strikes and explicit manager
instructions use the current rule. The independent intent random stream
does not consume gameplay random draws. Play outcomes can change later
situations and counts.

Read `count_intent_comparison.arms[*].total` for batting average, doubles
and home runs per PA. The `by_strikes` entries are indexed 0, 1 and 2 by
the pre-pitch strike count. They give intent rates per swing overall and
when the manager delegates, plus a joint exit-speed (m/s) and vertical
launch-angle (degrees) histogram for recorded fair launches. Individual
seed results are under `reports`.

## ContactFirst and LineDrive aim comparison

Set `SABERBB_DB` to the roster and schedule database, then run:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --intent-aim-comparison > intent_aim_2026.json
```

The four settings use absolute world-vertical contact offsets in millimeters.
The baseline uses ContactFirst 0 and LineDrive +20. The alternatives change
ContactFirst to +8, LineDrive to +32, or both. Set `--contact-first-aim-mm`
and `--line-drive-aim-mm` to change the alternate values. Set one of them
to its baseline value for a comparison of the other intent alone.

Under `intent_aim_comparison.paired_swings.pooled`, compare `all`,
`contact_first` and `line_drive`. Each setting replays the same live
swings with the selected intent, pitch, starting defense, runners, and
random state held fixed. The normal contact window is recomputed for the
new aim. Counts and rates for whiffs, fouls, and fair launch bands use all
swings. `baseline_hard_low_single_destinations` shows the alternate launch
band and official batting result for each original hard low-angle single.

To isolate ContactFirst at 0 versus +8 mm with LineDrive held at +20 mm:

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --intent-aim-comparison --contact-first-aim-mm 8 --line-drive-aim-mm 20 > contact_first_aim_2026.json
```

Compare `baseline.contact_first` and `contact_first_only.contact_first`
inside `paired_swings.pooled`. The `fair_launch_angle_distribution`
counts all non-foul flights by angle and reports their shares within that
arm. The `baseline_5_to_10_deg_single_destinations` table keeps the same
baseline singles at all exit speeds and groups each replay by batting
result and trial angle band, foul flight or no launch. The paired
`line_drive` reports provide a control.

Read `hard_5_to_15_deg_infield` under each paired-swing intent to compare
the four 2.5° angle bands for fair in-park balls at EV of at least 45 m/s.
The report counts the actual selected fielder and handling location
relative to the 50 m infield radius. A separate scan uses the fielding
trajectory estimate up to its first 50 m crossing or known outfielder
touch, whichever comes first. It reports reach
under the live candidate filters and sampling grid, then with relaxed
filters and a 10 ms grid. The scan assumes clean handling and applies
the live air-risk margin. Look at `outfield_singles_by_infield_reach` to
see how many outfield singles had a reachable point. First-bounce
positions are projected, even when an earlier catch ended the play.
The paired transition tables include swings that enter or leave the
target bands and record their batting ruling and fielding location.

`intent_aim_comparison.full_games` reports BA, BABIP, singles per PA and
home runs per PA by setting and seed. These games share the schedule,
rosters and starting seeds. Later plays can diverge as results change.
The tool reads the source database and runs new games in memory.

## ContactFirst exit-speed comparison

Set `SABERBB_DB` to the same roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-first-ev-comparison > contact_first_ev_2026.json
```

The comparison takes fair ContactFirst launches at or above 45 m/s from
the baseline games. Each replay keeps the launch angles, spin, ballpark,
fielders, runners and post-launch random state. It reintegrates the
flight at 2, 4 or 6 m/s below the original speed and resolves the play
through normal fielding and baserunning. Use `--exit-speed-reductions-ms`
to pass a different comma-separated list. Each reduction uses the same
baseline contacts, even when the reduced speed falls below 45 m/s.

Under `contact_first_ev_comparison.pooled`, read the totals and original
launch-angle bands for each reduction. Check `OutfieldSingle` in
`baseline_to_trial`, batter outs at first, projected first bounces and
extra-base hits. The baseline supplies all later pitches and situations.
The rates are paired-play rates for these hard contacts.

## ContactFirst exit-speed terms

Set `SABERBB_DB` to the same roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-first-ev-terms > contact_first_ev_terms_2026.json
```

`contact_first_ev_terms.pooled` reports all fair ContactFirst launches
and the original high-EV subset in each launch-angle band. The
`target_5_to_10_deg` summary covers the two bands together. The ordered
terms add to the recorded EV, starting with pitch speed and the
32.5 m/s reference bat at neutral power and timing depth. The report then
adds the effects of actual bat speed, swing power, timing depth and the
thickness and length factors in that order.

Read `one_at_a_time` for changes to mean EV and crossings of the 45 m/s
threshold. Removing timing depth changes the bat transfer coefficient.
Removing timing from geometry changes the contact offsets on the bat.
Geometric misses and missing inputs are shown separately. These
sensitivities use the original contacts and angles as the comparison
population and measure EV before flight or fielding.

## ContactFirst swing-speed comparison

Set `SABERBB_DB` to the same roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-first-swing-speed-comparison > contact_first_swing_speed_2026.json
```

For each live swing, replay contact geometry, collision, flight, fielding
and baserunning at 100%, 97% and 94% of the player's bat speed. The speed
multiplier applies only to ContactFirst. Each arm starts from the same pitch,
intent, game situation and pre-contact random state. Later pitches use the
live baseline.

In `contact_first_swing_speed_comparison.pooled[*].summary.contact_first`,
`singles_5_to_10_deg` counts singles hit at 5° inclusive to 10° exclusive
at any exit speed. `hard_5_to_15_deg_infield` breaks down balls at or above
45 m/s, including the two sub-bands between 5° and 10°. Check `by_swing_band`
for whiffs and fouls, and `doubles`, `triples` and `home_runs` for extra-base
hits. Rates use all swings in the corresponding intent group. Per-seed
results are available under `reports`.

## Pitch and bat timing geometry comparison

Set `SABERBB_DB` to the roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --pitch-bat-timing-comparison > pitch_bat_timing_2026.json
```

The six paired arms combine current ContactFirst aim, an 8 mm undercut,
or a 10° steeper bat attack with either live geometry or an additional
vertical displacement from signed timing error. The displacement uses
the crossing of local straight-line paths in the vertical plane, with
the incoming pitch velocity at the plate and the trial bat attack angle.
Equal path slopes or zero timing error add no displacement. The existing
horizontal timing term stays in place. LineDrive keeps its live aim and
attack in every arm and receives the same timing geometry in the three
arms that enable it. Replays do not affect subsequent pitches.

In `pitch_bat_timing_comparison.pooled`, compare each `trial` with its
counterpart at the other value of `use_path_mismatch`. Use the
ContactFirst summary's whiff rate, `retention_at_least_80_pct_per_swing`,
`retention_at_least_95_pct_per_swing`, `outfield_direct_outs_per_swing`
and `home_runs_per_swing`. Retention uses the simulator's pre-offset EV,
counts foul launches as well, and uses all swings as the rate denominator.
An outfield direct out is a recorded batting out on a clean catch in the
air by an outfielder. The same counts by seed are in `reports`.

`pitch_bat_timing_comparison.vertical_alignment_by_swing_outcome`
compares arms 0 and 3, with live aim and attack angle in both. For each
outcome it counts signed vertical alignment relative to the ±50.8 mm
Statcast cutoff, including projected swing misses and separating
unresolved fair flights. The offset is evaluated at the modeled contact
point. Statcast uses its tracked closest approach. The report also
counts swings entering or leaving the below-ball band and raw launch
angles above 50°.

Add `--downward-timing-error-comparison` to run a four-arm comparison
at the live aim and attack angle. It uses the live control, normal
signed timing height, and trials that amplify only the component below
the ball by 1.5 or 2. The pitch, swing decision, and negative or zero
timing height stay fixed across the three timing-height arms. The
`vertical_alignment_by_swing_outcome` entries compare each trial to
the same live control. Compare their `with_timing_height` rows at 1x,
1.5x, and 2x to isolate the one-sided amplification.

Each alignment summary has a `below_ball_whiff_geometry` section for
swings that missed while the bat was more than 50.8 mm below the ball
reference. Misses are grouped by which bat-local limit they exceed
(160 mm along the bat, 70 mm across it). Joint bins show excess beyond
each limit, with upper edges at 5, 10, and 20 mm. Use
`thickness_only_within_5_mm` and `thickness_only_within_10_mm` to count
near misses with length still within the contact window.

## ContactFirst vertical bat control comparison

Set `SABERBB_DB` to the roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --vertical-bat-control-comparison > vertical_bat_control_2026.json
```

The live control verifies the replay. The other three arms enable
pitch–bat timing geometry with the current approach, with +10° of
ContactFirst attack, or with +10° and a one-point reduction in the
`bat_control` used for vertical pitch-offset correction. Horizontal and
timing correction, the stored player skill, and the swing decision all
use their live values. The reduced skill is an experimental dose chosen
before contact; the resulting launch angle has no role in selecting it.

Compare pooled and per-seed ContactFirst results for the two +10° arms.
`plus_ten_extra_base_hit_destinations` follows all ContactFirst doubles
and home runs from the +10° control to their outcomes with reduced
vertical correction. The live baseline supplies the later pitches.

To check whether extra doubles narrowly missed becoming home runs, read
`double_fence_diagnostics` under each arm's `summary`. It includes
official doubles awarded after clearing the fence on a bounce, doubles
that hit the wall before or after bouncing, clean fielding before a
projected wall hit, and doubles with no projected wall hit. Each category
reports launch angles and the radial distance from the recorded bounce
or pickup point to the fence on the same bearing when available. The
airborne wall shortfall uses ball height at the first simulated wall
event. An absent pickup or bounce is omitted from its histogram.

## Fixed-contact length retention comparison

Set `SABERBB_DB` to the same roster and schedule database.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --games 36 --contact-length-comparison > contact_length_2026.json
```

The comparison replays the same realized contacts for both batting intents.
The alternative curves multiply the current length-direction retention by an
additional factor that equals 1 through 2 cm, decreases smoothly to 0.80
or 0.65 at 10 cm and stays there farther out. The center, contact
classification, bat speed, launch direction and spin are fixed.
Only exit speed changes at launch. The replay then resolves flight,
fielding and baserunning with the normal rules. Later pitches follow the
live baseline.

Under `contact_length_comparison.pooled`, compare
`baseline_fair_retention_by_angle_deg` for the baseline fair-contact cohort.
The bins have 5-percentage-point widths, with 100% included in the 95 bin.
Retention is the product of the thickness and length terms. Compare
`hard_fair_5_to_10_deg` (at least 45 m/s), `singles_5_to_10_deg` (all
exit speeds), and `home_runs` in the same summary. Counts are available for
each intent and for all swings combined. Per-seed results are under `reports`.

## Frozen-contact attack-angle ablation

Run the live Rust trajectory calculation on saved positive-EV batting records,
then vary only the sampled batter-type attack-angle contribution:

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example attack_angle_ablation -- --season 2026 > attack_angle_ablation.json
# Start with the reported 441-HR batter for a smaller, faster comparison:
cargo run --release --example attack_angle_ablation -- --season 2026 --batter-id 7097 > attack_angle_7097.json
```

The output compares baseline, half the AggressiveFreeSwinger bonus, zero that
bonus, and zero all batter-type bonuses. Counts, mean launch angles, mean final
trajectory distances and outcome transition tables are provided for the total,
each batter type and each batter. `source_counts.raw_hr` covers every batting
record, allowing missing positive-EV HR records to be noticed. The comparison
cohort consists of positive-EV records, including fouls.

The baseline must reproduce the saved outbound result, final distance/angle and
time before a record can enter any scenario. Spin is reconstructed using the
same function as live simulation. EV, launch HLA, spin, contact geometry, stadium
(including a saved custom fence) and default wind stay fixed. The actual sampled
angle bonus is inferred by subtracting the shared contact-deflection and dynamic
attack-angle terms from saved VLA; no new random numbers are drawn. This assumes
that the batter's current base attack angle and type match their historical
values. Zero residuals are valid for records made after removal of the direct
bonus. Nonzero legacy residuals must be within 0.5–1.5 times the historical nominal
modifier, but this check cannot prove that the
player has never been edited. Older/missing inputs, baseline mismatches and
trajectory failures are counted in `exclusions`, with example record IDs.

Compare scenario HR counts only within the same `comparable_contacts` pool;
excluded records are not zero-HR outcomes. `comparison_available=false` means
there is no valid comparison. This is a read-only, frozen-contact experiment:
it does not replay pitching, batting decisions, fielding, running or innings,
and does not predict counterfactual BA/ERA or full-season HR totals. Final
trajectory distance includes ground rolling or fence termination and is not
unrestricted airborne carry. No live simulation coefficients are changed.

On the isolated 27-game development fixture, all 2,209 contacts reproduced their
baseline (no exclusions): 180 HR at baseline, 45 with half the aggressive bonus,
25 with no aggressive bonus, and 14 with no type bonus. These are development
fixture results, not estimates for another database's 441-HR batter.

## Live removal of direct batter-type angle bonuses

Live swing execution no longer adds the historical batter-type offsets (10° for
AggressiveFreeSwinger, 2° for ClassicAnalyst, 3° for GameManager). A batter's own
base attack angle and course-dependent dynamic angle remain. The historical RNG
draw is still consumed so removing this term does not independently shift the
random stream at that point. Player/manager preferences, intent selection and
other type-dependent decisions remain in place. Intent execution/collision
responses are still shadow diagnostics, not the live result generator.

Saved results are preserved; the change affects newly simulated games. Use the
read-only full-game check to evaluate a fresh run without resetting your DB:

```sh
export SABERBB_DB="/path/to/saberbb.db"
# Quick check, three seeds:
cargo run --release --example offense_season_check -- --season 2026 --games 36 > offense_season_check.json
# 360 league games (120 per team in a six-team balanced schedule), three seeds:
cargo run --release --example offense_season_check -- --season 2026 --games 360 > offense_season_360.json
```

Omit `--games` to run every scheduled game of that season, completed or pending.
The checker reads current rosters, managers, stadium settings and the requested
schedule; it does not reproduce historical lineups or unknown historical seeds.
Each game starts from its frozen input and a seed derived from the master seed
and game ID, using the same full simulation loop as ordinary play. It does not
save results, advance the cursor or collect contact-state diagnostics. Failure
aborts the run rather than accepting a partial summary. Progress goes to stderr;
JSON goes to stdout. Input and engine hashes identify what was compared.

The reports include batting average, HR/PA, runs, hits by type, strikeouts,
recorded pitching outs, non-strikeout outs, HR leaders and team totals. The RA9
reference uses runs allowed * 27 / recorded outs; earned runs are not recorded.
Non-strikeout outs include baserunning outs. Compare before/after runs only with
matching input hashes, game counts and seed lists. Different outcomes naturally
change subsequent random consumption and plate appearances. Do not combine old
saved statistics and newly generated statistics as one calibration comparison.

See [the full-game comparison and remaining calibration issues](diagnostics/type_angle_bonus_removal.md) for the 360-game, three-seed development check.

## Ball-in-play quality and conversion audit

Append `--bip-diagnostics` to the full-game check to separate contact quality,
fielding paths and running/throwing timings without changing game outcomes:

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --games 36 --bip-diagnostics > bip_audit_36.json
# Full comparison on your current roster, three default seeds:
cargo run --release --example offense_season_check -- --season 2026 --games 360 --bip-diagnostics > bip_audit_360.json
```

Each seed report gains `bip_diagnostics`, including an all-contact quality/foul/HR funnel and per-play outcome counts and hit rates
by engine trajectory, EV (m/s), VLA, contact quality, fielding position, selection
path, catch type and error, plus a joint trajectory/EV/VLA table. Table groups partition
the same terminal BIP population (Single/Double/Triple/Out/FC/DP). Home runs,
strikeouts and nonterminal fouls are excluded. Automatic ground-rule doubles
remain in the denominator and have their own coverage count; missing fielding
records are not mislabeled as zero-time plays. A double play counts as one BIP,
not two outs.

Timing summaries carry their own sample counts; absent values are never replaced
by zero. `target_runner_margin_sec` compares the recorded defense/runner times
only for a known target with positive runner time; it may be a lead runner, not
the batter. Batter first-base times include the live acceleration lag. The
second/third no-lag times deliberately match the current outfield RunningPlan
thresholds, and plan-versus-attempt lag summaries expose the difference from
actual timed attempts. A single followed by the batter being tagged out while
stretching to second is tracked separately from possible classification errors.

The audit includes bounded examples (first four per flag) with game/count IDs,
fielding/running records, relevant batter times and candidate coverage. Air probe
success is a counterfactual search result, not a guaranteed catch. Catch positions
are reconstructed only for error-free DirectFly/BounceCatch records using the
same coarse estimator as fielding; FinalPickup and errors are excluded because
handling delay obscures the interception instant. Final-versus-catch distances
and straight-line distances to the recorded throw target are diagnostic geometry,
not corrected throw times or counterfactual safe/out decisions.

This is an observer over completed GameResult records: no new RNG, no new contact
logging, no DB writes, and no changes to physics, running or fielding coefficients.
A missing flag key means zero occurrences; samples are illustrative, not randomly
representative. See [BIP diagnostic findings](diagnostics/bip_conversion_audit.md)
for coverage, parity checks and the initial development fixture findings.

For a frozen-contact HLA component comparison and same-target throw-origin timing
comparison, add `--contact-direction-diagnostics` alongside `--bip-diagnostics`.
See [definitions, limitations and running clock correction](diagnostics/contact_direction_audit.md).

## Frozen-contact moving-bat comparison

Compare the recorded live outcome with stationary/moving normal and full finite
collision responses, including HLA-only sensitivity and common-contact controls:

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --games 360 --moving-collision-diagnostics > moving_collision_360.json
```

This observer retains the live contact cohort, saves no results/contact states,
and reports model exclusions and separate matched denominators. The legacy 3-D
pose is a documented proxy, not a measured state. See [model assumptions, spin
projection and output definitions](diagnostics/moving_collision_audit.md).

## Selected Intent forward 3-D path

Compare live contact/miss labels with the selected Intent's existing execution
and 3-D contact search, then aggregate its finite collision/flight response:

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --games 360 --selected-intent-diagnostics > selected_intent_3d_360.json
```

This flag collects raw shadow states for one game at a time in memory and saves
none to the database. It includes legacy misses, separates unresolved searches
and model exclusions, and preserves ordinary results. See [cohorts, assumptions
and validation](diagnostics/selected_intent_3d_audit.md).

## Fixed-launch flight and ground-validity checks

Run a database-free comparison of live flight, a measurement-fitted published
reference, drag/lift controls, spin-decay sensitivity and vacuum:

```sh
cargo run --release --example flight_audit > flight_audit.json
```

The selected-Intent audit now also reports below-ground/sphere-intersection
counts, reference-to-contact height transitions, separate ground-clear outcomes
and dedicated examples. Ground checks do not remove outcomes. Published spin-dependent
drag is now the gameplay default; lift and contact models are unchanged. See
[reference assumptions, controls and findings](diagnostics/flight_and_ground_validity.md).

## Paired drag comparison

The default trajectory uses Nathan (2017) spin-dependent drag with the existing
lift model. Compare seeded full games with the historical drag control:

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --games 360 --selected-intent-diagnostics --legacy-flight-drag > drag_legacy_360.json
cargo run --release --example offense_season_check -- --season 2026 --games 360 --selected-intent-diagnostics > drag_published_360.json
```

Both commands use seeds 7,42,20261108 and never save results or contact states.
Check matching input hashes before comparing full-game totals. Game paths diverge
after changed outcomes; `selected_intent_diagnostics.drag_comparison` separately
replays identical selected collision outputs under both drag laws, with shared
paired denominators, explicit failures and outbound transitions. This is a shadow
trajectory comparison, not an alternate season's home-run count. See
[drag change, units, scope and validation](diagnostics/spin_dependent_drag.md).

## FinalPickup timing and throw-origin audit

The BIP observer also audits the existing FinalPickup coverage path. It captures
fresh in-memory pickup instants/positions, handling delays and already-consumed
handling draws, then reproduces the search and completion clock without RNG.
Candidate filters and ordinary pickup search/handling are unchanged. Safety
fallbacks now wait until the fielder can reach the stopped ball before applying
the existing one-second handling delay; this can change the selected handler.

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --games 360 --bip-diagnostics > final_pickup_timing_360.json
```

Read `bip_diagnostics.throw_origin_counterfactual.final_pickup`. Timing checks
must reproduce before comparing same-target throws from the recorded pickup
position. Missing older snapshots remain missing, and safety fallbacks stay
explicit. These are fixed-target timing sensitivities, not alternate game results.
See [fields, limitations and validation](diagnostics/final_pickup_timing.md).

## Reachable FinalPickup safety fallback

A bounded pickup-search failure no longer returns ball-end-time+1 for a distant
fielder. Fresh snapshots record `fallback_policy=reachable_arrival`; the clock is
`max(ball.total_time, preparation + movement / speed) + 1 second`. Normal pickup
search, handling delays and random draws are unchanged. Missing policy fields on
historical snapshots decode as `legacy_ball_end`, so the diagnostic can still
reproduce the earlier report. The pickup diagnostic source is now v2.

```sh
cargo run --release --example offense_season_check -- --season 2026 --games 360 --bip-diagnostics > fallback_fixed_360.json
```

Set SABERBB_DB first. Compare the same input hash/schedule/seeds with the previous
`final_pickup_timing_360.json`. Outcomes may change; this is a timing correction,
not offensive-balance calibration. See the [fallback correction and tests](diagnostics/final_pickup_timing.md#reachable-fallback-correction).

## Paired batter ability comparison

Use the database containing both players, or make a compact copy with
`tools/diagnostics/export_preseason_db.py`. The comparison reads the roster,
simulation settings and regular-season schedule, then generates fresh seeded
games. It reads recorded pregame history when available. Use a preseason copy
to start with empty history. For a played database, the statistics cache must
be current. Game results stay in memory.

```sh
export SABERBB_DB="/path/to/saberbb.db"
cargo run --release --example offense_season_check -- --season 2026 --paired-batter-abilities 909 938 > paired_batter_abilities_2026.json
```

Within each batter's swings, replace swing speed, bat control and attack angle
one at a time with the other batter's value. Every replay starts from the same
pitch and pre-swing random state, with the same swing decision, batting intent,
count, defense and runners. Swing speed uses the active bonus and cap. The
bat-control swap keeps the recipient's swing timing, including its legacy
fallback. This measures the effect during the swing and the resulting play.
Swing decisions and subsequent pitches remain fixed.

Rows report pitch and swing counts by plate-height band and seed. Compare
`hard_air_balls / swings` for fair balls at least 45 m/s and 25° to under 45°,
and `non_home_run_hits / (fair_balls - home_runs)` for hits on other fair balls.
Use the same denominator and the same batter when comparing swaps. These
per-pitch results do not estimate alternate season totals.

### Diagnose league BABIP from saved fielding decisions

With `SABERBB_DB` pointing to the season database, run the read-only report:

```sh
python tools/diagnostics/offense_audit.py --season 2026 --league-batting --babip-fielding > babip_fielding_2026.json
```

Start with `babip_fielding.groups.angle` and `ev_angle`. Each breakdown counts
the same non-HR balls in play as the league report, including sacrifice flies.
A band's contribution is its hits divided by league BIP. Sum within a single
breakdown only. High contribution can reflect frequent contact, a high hit
rate, or both. It does not measure excess hits relative to a target league.

For low trajectories, compare `angle_path`, `angle_projected_bounce_m` and
`first_throw_late_s`. A positive time means the recorded play to first was
late. Plays targeting other bases are not races to first. For high trajectories
separate airborne fence contacts, direct catches, and pickups after a bounce.
Projected first bounce times may extend past a catch. Position means the
first recorded handler, not the initial defensive alignment.

Use `path_air_probe`, `angle_infield_probe` (including pitcher and catcher) and
`angle_outfield_probe` to compare the independent fine trajectory scan with
the actual search. A viable sample means the player could reach a catchable
height with the required time margin. A filtered candidate merits inspection,
but does not guarantee a catch. A late air probe says nothing about whether
a ground ball could be stopped after bouncing. Missing probes stay unknown.
Use `hit_examples_by_path` to locate individual games and counts for replay.

### Paired airborne candidate filters

Set `SABERBB_DB` to the season database. The command reads regular-season
schedules and saved pregame inputs without saving games. Omit `--games` for
the full schedule, or add `--games 3` for a smoke test.

```sh
cargo run --locked --release --example offense_season_check -- --season 2026 --seeds 73,101,20261204 --candidate-filter-comparison > candidate_filters_2026.json
```

Each scheduled simulation generates new contacts. For a given swing the four
arms share the trajectory, fielders, runners and initial random state. The
`both` arm must agree with live batting and air-out results. Only its scheduled
result advances the game. Changes are measured relative to `legacy` on that
same set of contacts. Earlier reports called the old baseline `current` and
advanced games with it, so even identical seeds may now generate different
contacts. Use separate season simulations to compare cumulative effects.

* `legacy` keeps the previous search including the 2° supplemental outfield allowance.
* `direction` admits additional fielders outside the angle lane if distance permits.
* `distance` admits additional fielders beyond the ball's final radius within the lane.
* `both` is the scheduled default and admits players failing one or both checks.

Additional searches cover all positions and require a viable fine air probe.
The normal airborne interception and error checks still apply. Ordinary
searches, existing air attempts and ground pickup rules retain priority.
Compare `paired_babip`, `pooled.totals`, `pooled.by_angle` and `pooled.by_ev_ms`.
Check matched BIP against each seed's `all_bip` for coverage (e.g. bunts can
bypass the swing replay). `changes` counts batting-result transitions.
`hit_to_air_out` excludes other ways to lose a hit. Example counts refer to
seeded simulations, not the original saved play numbers.

## Third-base opportunities on saved doubles

Set `SABERBB_DB` to the existing season database. This command opens a read-only
snapshot and needs no new games.

```sh
cargo run --locked --release --example triple_opportunities -- --season 2026 > triple_opportunities_20261212.json
```

Check that `doubles` equals `ground_rule` + `missing_or_non_outfield` + `modeled.n`.
The diagnostic needs the saved fielding candidates, throw positions and running
events. It assumes the current scheduled outfield transfer adjustment and roster
skills. It infers running speed from batter arrival at second where possible.
Check `returned_to_second.second_residual_over_0_1s` for timing discrepancies
over 100 ms. Fatigue, injuries and roster changes can affect close calls.

* `clear` excludes another runner recorded at third and batters already targeted
  there. This uses the recorded outcome as a proxy for base availability.
* `beat_fastest_clear` requires beating both a direct throw and a relay to third.
  Positive lead is the runner's advantage in seconds. Compare against
  `beat_direct_clear`, `clear_if_relay_also_tags` and the delay sweep.
* `beat_via_second_clear` uses only `via_second_clear_n` plays. It assumes a
  second throw begins at the recorded defense time at second, including any
  touch time already charged there. The recorded target can differ from the
  initial target used for the batter's decision.

These are timing comparisons conditional on saved doubles. They do not predict
triple totals or replay alternative choices, errors or runner interactions.

For nine-player movement and relay timing comparisons, see [守備フォーメーションと到達時間](fielding_formation.md).
