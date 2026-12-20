# Founding a league and developing players

In Management, create an empty league, then select the automatic founding draft in player generation. Enter the total player count across all teams, e.g. 360 for six teams with 60 players each. The draft accepts equal rosters of 40–99 players. Existing players or completed games prevent drafting. Ordinary generation remains available. Managers are filled after the roster commits. If manager creation fails, use ordinary generation with zero players to retry.

Each round targets one position. Pair rounds by exact position first, then by position group, then by pitcher or hitter, then across the whole draft. Each pair uses a fresh shuffled order and its reverse. An odd final round has its own lottery. The pool contains one prospect per club plus 25% extra rounded up. Each candidate has equal prior odds of entering from high school (18), university (22), or a corporate team (23–28), measured on April 1. Selection ranks current ratings with a youth bonus and noise. The career tab shows origin and overall pick.

## Annual progression

Both managed and batch play use the same cursor transition. The first game of a new year triggers one update for the completed season. Scheduling alone has no effect. The transaction includes ability changes, history, development profiles and the cursor. Tables are created on demand. No manual upgrade is needed.

Each player has a maturity offset, decline rate, durability, training response, and separate technical and cognitive learning rates. Practice is implicit even without playing time. Experience uses saved pitching or batting workload. Missing workload rows supply zero game experience. Results such as wins and home runs do not affect learning. Chronic strain decays annually and excess load adds permanent wear. Wear is currently whole-body. There is no retirement, replacement draft, manual selection, individual training plan or injury-specific permanent loss in this version.

The model subtracts deficits from personal ceilings in native units, reversing the direction for reaction time. Existing players enter at their saved ratings and receive deterministic profiles on their first transition. Earlier seasons are not reconstructed. The first transition records both years in player_ability_history. Resetting games through Management keeps current abilities and draft metadata, clears ability history and rebases profile ages. Replacing personnel clears profiles as well.

To inspect one player's history, bind the player's ID to the parameter below.

```sql
SELECT season, attribute, value, potential
FROM player_ability_history
WHERE player_id = ?1
ORDER BY attribute, season;
```

## Read-only career audit

With Python 3.10+ and SABERBB_DB set, run from the repository root. This works on existing PR #519 games without replaying them.

```sh
python3 tools/diagnostics/career_audit.py --output career_audit.json
```

The output must be a new file. Omit --output to write JSON to standard output. The report uses one read-only SQLite snapshot. It excludes exhibitions, postseason games, cancellations and unplayed fixtures. A partial season includes only completed games. Each league is reported separately.

- Draft slots are one-based within each round across the founding teams. They assume unchanged team membership and primary positions. Existing draft results are never reassigned.
- Rates use summed counts. R/G is runs per team-game. Gap is the spread in wins minus losses divided by two. SD uses population standard deviation of winning percentages excluding ties. RankCorr compares average ranks for tied teams against the prior year. Undefined values are null.
- Annual snapshots include reserves. Age is on April 1. Players without appearances use their current club. Multi-club player seasons are unsupported. Ability values use simulation units, including m/s. Top means take the best six individual ratings per pitching attribute and nine per other attribute, not a fixed lineup.
- Next-year changes use matching player IDs only. Pearson correlations use plate appearances or pitching outs as exposure proxies, not the exact workload formula. Playing time also depends on ability. Correlation alone does not establish causation.

## Calendar and run prevention

New schedules use the target season's calendar year and the configured opening month and day. A February 29 template uses February 28 in a non-leap year, before the regular Monday adjustment. This does not rewrite saved schedules, injuries, workload, or past results. The audit reports year mismatches even for scheduled games that have yet to be played. Check calendar warnings before interpreting aging effects. Repeated calendar years can make games from different seasons contribute to the same short-term fatigue window. A legitimate cross-year game can also trigger a warning.

Use a new output filename when comparing with an earlier audit.

```sh
python3 tools/diagnostics/career_audit.py --output career_defense.json
```

- Calendar counts cover all regular schedules including rainouts. Defensive statistics cover completed regular games. The accounting identity is allowed = earned + unearned + unclassified + attribution_gap. The gap compares the scoreboard with runs charged to pitchers. Check unmatched_games even when opposite discrepancies cancel.
- Fielding chances are putouts plus assists plus errors. Clean handling measures the share of tagged fielding actions without a recorded fumble or other error flag. It excludes untagged actions and cannot measure unreachable balls or every fielding attempt. Official scoring and physical mishandling can differ. Ratings show the annual means for each saved defensive role. Historical catching and in-game fatigue-adjusted ratings were not saved.
- BIP includes sacrifice bunts. BABIP uses (hits minus homers) divided by (AB minus strikeouts minus homers plus sacrifice flies). Batting K, BB and HBP rates use plate appearances. Defensive rates use batters faced.
- Mean entering load averages all saved bullpen records including unused pitchers. It is a workload measure, not a pitch count for the game. Missing pitch counts are reported separately. The lists of five highest pitch counts and combined walks plus hit batters include game and player IDs.
- A defensive team-game is flagged once if any pitcher threw at least 150 pitches, allowed at least eight walks plus hit batters, or was charged with at least ten runs. Ordinary rates exclude that side of the game. These are exploratory thresholds. High scoring is itself a selection criterion, so the difference cannot be interpreted as a causal effect.
