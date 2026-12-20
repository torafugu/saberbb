# Founding a league and developing players

In Management, create an empty league, then select the automatic founding draft in player generation. Enter the total player count across all teams, e.g. 360 for six teams with 60 players each. The draft accepts equal rosters of 40–99 players. Existing players or completed games prevent drafting. Ordinary generation remains available. Managers are filled after the roster commits. If manager creation fails, use ordinary generation with zero players to retry.

Each round targets one position and reverses the team order. The pool contains one prospect per club plus 25% extra rounded up. Each candidate has equal prior odds of entering from high school (18), university (22), or a corporate team (23–28), measured on April 1. Selection ranks current ratings with a youth bonus and noise. The career tab shows origin and overall pick.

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
