# Registration, injury and pitcher workload audit

Set `SABERBB_DB` to the SQLite database used for the season. From the repository root, run

```sh
python tools/diagnostics/roster_audit.py --season 2026 --output roster_audit_2026.json
```

The script uses only the Python standard library. It opens one read-only transaction, reads completed regular games and does not simulate or rebuild any games. Omit `--output` for stdout. The JSON contains team names and numeric player IDs. Check `warnings` and `pitching.coverage` before interpreting older databases.

## Transactions

- `total`, `teams` and `by_strategy` give both directions by reason and promotions per 100 team games. Strategy attribution uses the current manager assignment and the game's fallback for unset strategies. Past manager changes cannot be reconstructed. Manual moves are included between the first and last completed dates inclusive. Compare `game_linked_promotions` to the pitching usage report.
- `active_days` and `farm_days` use calendar differences for completed, adjacent opposite moves within a team and player. Initial and unfinished stays are excluded. A retirement ends an active stay and cannot start a return cycle.
- `players` counts round trips from removal to promotion. Each `returns` entry includes both reasons, the next removal if observed, and timing. `day_10_then_performance_removal` counts a performance removal, return exactly ten days later for any reason, and another performance removal as the next move within the observed season. Inspect `days_to_next_removal` for how long the player stayed up.
- For position players with a batting cache and game-linked moves, the 14-day regressed OPS adjustment is reconstructed before each game. These values describe only the 14-day component. The roster review also evaluates approximately 50 PA in the current stint (at most 60 days), and a performance penalty decays with a 21-day half-life while on the farm. Zero PA gives a neutral 14-day adjustment. This does not imply farm performance improved. Pitcher evaluations instead use season runs and outs.
- `call_up_usage` groups game-linked position-player promotions by games with at least one PA (zero, one, two or more) from promotion through day nine inclusive. It counts the promotion game, stops before the next transaction and excludes manual promotions. Manual removals are treated as start of day. The histogram excludes incomplete windows at the end of the observed season. Details and the count of promotions with a PA in the promotion game (`promotion_game_pa`) include those windows. `days_to_first_pa` is null when no PA is observed in the window. This measures actual usage, including injured or tired players who may lose priority. A missing batting history or position table yields null. Use a complete batting cache.

## Farm decisions

Check `transactions.farm_audit.recorded` and `missing` first. Only automatic promotions saved by a build with decision tracking have snapshots. The new table is created when saving moves. An existing season can continue without setup. Old decisions cannot be recovered by rebuilding stats. Manual moves are excluded from the denominator.

Each entry in `details` describes one promotion. The manager evaluates the same roster again with every remaining reserve's farm adjustment and breakout eligibility disabled. This holds today's training effect, injuries, fatigue and earlier moves fixed. It tests the immediate decision only. It cannot measure suppressed promotions or predict a different season.

- `effects` counts outcomes without farm results. `no_move` means the manager would have made no move, `different_player` means another reserve would have been selected, `different_removal` means the same reserve would have replaced someone else, and `same_players` means both player IDs match. See `without_farm` for IDs and reason.
- `group_rank` and `group_rank_without_farm` rank the promoted player by score among healthy, unlocked reserves in the same primary group before swap-specific checks such as coverage. Ties use ascending player ID. A rank of one alone does not guarantee a promotion.
- `farm` contains the rolling estimates used at selection. Batters have PA, AVG and OPS. Pitchers have innings, runs and RA9. Undefined rates are null. `adjustment` is the score contribution and `breakout` is the eligibility flag.
- Compare `previous_removal_cycle` with `cycle` for the change across the stint. Compare `cycle_before_training` with `cycle` for the immediate training effect. `training_changes` counts the latter among `training_observed`. Cycles may be unavailable for manual or historical moves and when form is disabled.
- `first_team_30d` uses regular games on days 0 through 29 from the promotion game through the end of that stint. A removal excludes its game except for retirement after an injury. Manual removals take effect at the start of the day. Use complete stat caches. Check `follow_up` for complete windows, early removals, interruptions and incomplete end-of-season observations. `days_to_next_removal` also tracks later removals beyond day 29.

## Pitcher call-ups

Run the same command on an existing season. `transactions.pitcher_callups` uses the regular-season pitching cache to track every game-linked pitcher promotion. It is null without position data or readable pitching appearances. Manual promotions are excluded. A second promotion starts a new stint.

- `season_before` includes earlier stints. `days_to_season_18_ip` is zero if the pitcher already had 54 outs or reached 54 in the promotion game. Null means the threshold was never reached in the observed stint. A game can affect the next pregame review only.
- `team_games_30d` counts team games on days 0–29 while registered. `days_to_first_outing` spans the entire stint. `first_30d`, `roles_30d` and `stint` report games, outs, runs and RA9. Starts come from the pitching cache. Relief roles use that game's bullpen snapshot. Missing or ambiguous relief assignments are `ReliefUnknown`. The role totals include partial windows.
- `follow_up` at the summary level uses promotions with at least 30, 60 or 90 calendar days of possible follow-up through the final played date, even for early removals. Each denominator can differ. The individual 30-day status also marks known early removals in shorter windows.
- Compare `recorded` with `review_games` before interpreting gates. The latter counts scheduled review opportunities after the promotion game through a game-linked pregame removal, inclusive. Manual removals start the day. A retirement follows the final outing. Old games and teams under manual control may have no snapshots. Past reserve scores cannot be reconstructed. No setup is needed to start recording new games.
- Role usage defaults to on. An explicit saved off setting keeps the 18-inning rule. With roles enabled, the last five recorded appearances for the team in the current regular season determine the review band. Starts count as Starter, long relief as Long and other relief as Relief. The most frequent band wins, with the most recent breaking ties. Unused bullpen assignments do not count. Missing history falls back to 18 innings.
- Each new review records `review_role` and `required_outs`. Starter and Unknown require 54 outs, Long 36 and Relief 24. `days_to_observed_threshold` is the first recorded pregame check meeting that day's threshold. Null means no such check was observed, including legacy snapshots. The fixed 18-inning milestone is retained for comparisons.
- `prior_seasons` summarizes earlier regular seasons available for the player in this database across teams. Null means no recorded history. These totals are diagnostic only. They do not affect assignments or demotions.
- Each review uses pregame season totals. Performance review requires the applicable innings threshold and RA9 of at least 5.5. A slump additionally requires RA9 of at least 6.5 and a rotation score more than 0.05 below the prior. A vulnerable pitcher outside a slump requires a breakout reserve and a 0.05 score advantage. A slump needs a 0.03 advantage. Fatigue and emergency swaps have separate rules.
- `gate` reports the furthest selection stage reached for that pitcher independently before any swap. The reserve pool excludes locked and unavailable players. `replacement` identifies a qualifying reserve even when the team interval prevents a move. `retained_at_risk` counts vulnerable pitcher-game observations with no removal. A player-specific block takes precedence over team cooldown, coverage and other priorities. Several constraints may coexist. These counts are neither distinct pitchers nor distinct transactions.

## Injuries

`player_removal_rate` counts distinct injured players with at least one observed removal during recovery divided by all injured players. `event_removal_rate` uses injury events. Both are fractions. The next transaction must be a removal before full recovery. Same-game moves precede injury except for retirement. Same-day manual moves have no known ordering and are excluded from matching. A later doubleheader game can be matched. Overlapping injuries can share a removal, so check `distinct_removals` and `matched_reasons`. Timing alone does not establish causation. Late injuries may have incomplete follow-up. Team IDs come from the game roster when available, otherwise from current player records.

## Pitching

- `by_consecutive_day` and `relief_by_consecutive_day` count outings with at least one pitch or pickoff. Consecutive dates use the selected season only. A doubleheader counts as two outings on the same streak day. Preparing alone does not extend a streak. The rate is same-game injuries per 100 outings.
- `selection_by_entering_load` includes unused pitchers with recorded bullpen snapshots. This is a subset of the roster. Compare usage rates below 25%, 25% to below 50%, and 50% or higher. `by_use` uses cached starts, with the relief warmup indicator as a fallback.
- `by_player`, `by_role` and `overall.total` include preparation-only events. The workload totals use pitches plus 0.25 per pickoff plus recorded warmup equivalents. `slow_equivalents` sums the portion assigned to slower recovery. These sums measure gross work. Mean entering and leaving ratios and peak leaving ratio use snapshots with recorded carried fatigue, including recovery between games. Missing snapshots omit unrecorded warmup work and do not enter fatigue averages.
