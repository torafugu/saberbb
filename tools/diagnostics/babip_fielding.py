"""Read-only, one observation per non-HR ball in play. No simulation changes."""
from bisect import bisect_right
from collections import Counter, defaultdict

POSITIONS = {'P', 'C', 'FB', 'SB', 'TB', 'SS', 'LF', 'CF', 'RF'}
OUTFIELD = {'LF', 'CF', 'RF'}
HITS = {'Single', 'Double', 'Triple'}


def band(value, cuts):
    if value is None:
        return 'unknown'
    i = bisect_right(cuts, value)
    if not i:
        return f'<{cuts[0]}'
    return f'{cuts[-1]}+' if i == len(cuts) else f'{cuts[i-1]}..{cuts[i]}'


def reach(rows, positions):
    """Compare independent fine air samples to the production candidate filters."""
    group = [r for r in rows if r['fielder_position'] in positions]
    if {r['fielder_position'] for r in group} != positions or any(
        r['air_probe_risk_ok_samples'] is None for r in group
    ):
        return 'unknown', None
    margins = [r['air_probe_max_margin_sec'] for r in group
               if r['air_probe_max_margin_sec'] is not None]
    best = max(margins, default=None)
    viable = [r for r in group if r['air_probe_risk_ok_samples']]
    if viable:
        if any(r['evaluated'] for r in viable):
            return 'probe_viable_evaluated', best
        if any(r['lane_eligible'] for r in viable):
            return 'probe_viable_filtered_distance', best
        return 'probe_viable_filtered_lane', best
    if any(r['air_probe_reachable_samples'] for r in group):
        return 'reachable_below_required_margin', best
    if best is not None:
        return 'late', best
    return 'no_margin_sample', None


def report(conn, season, completed_sql, results, trajectories, ev_edges, expected):
    # One game at a time bounds memory, even with nine candidate rows per play.
    games = conn.execute(f'SELECT g.id FROM game g WHERE g.season=? AND {completed_sql} ORDER BY g.id',
                         (season,)).fetchall()
    columns = {r[1] for r in conn.execute('PRAGMA table_info(player_game_fielding_candidate)')}
    probes = {'air_probe_risk_ok_samples', 'air_probe_reachable_samples', 'air_probe_max_margin_sec'} <= columns
    groups = defaultdict(lambda: defaultdict(Counter))
    samples = defaultdict(list)
    totals = Counter()
    placeholders = ','.join('?' for _ in results)
    for game, in games:
        candidates = defaultdict(list)
        if probes:
            for row in conn.execute('''
                    SELECT count_seq, fielder_position, evaluated, lane_eligible,
                           air_probe_risk_ok_samples, air_probe_reachable_samples, air_probe_max_margin_sec
                    FROM player_game_fielding_candidate WHERE game_id=?''', (game,)):
                candidates[row['count_seq']].append(row)
        for p in conn.execute(f'''
                SELECT b.count_seq, b.result, b.launch_speed, b.launch_angle, b.outbound_result,
                       b.first_bounce_time, b.first_bounce_distance, b.fence_impact_time,
                       f.catch_fielder_position, f.catch_type, f.time_to_field, f.error_type,
                       r.throw_target_base, r.defense_time, r.runner_time
                FROM player_game_batting b
                LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
                LEFT JOIN player_game_running r ON r.game_id=b.game_id AND r.count_seq=b.count_seq
                    AND r.seq=1 AND r.event='GrounderPlay'
                WHERE b.game_id=? AND b.result IN ({placeholders}) ORDER BY b.count_seq''', (game, *results)):
            seq, result = p['count_seq'], p['result']
            hit = result in HITS
            ev, angle = p['launch_speed'], p['launch_angle']
            if ev is None or ev <= 0 or angle is None or p['outbound_result'] not in trajectories:
                ev = angle = None
            vla = band(angle, (0, 5, 10, 15, 20, 25, 30, 40, 50))
            bounce, field, wall = p['first_bounce_time'], p['time_to_field'], p['fence_impact_time']
            pos, catch = p['catch_fielder_position'], p['catch_type']
            defense = 'unknown' if not pos else 'OF' if pos in OUTFIELD else 'IF/P/C'
            air, margin = reach(candidates[seq], POSITIONS)
            of_air, _ = reach(candidates[seq], OUTFIELD)
            in_air, _ = reach(candidates[seq], POSITIONS - OUTFIELD)
            wall_first = wall is not None and (bounce is None or wall < bounce)
            if wall_first and field is None:
                path = 'wall_field_time_unknown'
            elif wall_first and wall <= field:
                path = 'airborne_wall'
            elif p['error_type']:
                path = 'fielding_error'
            elif catch in ('DirectFly', 'AirCatch'):
                path = 'direct_catch'
            elif field is None:
                path = 'no_field_time'
            elif bounce is None or field < bounce:
                path = 'other_before_or_unknown_bounce'
            else:
                path = 'after_bounce_' + defense
            delay = field - bounce if field is not None and bounce is not None and field >= bounce else None
            race = None
            if p['throw_target_base'] == 'First' and None not in (p['defense_time'], p['runner_time']):
                race = p['defense_time'] - p['runner_time']
            flags = Counter(bip=1, hits=int(hit), extra_bases=int(result in ('Double', 'Triple')),
                            direct_catches=int(catch in ('DirectFly', 'AirCatch') and not p['error_type']))
            totals.update(flags)
            dimensions = dict(angle=vla, ev_angle=f'{band(ev, ev_edges)} / {vla}', path=path,
                              position=pos or 'unknown', air_probe=air, outfield_probe=of_air, infield_probe=in_air,
                              projected_bounce_m=band(p['first_bounce_distance'], (20, 40, 60, 80, 100)),
                              best_air_margin_s=band(margin, (-0.5, -0.2, -0.1, 0, 0.1)),
                              first_throw_late_s=band(race, (-0.2, 0, 0.2, 0.5)),
                              retrieval_after_bounce_s=band(delay, (0.2, 0.5, 1, 2)))
            for name, key in dimensions.items():
                groups[name][key].update(flags)
                if name in ('path', 'air_probe', 'outfield_probe', 'infield_probe', 'position', 'projected_bounce_m'):
                    groups['angle_' + name][f'{vla} / {key}'].update(flags)
            groups['path_air_probe'][f'{path} / {air}'].update(flags)
            for key, value in [('bounce_s', bounce), ('bounce_m', p['first_bounce_distance']),
                               ('field_s', field), ('pickup_delay_s', delay)]:
                if value is not None:
                    for row in (groups['angle'][vla], groups['angle_path'][f'{vla} / {path}']):
                        row[key + '_sum'] += value
                        row[key + '_n'] += 1
            if hit and len(samples[path]) < 3:
                samples[path].append(dict(game_id=game, count_seq=seq, result=result, ev_ms=ev,
                                          vla_deg=angle, position=pos, catch=catch, air_probe=air,
                                          best_margin_s=margin, bounce_s=bounce, field_s=field))
    n, h = totals['bip'], totals['hits']
    if n != expected['balls_in_play'] or h != expected['hits'] - expected['hr']:
        raise ValueError('Fielding totals do not reconcile with league BABIP')
    def summarize(row):
        values = {k: v for k, v in row.items() if not k.endswith('_sum')}
        for k, v in row.items():
            if k.endswith('_sum'):
                values['mean_' + k[:-4]] = v / row[k[:-4] + '_n']
        return dict(values, babip=row['hits']/row['bip'], contribution=row['hits']/n,
                    hit_share=row['hits']/h if h else None)
    return dict(
        definitions=[
            'Ranges are lower-inclusive, upper-exclusive. EV in m/s, vertical angle in degrees.',
            'Each dimension separately partitions non-HR BIP. Contribution = group hits / league BIP.',
            'Infield probes include P and C. Direct catches are recorded no-error air catches.',
            'Fine air probes test physical reach before bounce, not ground fielding or guaranteed outs.',
            'Unknown includes incomplete probe sets. Margin = sample time minus required arrival time.',
            'Position is first recorded handler, not initial coordinates. Wall takes priority over errors.',
            'Bounce values describe projected flight even on caught balls. Pickup delay requires field >= bounce.',
            'First throw late = defense minus runner time on first GrounderPlay to first. Positive means late.',
        ], totals=summarize(totals) if n else dict(bip=0, hits=0, babip=None),
        groups={name: {k: summarize(v) for k, v in sorted(rows.items())} for name, rows in groups.items()},
        hit_examples_by_path=samples)
