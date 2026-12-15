# Pitching usage comparison

Set `SABERBB_DB` to the source SQLite file. From the repository root, run
`python tools/diagnostics/pitching_usage_comparison.py --season 2026 --seed 42`.
Use `--jobs 2` to run two copies at once, allowing disk space for each full
season. Use `--observed-only` to read completed games without building or
simulating. The audit requires current statistical caches and workload logs.

The comparison builds the CLI with the roster-trials feature, exports current
players, managers, settings and the regular schedule, then processes only
temporary databases. Existing rainouts and makeup dates are preserved.
All cases start with empty workload, statistics, manual assignments and move
history. They use the same game-specific seeds. A different lineup or pitching
change can change the subsequent sequence of random draws.

| Case | Active limit | Game limit | Automatic moves | Pitching policy |
| --- | --- | --- | --- | --- |
| A | None | None | No | Legacy |
| B | 31 | None | No | Legacy |
| C | 31 | 26 | No | Legacy |
| D | 31 | 26 | Yes | Legacy |
| E | 31 | 26 | Yes | Automatic roles |

These are controlled variants of the current engine. E changes both bench
selection and substitution decisions. Repeat with multiple seeds to estimate
variation. The comparison does not recreate previous releases.

- `top_nine_pa_share` is the share of league PA taken by each team's nine
  most frequent batters combined.
- `starters` and `relievers` count distinct pitchers over the season. A player
  can appear in both groups. `max_relief` counts relief appearances by the
  most frequently used reliever.
- `splits` groups entire appearances by entering fatigue, including pickoffs
  and stamina-dependent recovery. Bands are below 25%, 25% to below 50%,
  and at least 50%. Rest is full calendar days since the preceding appearance
  in any role. Innings are decimal (outs divided by three).
- `pitch_exposure` groups individual pitches by workload before release
  (up to 50%, above 50% to below 100%, and at least 100%). HR rates here use
  pitches as the denominator. This describes exposure, not a causal estimate
  of the fatigue penalty. Observed reports reconstruct workload from the
  selected regular season only.

## Bullpen policies

Run `python tools/diagnostics/pitching_usage_comparison.py --season 2026 --policies --jobs 3`
for three copies of case E. All managers in each copy use the same policy.
The bullpen section counts warm-ups without appearances and relief outings
on the third and fourth or later consecutive days, grouped by tactical role.
Role-enabled games record actual pregame load in game_bullpen. Pitch exposure
adds the warm-up to that load. Official pitches and appearances stay unchanged.

For tuning, a reliever costs ten pitch equivalents in preparation, including
any earlier six-equivalent warm-up. Automatic managers may prepare one arm at
two outs in a tied game or a lead of up to three from the sixth inning. A
manual substitution also incurs the ten-equivalent cost. Preparation does
not count as an appearance for consecutive-day checks. Each prior consecutive
day shifts 15% of today's workload into a slower recovery component, plus half
of entering fatigue above 20%, capped at a combined 60%. The slower component
has 2.5 times the usual half-life. Injury risk uses the extra workload and a
multiplier of 1 + 1.5 times that share. These are simulation assumptions.

## Bat-side contribution to exit speed

With `SABERBB_DB` pointing to the source database, run
`python tools/diagnostics/pitching_usage_comparison.py --season 2026 --bat-transfer --seed 42 --jobs 3`.
Each case changes only the bat-side contribution to exit speed (1.00, 0.99,
0.98). The six batting attribute multipliers and pitching policy are shared
across cases. The simulation uses the saved automatic role switch and manager
policies, or modern defaults if settings have never been saved. As in the
roster trials, individual assignments and registrations start empty.

To test an additional upper-tail adjustment, append `--eye-cap 1.10` with a
full saved batting profile. This fourth case uses 0.99 and caps batting eye
after the multiplier and offset. Compare it to 0.99 alone. No changes are
written to the source. Repeat with additional seeds. Inspect
`splits.all.avg`, `splits.all.era`, `splits.all.hr`, `top_hr`, `top_avg`,
`top_avg_id`, and `qualified_400`. The batting leader and .400 counts use
unrounded averages and each team's completed regular games.
