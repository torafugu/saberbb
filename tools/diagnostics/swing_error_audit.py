#!/usr/bin/env python3
"""Compare saved swing error stages against matched swings in regular-season games."""

import argparse
from collections import Counter, defaultdict
from contextlib import closing
import json
from math import floor
from pathlib import Path
import sqlite3

from diagnostic_db import db_from_env
from offense_audit import COMPLETED_REGULAR_SQL, FAIR_RESULTS, FAIR_TRAJECTORIES, observed_number, rate


SPEED_BIN_MS = 2.5
MIN_REFERENCE_SWINGS = 5
SWING_CONTACT_TYPES = ('SwungAndMiss', 'SolidContact', 'WeakContact', 'MarginalContact')
OUTCOMES = ('whiff', 'foul', 'fair', 'other')
STAGE_METRICS = {
    'before_adaptation': ('horizontal_mm', 'vertical_mm', 'timing_ms'),
    'after_adaptation': ('horizontal_mm', 'vertical_mm', 'timing_ms'),
    'after_execution': ('horizontal_mm', 'vertical_mm', 'timing_ms'),
    'execution_delta': ('horizontal_mm', 'vertical_mm', 'timing_ms'),
    'contact_geometry': ('world_x_mm', 'timing_impact_x_mm', 'abs_length_mm', 'abs_thickness_mm'),
}
BATTING_ERROR_FIELDS = (
    'adapted_horizontal_offset_m', 'adapted_vertical_offset_m', 'adapted_timing_offset_sec',
    'contact_offset_x_m', 'contact_offset_z_m', 'timing_error', 'timing_impact_x_m',
    'length_offset_m', 'thickness_offset_m',
)


def swing_rows(conn, season):
    columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_batting)')}
    fields = (*BATTING_ERROR_FIELDS, 'decision_count_status', 'decision_swung')
    batting = ', '.join(f'b.{name}' if name in columns else f'NULL AS {name}' for name in fields)
    swung = 'b.decision_swung' if 'decision_swung' in columns else 'NULL'
    swing_types = ', '.join('?' for _ in SWING_CONTACT_TYPES)
    return conn.execute(f'''
        WITH completed AS (
            SELECT g.id FROM game g WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
        ), counts AS (
            SELECT c.game_id, c.seq,
                   LAG(c.ball, 1, 0) OVER half AS before_balls,
                   LAG(c.strike, 1, 0) OVER half AS before_strikes
            FROM count c JOIN completed g ON g.id=c.game_id
            WINDOW half AS (PARTITION BY c.game_id,c.inning_seq,c.inning_tb ORDER BY c.seq)
        )
        SELECT b.batter_id, b.result, b.outbound_result, b.adjusted_contact_type, {batting},
               c.before_balls, c.before_strikes, p.pitch_type, p.speed,
               p.actual_location_x, p.actual_location_y,
               p.horizontal_offset_m, p.vertical_offset_m, p.timing_offset_sec
        FROM player_game_batting b JOIN completed g ON g.id=b.game_id
        LEFT JOIN counts c ON c.game_id=b.game_id AND c.seq=b.count_seq
        LEFT JOIN player_game_pitching p ON p.game_id=b.game_id AND p.count_seq=b.count_seq
        WHERE COALESCE({swung}, b.adjusted_contact_type IN ({swing_types}))=1
          AND b.result NOT IN ('BalkNoStop', 'BalkInterruptedDelivery')
    ''', (season, *SWING_CONTACT_TYPES))


def pitch_count(row):
    status = row['decision_count_status']
    if status and len(status) == 3 and status[0] == 'C' and status[1] in '0123' and status[2] in '012':
        return int(status[1]), int(status[2])
    return row['before_balls'], row['before_strikes']


def location_band(value):
    if value < -1:
        return 0
    if value < -1/3:
        return 1
    if value <= 1/3:
        return 2
    if value <= 1:
        return 3
    return 4


def pitch_cell(row, balls):
    speed, x, y = row['speed'], row['actual_location_x'], row['actual_location_y']
    if (balls not in range(4) or not row['pitch_type']
            or not all(map(observed_number, (speed, x, y))) or speed <= 0):
        return None
    return balls, row['pitch_type'], floor(speed / SPEED_BIN_MS), location_band(x), location_band(y)


def swing_measurements(row):
    raw = tuple(row[name] for name in ('horizontal_offset_m', 'vertical_offset_m', 'timing_offset_sec'))
    adjusted_x, adjusted_z, adjusted_t, final_x, final_z, final_t, timing_x, length, thickness = (
        row[name] for name in BATTING_ERROR_FIELDS
    )
    adjusted = adjusted_x, adjusted_z, adjusted_t
    if not all(map(observed_number, (*raw, *adjusted, final_x, final_z, final_t, timing_x, length, thickness))):
        return None
    # Use the same definition of horizontal error at all three stages.
    final = final_x - timing_x, final_z, final_t
    change = tuple(after - before for after, before in zip(final, adjusted))
    # Convert meters to millimeters and seconds to milliseconds.
    return tuple(1000 * value for value in (*raw, *adjusted, *final, *change, final_x, timing_x, length, thickness))


def swing_outcome(row):
    if row['adjusted_contact_type'] == 'SwungAndMiss' or row['result'] == 'StrikeSwung':
        return 'whiff'
    if row['result'] == 'Foul' or row['outbound_result'] == 'Foul':
        return 'foul'
    if row['result'] in FAIR_RESULTS and row['outbound_result'] in FAIR_TRAJECTORIES:
        return 'fair'
    return 'other'


def error_stats(values, weights, weight_sum):
    abs_weighted = sorted((abs(value), weight) for value, weight in zip(values, weights))
    p90 = None
    cumulative = 0.0
    for value, weight in abs_weighted:
        cumulative += weight
        if cumulative >= weight_sum * 0.9 - 1e-9:
            p90 = value
            break
    return dict(
        mean=rate(sum(value * weight for value, weight in zip(values, weights)), weight_sum),
        mean_abs=rate(sum(value * weight for value, weight in abs_weighted), weight_sum),
        p90_abs=p90,
    )


def summarize(weighted_swings):
    outcomes = dict.fromkeys(OUTCOMES, 0.0)
    for (outcome, _), weight in weighted_swings:
        outcomes[outcome] += weight
    weights = [weight for _, weight in weighted_swings]
    weight_sum = sum(weights)
    measurements = iter(zip(*(values for (_, values), _ in weighted_swings)))
    return dict(
        swings=len(weighted_swings),
        effective_swings=rate(weight_sum**2, sum(w**2 for w in weights)),
        outcome_rates={key: rate(value, weight_sum) for key, value in outcomes.items()},
        stages={
            stage: {axis: error_stats(next(measurements, ()), weights, weight_sum) for axis in axes}
            for stage, axes in STAGE_METRICS.items()
        },
    )


def compare(target_cells, reference_cells):
    shared = sorted(cell for cell in target_cells if len(reference_cells.get(cell, ())) >= MIN_REFERENCE_SWINGS)
    target = [(swing, 1.0) for cell in shared for swing in target_cells[cell]]
    reference = [
        (swing, len(target_cells[cell]) / len(reference_cells[cell]))
        for cell in shared for swing in reference_cells[cell]
    ]
    total = sum(map(len, target_cells.values()))
    return dict(
        target_swings_with_complete_inputs=total,
        target_matched_fraction=rate(len(target), total),
        shared_pitch_cells=len(shared),
        target_all_complete=summarize([(swing, 1.0) for swings in target_cells.values() for swing in swings]),
        target=summarize(target),
        reference=summarize(reference),
    )


def collect(conn, season, targets):
    coverage, samples = defaultdict(Counter), defaultdict(lambda: defaultdict(list))
    for row in swing_rows(conn, season):
        batter = row['batter_id'] if row['batter_id'] in targets else None
        coverage[batter]['swings'] += 1
        balls, strikes = pitch_count(row)
        if strikes not in range(3):
            coverage[batter]['unknown_strikes'] += 1
            continue
        count_coverage = coverage[batter, strikes]
        count_coverage['swings'] += 1
        measurements = swing_measurements(row)
        if measurements is None:
            count_coverage['missing_error_measurements'] += 1
        cell = pitch_cell(row, balls)
        if cell is None:
            count_coverage['missing_pitch_cell'] += 1
        if measurements is not None and cell is not None:
            samples[batter, strikes][cell].append((swing_outcome(row), measurements))
    return coverage, samples


def audit(db_path, season, batter_ids):
    targets = dict.fromkeys(batter_ids)
    if not targets:
        raise ValueError('provide at least one --batter-id')
    uri = Path(db_path).expanduser().resolve().as_uri() + '?mode=ro'
    with closing(sqlite3.connect(uri, uri=True, timeout=30)) as conn:
        conn.row_factory = sqlite3.Row
        conn.execute('PRAGMA query_only=ON')
        conn.execute('BEGIN')
        games = conn.execute(
            f'SELECT COUNT(*) FROM game g WHERE g.season=? AND {COMPLETED_REGULAR_SQL}', (season,)
        ).fetchone()[0]
        if not games:
            raise ValueError(f'no completed regular-season games in {season}')
        coverage, samples = collect(conn, season, targets)
        players = {row['id']: dict(row) for row in conn.execute(
            'SELECT id, team_id, first_name, last_name FROM player_info WHERE team_id IS NOT NULL'
        )}
    missing = [pid for pid in targets if not coverage[pid]['swings']]
    if missing:
        raise ValueError(f'no saved swings in {season} for batter IDs {missing}')

    def by_strikes(ids):
        report = {}
        for strikes in range(3):
            cells, target_counts = defaultdict(list), Counter()
            for pid in ids:
                target_counts.update(coverage[pid, strikes])
                for cell, swings in samples[pid, strikes].items():
                    cells[cell].extend(swings)
            matched = compare(cells, samples[None, strikes])
            matched['coverage'] = dict(target=dict(target_counts), reference=dict(coverage[None, strikes]))
            report[str(strikes)] = matched
        return report

    return dict(
        scope=dict(season=season, completed_regular_games=games),
        definitions=dict(
            sample='Recorded swings including whiffs and fouls. Use the saved swing decision when available, with contact type as fallback.',
            reference='All other batters. Each shared pitch cell in the reference is weighted to the number of target swings in that cell.',
            match='Same pre-pitch balls and strikes, pitch type, release-speed band and actual plate-location bands on X and Y. This conditions on the observed pitch and swing, with no controls for pitcher identity, batter handedness or batting intent.',
            speed_band_width_ms=SPEED_BIN_MS,
            location_band_boundaries=[-1.0, -1/3, 1/3, 1.0],
            min_reference_swings_per_cell=MIN_REFERENCE_SWINGS,
            errors='Before adaptation is the saved pitch displacement, including the timing model and batting_eye. After adaptation is the displacement after adapt_to_pitch, which combines bat_control and matchup factors. After execution includes aim and contact-policy adjustments. Its horizontal error excludes the horizontal displacement due to timing, which is reported separately along with the actual world X and bat-frame offsets.',
            coverage='Stage statistics use the same complete rows across all stages. Count-specific exclusions can overlap. Effective sample size accounts for the reference weights.',
        ),
        reference_coverage=dict(coverage[None]),
        pooled_targets=by_strikes(targets),
        batters=[
            dict(player=players.get(pid, {'id': pid}), coverage=dict(coverage[pid]), by_strikes=by_strikes((pid,)))
            for pid in targets
        ],
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--season', type=int, required=True)
    parser.add_argument('--batter-id', type=int, action='append', required=True, help='Target batter. Repeat for more batters.')
    options = parser.parse_args()
    try:
        report = audit(db_from_env(), options.season, options.batter_id)
    except (ValueError, sqlite3.Error) as exc:
        parser.exit(1, f'swing error audit failed: {exc}\n')
    print(json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
