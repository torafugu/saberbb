"""Break down the 40–45 m/s, 25–50° non-HR fly band using saved game logs."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import sqlite3


FLIES = """
SELECT b.game_id, b.count_seq, b.batter_id, b.result, b.outbound_result,
       b.launch_speed AS ev_ms, b.launch_angle AS vla_deg,
       CASE WHEN b.hla_model_version = 2 THEN b.final_hla_deg END AS launch_hla_deg,
       b.polar_angle AS final_angle_deg, b.polar_distance AS final_distance_m,
       b.first_bounce_distance AS first_bounce_m, b.first_bounce_time,
       b.fence_impact_time, f.time_to_field,
       f.catch_fielder_position AS fielder_position, f.catch_type, f.selection_path
FROM player_game_batting b
JOIN game g ON g.id = b.game_id
LEFT JOIN player_game_fielding f
  ON f.game_id = b.game_id AND f.count_seq = b.count_seq AND f.seq = 1
WHERE g.season = ? AND g.game_type = 'Regular' AND g.actual_date IS NOT NULL
  AND b.launch_speed >= 40 AND b.launch_speed < 45
  AND b.launch_angle >= 25 AND b.launch_angle < 50
  AND b.outbound_result IN ('InField', 'GroundRuleDouble', 'HomeRun')
  AND b.result IN ('Single', 'Double', 'Triple', 'Out',
                   'FieldersChoice', 'ReachedOnError', 'DoublePlay')
"""

OUTFIELD = ('LF', 'CF', 'RF')
HITS = {'Single', 'Double', 'Triple'}
PROBE_FIELDS = (
    'air_probe_height_ok_samples', 'air_probe_reachable_samples',
    'air_probe_risk_ok_samples', 'air_probe_max_margin_sec',
    'air_probe_max_margin_height_m',
)


def candidates_for_band(conn, season):
    columns = {
        row['name']
        for row in conn.execute('PRAGMA table_info(player_game_fielding_candidate)')
    }
    if not columns:
        return {}
    probes = [
        name if name in columns else f'NULL AS {name}'
        for name in PROBE_FIELDS
    ]
    candidate_query = f"""
        SELECT p.game_id, p.count_seq, p.fielder_position, p.lane_eligible,
               p.distance_eligible, p.end_reason, {', '.join(probes)}
        FROM ({FLIES}) AS b
        JOIN player_game_fielding_candidate p
          ON p.game_id = b.game_id AND p.count_seq = b.count_seq
        WHERE p.fielder_position IN ('LF', 'CF', 'RF')
    """
    by_play = {}
    for row in conn.execute(candidate_query, (season,)):
        candidate = dict(row)
        key = candidate.pop('game_id'), candidate.pop('count_seq')
        by_play.setdefault(key, []).append(candidate)
    return by_play


def binned(value, edges, labels):
    if value is None:
        return 'unknown'
    return labels[sum(value >= edge for edge in edges)]


def describe(play, candidates):
    fence = play['fence_impact_time']
    bounce = play['first_bounce_time']
    field = play['time_to_field']
    if fence is None or (bounce is not None and fence >= bounce):
        wall = 'no_airborne_wall_contact'
    elif field is None:
        wall = 'airborne_wall_contact_fielding_time_unknown'
    elif fence <= field:
        wall = 'airborne_wall_contact_before_fielding'
    else:
        wall = 'fielded_before_airborne_wall_contact'

    has_all_outfielders = len(candidates) == len(OUTFIELD)
    has_probes = has_all_outfielders and all(
        c['air_probe_risk_ok_samples'] is not None for c in candidates
    )
    if has_all_outfielders:
        lane = 'covered_direction' if any(c['lane_eligible'] for c in candidates) else 'outside_all_outfield_lanes'
    else:
        lane = 'unknown'
    if not has_probes:
        reach = 'unknown'
    elif any(c['air_probe_risk_ok_samples'] for c in candidates):
        reach = 'at_least_one_outfielder_with_required_margin'
    elif any(c['air_probe_reachable_samples'] for c in candidates):
        reach = 'reachable_but_without_required_margin'
    else:
        reach = 'no_outfielder_reachable_in_air'

    return {
        'wall': wall,
        'trajectory_outcome': play['outbound_result'],
        'final_direction': binned(play['final_angle_deg'], [-30, -15, 0, 15, 30],
                                  ['<-30', '-30 to -15', '-15 to 0', '0 to 15', '15 to 30', '>=30']),
        'first_bounce_m': binned(play['first_bounce_m'], [70, 90, 105],
                                 ['<70', '70 to 90', '90 to 105', '>=105']),
        'outfield_lane': lane,
        'outfield_air_reach': reach,
        'outfielder_catch_type': (
            (play['catch_type'] or 'unknown') if play['fielder_position'] in OUTFIELD
            else 'other_position' if play['fielder_position'] else 'no_fielding_row'
        ),
    }


def summarize(rows):
    totals = Counter()
    groups = {}
    for play in rows:
        hit = play['result'] in HITS
        totals.update(balls=1, hits=int(hit))
        for axis, label in play['groups'].items():
            counts = groups.setdefault(axis, {}).setdefault(label, Counter())
            counts.update(balls=1, hits=int(hit))
    return {'totals': totals, 'groups': groups}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--season', type=int, default=2026)
    parser.add_argument('--batter-id', type=int, default=909)
    args = parser.parse_args()
    db = os.environ.get('SABERBB_DB', '').strip()
    if not db:
        parser.error('SABERBB_DB must point to the game database')

    with sqlite3.connect(Path(db).resolve().as_uri() + '?mode=ro', uri=True) as conn:
        conn.row_factory = sqlite3.Row
        candidates = candidates_for_band(conn, args.season)
        target, others = [], []
        for row in conn.execute(FLIES, (args.season,)):
            play = dict(row)
            in_play_candidates = candidates.get((row['game_id'], row['count_seq']), [])
            play['groups'] = describe(play, in_play_candidates)
            if row['batter_id'] == args.batter_id:
                play['outfield_candidates'] = in_play_candidates
                target.append(play)
            else:
                others.append(play)
        games = conn.execute("""
            SELECT COUNT(*) FROM game
            WHERE season = ? AND game_type = 'Regular' AND actual_date IS NOT NULL
        """, (args.season,)).fetchone()[0]
    if not target or not others:
        parser.error('no fly balls in the selected band for the target or reference batters')
    print(json.dumps({
        'season': args.season, 'completed_games': games, 'batter_id': args.batter_id,
        'filter': 'Non-HR fair balls, 40 <= EV < 45 m/s, 25 <= VLA < 50 deg',
        'notes': {
            'outfield_lane': 'Saved standard direction filter, based on final ball angle.',
            'outfield_air_reach': 'Saved pre-bounce/pre-wall probe for LF, CF and RF.',
            'first_bounce_m': 'Trajectory distance, including projected bounces after a catch.',
            'unknown': 'The relevant fielding or candidate logs are absent.',
        },
        'batter': summarize(target), 'other_batters': summarize(others),
        'batter_plays': sorted(target, key=lambda p: (p['game_id'], p['count_seq'])),
    }, indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
