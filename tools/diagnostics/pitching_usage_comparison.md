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
