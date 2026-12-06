# Batter adaptation to a pitch mix

The scheduled simulation supports four modes under **Management > Balance Settings > Batter pitch adaptation**.
The default, `off`, uses the unadjusted repertoire and ordinary pitch tracking.

| Value | Pre-pitch prediction | Familiarity after release |
|---|---|---|
| `off` | Repertoire weights | Ordinary observation |
| `prediction` | Repertoire weights updated with observed pitch types | Ordinary observation |
| `familiarity` | Repertoire weights | More precise perception of familiar breaking pitches |
| `both` | Repertoire weights updated with observed pitch types | More precise perception of familiar breaking pitches |

History is collected for each batter and pitcher pair across plate appearances
in a game. Taken pitches count. Pitchouts, pickoffs and balks without a pitch
do not count. The current pitch is recorded after its outcome, so it cannot
affect its own pre-pitch prediction. The batter's prior is the same repertoire
distribution as before, with weight equivalent to six pitches. Each observed
pitch adds one to its type's weight. Location prediction keeps the existing
distribution. The expected pitch still uses one draw from the distribution.

The selected pitch type supplies a reference speed, spin rate, spin axis, and
spin efficiency from the stock pitch-generation means. The reference uses the
league fastball speed and the pitcher's handedness and arm slot. After release,
the batter updates horizontal and vertical curvature using three noisy early
positions. The last sample leaves a 100 ms adjustment lead before swing
commitment in the model. Batting eye affects position precision. The observed curvature is
weighted by its uncertainty, leaving a residual that flows into swing contact.
An unexpected amount of break can remain even when the batter reads the right
pitch type. The timing observation setting controls longitudinal estimation
independently.

Familiarity uses earlier observations of cutters, curves, sliders and splitters
to lower position noise during tracking and timing observation, subject to the
respective noise floors. When timing observation is off, familiarity reduces
the timing prediction error before adding location bias. Four previous pitches
give half of the maximum 30% reduction in the skill-dependent noise.

## Compare on a fixed schedule

Copy an unplayed DB once for each arm. Set `SABERBB_DB` to the selected copy
and open **Management > Balance Settings**. Set the same scheduled game seed
for each arm, select the batter adaptation mode under test, and save. Keep the
other settings identical. The standard schedule has
three games per team per round, so 141 games per team take 47 rounds:

```sh
cargo run --release --locked -- --process 47 &&
  python3 tools/diagnostics/pitch_control_audit.py --season 2026 --count-margins --count-endings
```

For a custom schedule, use the number of pending rounds for the season.
The CLI accepts at most 127 rounds per invocation.

To share a compact replay input, point `SABERBB_DB` at the source DB and run:

```sh
python3 tools/diagnostics/export_preseason_db.py --season 2026 --output saberbb_preseason_2026.sqlite
```

The source is read-only. The export keeps the current roster, managers,
stadiums, saved balance settings, and regular-season schedule for the selected season, with games
marked unplayed. Its result and workload histories start empty. Prefer a
preseason source if players or managers changed during the season. Use the
same simulation config for all arms, apart from the mode being compared.

Compare qualified pitcher counts below 1.00 and 2.00 ERA, team ERA, and whiff
rates in the strike zone. Check the original high-curve pitchers by ID even
when they drop out of the ERA leaders. The same game seed aligns the starting
random stream. Later matchups and draws can diverge as game results change.
