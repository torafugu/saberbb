#!/usr/bin/env python3
"""Read-only raw-log/cache and home-run audit. Database comes from SABERBB_DB."""
import argparse
from bisect import bisect_right
from collections import Counter, defaultdict
import json
from math import isfinite
from pathlib import Path
import sqlite3

import babip_fielding
from contact_ev_audit import contact_ev_report
from diagnostic_db import db_from_env
from pitch_control_audit import saved_pitch_outcome

AB_RESULTS = ('Single', 'Double', 'Triple', 'HomeRun', 'Strikeout', 'Out', 'FieldersChoice', 'ReachedOnError', 'DoublePlay')
PA_RESULTS = AB_RESULTS + ('Walk', 'HitByPitch')
AB_SQL = ','.join("'" + value + "'" for value in AB_RESULTS)
PA_SQL = ','.join("'" + value + "'" for value in PA_RESULTS)


def audit(path, season=None, limit=10, extra_base=False, *, batter_id=None, batter_line=None,
          league_batting=False, hard_contact=False, pitcher_matchups=False, babip_contact_mix=False, fielding=False,
          batted_balls=False, contact_ev=None, outfield_hit_batter_id=None, outfield_air_batter_ids=(),
          two_strike=False, two_strike_batter_ids=(), home_run_pitch_window=False, power_batter_ids=()):
    """Never create, rebuild, or modify the supplied database or its caches."""
    if batted_balls and (league_batting or extra_base or (batter_id is None and batter_line is None)):
        raise ValueError('--batted-balls requires --batter-id or --batter-line')
    if contact_ev is not None:
        if season is None or (batter_id is None and batter_line is None) or league_batting or extra_base:
            raise ValueError('--contact-ev requires --season and --batter-id or --batter-line')
        if not isfinite(contact_ev) or contact_ev <= 0:
            raise ValueError('--contact-ev must be a positive, finite bat speed')
    uri = Path(path).expanduser().resolve().as_uri() + '?mode=ro'
    with sqlite3.connect(uri, uri=True, timeout=30) as conn:
        conn.row_factory = sqlite3.Row
        conn.execute('PRAGMA query_only=ON')
        conn.execute('BEGIN')  # Keep all report sections on one consistent read snapshot.
        if fielding and not league_batting:
            raise ValueError('--babip-fielding requires --league-batting')
        if hard_contact and not league_batting:
            raise ValueError('--hard-contact requires --league-batting')
        if pitcher_matchups and not league_batting:
            raise ValueError('--pitcher-matchups requires --league-batting')
        if babip_contact_mix and not league_batting:
            raise ValueError('--babip-contact-mix requires --league-batting')
        if (two_strike or two_strike_batter_ids) and not league_batting:
            raise ValueError('--two-strike and --two-strike-batter-id require --league-batting')
        if outfield_hit_batter_id is not None and not league_batting:
            raise ValueError('--outfield-hit-batter-id requires --league-batting')
        if outfield_air_batter_ids and not league_batting:
            raise ValueError('--outfield-air-batter-id requires --league-batting')
        if power_batter_ids and not league_batting:
            raise ValueError('--power-batter-id requires --league-batting')
        if league_batting:
            report = league_batting_audit(
                conn, season, limit, pitcher_matchups=pitcher_matchups,
                babip_contact_mix=babip_contact_mix, power_batter_ids=power_batter_ids,
            )
            if fielding:
                report['babip_fielding'] = babip_fielding.report(
                    conn, report['scope']['season'], COMPLETED_REGULAR_SQL, IN_PLAY_RESULTS,
                    FAIR_TRAJECTORIES, EV_EDGES, report['league'])
            if two_strike or two_strike_batter_ids:
                ids = two_strike_batter_ids or [line['player']['id'] for line in report['top_qualified']]
                report['two_strike'] = two_strike_audit(conn, report['scope']['season'], ids)
            if hard_contact:
                top_ids = {line['player']['id'] for line in report['top_qualified']}
                report['hard_contact'] = hard_contact_audit(conn, report['scope']['season'], top_ids)
            if outfield_hit_batter_id is not None:
                report['outfield_hit_audit'] = outfield_hit_audit(
                    conn, report['scope']['season'], outfield_hit_batter_id,
                )
            if outfield_air_batter_ids:
                report['outfield_air_audit'] = outfield_air_audit(
                    conn, report['scope']['season'], outfield_air_batter_ids,
                )
            return report
        if home_run_pitch_window:
            return home_run_pitch_window_audit(conn, season)

        def rows(sql, args=()):
            return [dict(row) for row in conn.execute(sql, args)]
        args = (season,)
        scope = 'FROM player_game_batting b JOIN game g ON g.id=b.game_id WHERE (?1 IS NULL OR g.season=?1)'
        measures = f'''COUNT(*) AS pitches,
            SUM(b.result IN ({PA_SQL})) AS pa, SUM(b.result IN ({AB_SQL})) AS ab,
            SUM(b.result='HomeRun') AS hr,
            SUM(b.result IN ('Single','Double','Triple','HomeRun')) AS hits'''
        players = rows(f'''SELECT b.batter_id,COUNT(DISTINCT b.game_id) AS games,{measures},
            AVG(CASE WHEN b.launch_speed>0 THEN b.launch_speed END) AS mean_ev_ms,
            AVG(CASE WHEN b.launch_speed>0 THEN b.launch_angle END) AS mean_vla_deg
            {scope} GROUP BY b.batter_id ORDER BY hr DESC,b.batter_id''', args)
        for player in players:
            player['ba'] = player['hits'] / player['ab'] if player['ab'] else None
            player['hr_per_pa'] = player['hr'] / player['pa'] if player['pa'] else None
        if batter_id is not None or batter_line is not None:
            return compare_batters(conn, season, limit, players, batter_id, batter_line,
                                   batted_balls=batted_balls, contact_ev=contact_ev)
        report = dict(scope=dict(season=season, all_seasons=season is None),
                      definitions=dict(pitches='All saved batting pitch records; not PA or AB',
                                       pa='Terminal batting results, including BB/HBP',
                                       ab='Terminal batting results excluding BB/HBP; sacrifices are not separately recorded'),
                      seasons=rows(f'SELECT g.season,COUNT(DISTINCT g.id) AS games,{measures} {scope} GROUP BY g.season', args),
                      top_batters=players[:limit],
                      results=rows(f'SELECT b.result,COUNT(*) AS n {scope} GROUP BY b.result ORDER BY n DESC', args),
                      contacts=rows(f'''SELECT b.adjusted_contact_type,COUNT(*) AS contacts,
                          AVG(b.launch_speed) AS mean_ev_ms,AVG(b.launch_angle) AS mean_vla_deg,
                          AVG(b.length_offset_m) AS mean_length_offset_m,AVG(b.thickness_offset_m) AS mean_thickness_offset_m,
                          SUM(b.result='HomeRun') AS hr {scope} AND b.launch_speed>0 GROUP BY b.adjusted_contact_type''', args),
                      home_run_geometry=rows(f'''SELECT COUNT(*) AS hr,
                          SUM(b.first_bounce_time IS NOT NULL) AS hr_with_prior_bounce,
                          SUM(ABS(b.final_hla_deg)>=45) AS hr_with_foul_launch_angle,
                          MIN(b.launch_speed) AS min_ev_ms,AVG(b.launch_speed) AS mean_ev_ms,MAX(b.launch_speed) AS max_ev_ms,
                          MIN(b.launch_angle) AS min_vla_deg,AVG(b.launch_angle) AS mean_vla_deg,MAX(b.launch_angle) AS max_vla_deg,
                          MIN(b.polar_distance) AS min_distance_m,MAX(b.polar_distance) AS max_distance_m
                          {scope} AND b.result='HomeRun' ''', args))
        tables = {row[0] for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if 'batter_info' in tables:
            report['by_batter_type'] = rows(f'''SELECT i.batter_type,{measures},
                AVG(CASE WHEN b.launch_speed>0 THEN b.launch_speed END) AS mean_ev_ms,
                AVG(CASE WHEN b.launch_speed>0 THEN b.launch_angle END) AS mean_vla_deg
                FROM player_game_batting b JOIN game g ON g.id=b.game_id
                JOIN batter_info i ON i.player_id=b.batter_id
                WHERE (?1 IS NULL OR g.season=?1) GROUP BY i.batter_type''', args)
        report['cache_state'] = rows('SELECT * FROM stat_cache_state') if 'stat_cache_state' in tables else None
        report['cache_mismatches'] = None
        if 'game_batting_stat_cache' in tables:
            cached = {r['batter_id']: r for r in rows('''SELECT c.player_id AS batter_id,SUM(c.ab) AS ab,SUM(c.homerun) AS hr
                FROM game_batting_stat_cache c JOIN game g ON g.id=c.game_id
                WHERE (?1 IS NULL OR g.season=?1) GROUP BY c.player_id''', args)}
            raw = {r['batter_id']: r for r in players}
            mismatches = []
            for player_id in sorted(raw.keys() | cached.keys()):
                actual, saved = raw.get(player_id, {}), cached.get(player_id, {})
                if any(actual.get(k, 0) != saved.get(k, 0) for k in ('ab', 'hr')):
                    mismatches.append(dict(batter_id=player_id, raw_ab=actual.get('ab', 0), raw_hr=actual.get('hr', 0),
                                           cached_ab=saved.get('ab', 0), cached_hr=saved.get('hr', 0)))
            report['cache_mismatches'] = mismatches
        if 'batting_stat_totals' in tables:
            # Career display must be compared against every season, even in a season-scoped report.
            report['career_totals_mismatches'] = rows('''WITH c AS (
                SELECT player_id,SUM(ab) AS ab,SUM(homerun) AS hr FROM game_batting_stat_cache GROUP BY player_id),
                ids AS (SELECT player_id FROM c UNION SELECT player_id FROM batting_stat_totals)
                SELECT ids.player_id,c.ab AS per_game_ab,c.hr AS per_game_hr,t.ab AS career_ab,t.homerun AS career_hr
                FROM ids LEFT JOIN c USING(player_id) LEFT JOIN batting_stat_totals t USING(player_id)
                WHERE COALESCE(c.ab,0)!=COALESCE(t.ab,0) OR COALESCE(c.hr,0)!=COALESCE(t.homerun,0)''')
        if players:
            player_id = players[0]['batter_id']
            report['leader_by_game'] = rows(f'''SELECT g.season,b.game_id,g.actual_date,{measures}
                {scope} AND b.batter_id=?2 GROUP BY b.game_id ORDER BY g.season,b.game_id''', (season, player_id))
            if 'batter_info' in tables:
                report['leader_skills'] = rows('SELECT * FROM batter_info WHERE player_id=?', (player_id,))
        if extra_base:
            report['triples'] = rows(f"""SELECT g.season,b.game_id,g.actual_date,b.count_seq,b.batter_id
                {scope} AND b.result='Triple' ORDER BY b.game_id,b.count_seq""", args)
            report['triple_cache_checks'] = {}
            for table in ('game_batting_stat_cache', 'batting_stat_totals'):
                columns = {row[1] for row in conn.execute(f'PRAGMA table_info({table})')}
                report['triple_cache_checks'][table] = (
                    triple_cache_check(rows, table, season) if 'triple' in columns else None
                )
            report['extra_base'] = extra_base_audit(conn, season)
        return report


def triple_cache_check(rows, table, season):
    per_game = table == 'game_batting_stat_cache'
    keys = 'game_id,player_id' if per_game else 'player_id'
    raw_game = 'b.game_id,' if per_game else ''
    cached_game = 'c.game_id,' if per_game else ''
    cached_scope = 'JOIN game g ON g.id=c.game_id WHERE (?1 IS NULL OR g.season=?1)' if per_game else ''
    return rows(f"""WITH raw AS (
          SELECT {raw_game} b.batter_id AS player_id,COUNT(*) AS triples
          FROM player_game_batting b JOIN game g ON g.id=b.game_id
          WHERE b.result='Triple' AND (?1 IS NULL OR g.season=?1) GROUP BY {keys}
        ), cached AS (
          SELECT {cached_game} c.player_id,c.triple AS triples FROM {table} c
          {cached_scope}
        ), ids AS (
          SELECT {keys} FROM raw UNION SELECT {keys} FROM cached WHERE triples != 0
        )
        SELECT {keys},COALESCE(raw.triples,0) AS raw_triples,
               COALESCE(cached.triples,0) AS cached_triples
        FROM ids LEFT JOIN raw USING({keys}) LEFT JOIN cached USING({keys})
        WHERE COALESCE(raw.triples,0)!=COALESCE(cached.triples,0) ORDER BY {keys}
    """, (season if per_game else None,))


EV_EDGES = (20, 30, 35, 40, 45, 50)
VLA_EDGES = (-10, 0, 10, 20, 30, 40, 50)
FAIR_RESULTS = ('Single', 'Double', 'Triple', 'HomeRun', 'Out', 'FieldersChoice', 'ReachedOnError', 'DoublePlay')
FAIR_SQL = ','.join(f"'{result}'" for result in FAIR_RESULTS)
NON_HR_HITS = ('Single', 'Double', 'Triple')
IN_PLAY_RESULTS = (*NON_HR_HITS, 'Out', 'FieldersChoice', 'ReachedOnError', 'DoublePlay')
FAIR_TRAJECTORIES = ('InField', 'HomeRun', 'GroundRuleDouble')
FAIR_TRAJECTORY_SQL = ','.join(f"'{value}'" for value in FAIR_TRAJECTORIES)
COMPLETED_REGULAR_SQL = "g.game_type='Regular' AND g.actual_date!='1900-01-01'"
VLA_TYPES = ('Grounder', 'Liner', 'Fly', 'PopUp')
VLA_TYPE_EDGES = (10, 25, 50)


def rate(numerator, denominator):
    return numerator / denominator if denominator else None


def league_batting_audit(conn, season, limit, *, pitcher_matchups=False, babip_contact_mix=False,
                         power_batter_ids=()):
    if season is None:
        season = conn.execute(f'SELECT MAX(season) FROM game g WHERE {COMPLETED_REGULAR_SQL}').fetchone()[0]
    games = conn.execute(f'''
        SELECT id, away_team_id, home_team_id FROM game g WHERE season=? AND {COMPLETED_REGULAR_SQL}
    ''', (season,)).fetchall()
    if not games:
        raise ValueError('no completed regular-season games in scope')
    team_games = Counter(team for game in games for team in (game['away_team_id'], game['home_team_id']))
    players = {row['id']: dict(row) for row in conn.execute(
        'SELECT id, team_id, first_name, last_name FROM player_info WHERE team_id IS NOT NULL'
    )}
    batters = defaultdict(Counter)
    batted_balls = defaultdict(Counter)
    grid = defaultdict(Counter)
    power = Counter()
    games_with_logs = set()
    matchups = defaultdict(Counter)
    babip_cells = defaultdict(Counter)
    power_ids = tuple(dict.fromkeys(power_batter_ids))
    power_plays = {pid: [] for pid in power_ids}
    power_reference = defaultdict(Counter)
    pitcher_column = 'b.pitcher_id,' if pitcher_matchups or power_ids else ''
    power_columns, pitch_join = '', ''
    if power_ids:
        power_columns = (
            'b.count_seq, g.stadium_id, b.final_hla_deg, b.adjusted_contact_type,'
            'p.pitch_type, p.actual_location_x, p.actual_location_y,'
        )
        placeholders = ','.join('?' for _ in power_ids)
        pitch_join = f'''
            LEFT JOIN player_game_pitching p ON p.game_id=b.game_id AND p.count_seq=b.count_seq
                AND p.pitcher_id=b.pitcher_id AND b.batter_id IN ({placeholders})
        '''
    for play in conn.execute(f'''
        SELECT b.game_id, b.batter_id, {pitcher_column} b.result, b.launch_speed, b.launch_angle, b.outbound_result,
               b.first_bounce_time, b.fence_impact_time, f.time_to_field, {power_columns}
               CASE WHEN b.result='Out' AND (
                   SELECT r.event FROM player_game_running r
                   WHERE r.game_id=b.game_id AND r.count_seq=b.count_seq ORDER BY r.seq DESC LIMIT 1
               )='TagUp' THEN EXISTS (
                   SELECT 1 FROM count c WHERE c.game_id=b.game_id AND c.seq=b.count_seq AND c.point>0
               ) ELSE 0 END AS sacrifice_fly
        FROM game g JOIN player_game_batting b ON b.game_id=g.id
        LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
        {pitch_join}
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL} AND b.result IN ({PA_SQL})
    ''', (*power_ids, season)):
        games_with_logs.add(play['game_id'])
        pid, result = play['batter_id'], play['result']
        batters[pid][result] += 1
        batters[pid]['sf'] += play['sacrifice_fly']
        if pitcher_matchups:
            counts = matchups[pid, play['pitcher_id']]
            counts[result] += 1
            counts['sf'] += play['sacrifice_fly']
        ev, vla = play['launch_speed'], play['launch_angle']
        measured = ev is not None and ev > 0 and vla is not None and play['outbound_result'] in FAIR_TRAJECTORIES
        if power_ids and result in FAIR_RESULTS:
            if measured and observed_number(ev) and observed_number(vla):
                power_reference[power_cell(ev, vla)][result] += 1
            if pid in power_plays and (result == 'HomeRun' or measured):
                power_plays[pid].append(dict(
                    game_id=play['game_id'], count_seq=play['count_seq'], stadium_id=play['stadium_id'],
                    pitcher_id=play['pitcher_id'], pitch_type=play['pitch_type'],
                    actual_location_x=play['actual_location_x'], actual_location_y=play['actual_location_y'],
                    result=result, exit_speed_ms=ev, vertical_angle_deg=vla,
                    horizontal_angle_deg=play['final_hla_deg'], contact_type=play['adjusted_contact_type'],
                    measured_fair=measured and observed_number(ev) and observed_number(vla),
                ))
        if result in IN_PLAY_RESULTS:
            kind = VLA_TYPES[bisect_right(VLA_TYPE_EDGES, vla)] if measured else 'Unknown'
            batted_balls[pid][kind, result] += 1
            if babip_contact_mix and measured and observed_number(ev) and observed_number(vla):
                cell = bisect_right(BABIP_EV_EDGES, ev), bisect_right(BABIP_VLA_EDGES, vla)
                babip_cells[pid][cell, result in NON_HR_HITS] += 1
        if result in FAIR_RESULTS and measured:
            grid[bisect_right(EV_EDGES, ev), bisect_right(VLA_EDGES, vla)][result] += 1
            if in_power_window(ev, vla):
                power['fair_contacts'] += 1
                power['home_runs'] += result == 'HomeRun'
                power['trajectory_home_runs'] += play['outbound_result'] == 'HomeRun'
                if result != 'HomeRun' and airborne_wall_impact(play):
                    power['airborne_wall_impacts'] += 1
                    power['airborne_wall_impacts_without_fielding_time'] += play['time_to_field'] is None
    if not games_with_logs:
        raise ValueError(f'no terminal batting logs for completed regular-season games in {season}')

    qualified = []
    qualified_without_ab = 0
    totals, league_balls = Counter(), Counter()
    for pid, counts in batters.items():
        totals.update(counts)
        league_balls.update(batted_balls[pid])
        team = team_games[players.get(pid, {}).get('team_id')]
        minimum = (31 * team + 5) // 10
        line = league_batting_line(counts, batted_balls[pid])
        if not team or line['pa'] < minimum:
            continue
        if not line['ab']:
            qualified_without_ab += 1
            continue
        qualified.append(dict(player=players[pid], team_games=team, minimum_pa=minimum, **line))
    qualified.sort(key=lambda line: (-line['ba'], line['player']['id']))
    top = qualified[:limit]
    top_totals, top_balls = Counter(), Counter()
    for line in top:
        pid = line['player']['id']
        top_totals.update(batters[pid])
        top_balls.update(batted_balls[pid])

    fair_contacts = sum(counts.total() for counts in grid.values())
    report = dict(
        scope=dict(season=season, completed_regular_games=len(games), games_with_terminal_batting_logs=len(games_with_logs)),
        definitions=dict(
            qualification='3.1 PA per completed regular-season game of the current team, rounded to the nearest whole PA (halves up), matching GUI.',
            batting_stats='Terminal batting logs. An Out with a final TagUp event and a run scored is a sacrifice fly, as in the batting cache.',
            babip='(H - HR) / (AB - K - HR + SF). Includes sacrifice flies and balls without recorded launch measurements.',
            launch_angle_types='Measured fair balls in play only: Grounder <10°, Liner [10°,25°), Fly [25°,50°), PopUp >=50°. Uses saved launch angle without spin correction. Unknown counts plays without usable measurements.',
            power_window='Measured fair contact with EV >=40 m/s and VLA [20°,50°). Wall impact must precede first bounce and occur by first fielding when the fielding time is known. Saved logs do not record fence-crossing height.',
        ),
        qualified_batters=len(qualified) + qualified_without_ab,
        qualified_without_at_bats=qualified_without_ab,
        qualified_batting_avg_counts={
            'at_least_500': sum(line['ba'] >= 0.500 for line in qualified),
            '400_to_under_500': sum(0.400 <= line['ba'] < 0.500 for line in qualified),
        },
        max_home_runs=max(counts['HomeRun'] for counts in batters.values()),
        league=league_batting_line(totals, league_balls),
        top_qualified=top,
        top_qualified_pool=league_batting_line(top_totals, top_balls),
        league_power=dict(
            measured_fair_contacts=fair_contacts,
            **{key: power[key] for key in ('fair_contacts', 'home_runs', 'trajectory_home_runs',
                                           'airborne_wall_impacts', 'airborne_wall_impacts_without_fielding_time')},
            window_share_of_measured_fair=rate(power['fair_contacts'], fair_contacts),
            home_runs_per_window_contact=rate(power['home_runs'], power['fair_contacts']),
        ),
        league_ev_vla=ev_vla_grid(grid),
    )

    if pitcher_matchups:
        report['pitcher_matchups'] = pitcher_matchup_report(
            conn, season, len(games), team_games, players, qualified, matchups,
        )
    if babip_contact_mix:
        report['babip_contact_mix'] = babip_contact_mix_report(qualified, babip_cells)
    if power_ids:
        missing = [pid for pid in power_ids if pid not in batters]
        if missing:
            raise ValueError(f'no completed plate appearances in {season} for batter IDs {missing}')
        report['batter_power'] = dict(
            definitions=dict(
                pitch_height='Metres at the plate using the simulator default: 0.825 + 0.325 × normalized y.',
                comparison='Apply other batters’ HR rates to this batter’s measured fair contacts in'
                           ' each exit-speed and vertical-angle band. Exclude the batter from the reference.',
                coverage='Expectations use bands with at least 20 reference balls. Pitcher, direction and stadium'
                         ' are not matched. Unmeasured home runs remain in the pitch-height report.',
            ),
            batters=[power_batter_line(players.get(pid, {'id': pid}), batters[pid],
                                       power_plays[pid], power_reference) for pid in power_ids],
        )
    return report



POWER_EV_EDGES = (20, 30, 35, 40, 45, 47.5, 50)
POWER_VLA_EDGES = (-10, 0, 10, 15, 20, 25, 30, 35, 40, 45, 50)
POWER_PITCH_HEIGHT_EDGES_M = (0.175, 0.3048, 0.5, 0.825, 1.15)


def power_cell(ev, vla):
    return bisect_right(POWER_EV_EDGES, ev), bisect_right(POWER_VLA_EDGES, vla)


def power_batter_line(player, batting_counts, plays, reference):
    batting = batting_outcome_rates(batting_counts)
    cells, heights = defaultdict(Counter), defaultdict(Counter)
    for play in plays:
        y = play['actual_location_y']
        height = round(0.825 + 0.325 * y, 12) if observed_number(y) else None
        play['pitch_height_m'] = height
        height_counts = heights[measured_band(POWER_PITCH_HEIGHT_EDGES_M, height)]
        height_counts['home_runs'] += play['result'] == 'HomeRun'
        height_counts['measured_fair_contacts'] += play['measured_fair']
        if play['measured_fair']:
            cells[power_cell(play['exit_speed_ms'], play['vertical_angle_deg'])][play['result']] += 1

    compared_balls, compared_hr, expected_hr = 0, 0, 0.0
    geometry = []
    for (ev, vla), counts in sorted(cells.items()):
        other = reference[ev, vla] - counts
        n, hr = counts.total(), counts['HomeRun']
        reference_rate = rate(other['HomeRun'], other.total()) if other.total() >= 20 else None
        geometry.append(dict(
            exit_speed_ms=bands(POWER_EV_EDGES, ev), vertical_angle_deg=bands(POWER_VLA_EDGES, vla),
            contacts=n, home_runs=hr, other_contacts=other.total(),
            other_home_runs=other['HomeRun'], other_home_run_rate=reference_rate,
        ))
        if reference_rate is not None:
            compared_balls += n
            compared_hr += hr
            expected_hr += n * reference_rate

    hard_contacts = sum(play['measured_fair'] and play['exit_speed_ms'] >= 45 for play in plays)
    return dict(
        player=player, batting=batting, measured_fair_contacts=sum(c.total() for c in cells.values()),
        hard_fair_contacts=hard_contacts, hard_fair_contacts_per_pa=rate(hard_contacts, batting['pa']),
        by_pitch_height=[
            dict(pitch_height_m=labeled_band(POWER_PITCH_HEIGHT_EDGES_M, band),
                 measured_fair_contacts=counts['measured_fair_contacts'], home_runs=counts['home_runs'])
            for band, counts in sorted(heights.items())
        ],
        matched_geometry=dict(
            contacts=compared_balls, home_runs=compared_hr,
            expected_home_runs=expected_hr if compared_balls else None,
            home_run_rate=rate(compared_hr, compared_balls),
            expected_home_run_rate=rate(expected_hr, compared_balls), bands=geometry,
        ),
        plays=plays,
    )


def home_run_pitch_window_audit(conn, season):
    if season is None:
        season = conn.execute(f'SELECT MAX(season) FROM game g WHERE {COMPLETED_REGULAR_SQL}').fetchone()[0]
    game_count, games_with_logs = conn.execute(f'''
        SELECT COUNT(*), SUM(EXISTS (SELECT 1 FROM player_game_batting b WHERE b.game_id=g.id))
        FROM game g WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
    ''', (season,)).fetchone()
    if not game_count:
        raise ValueError('no completed regular-season games in scope')
    if not games_with_logs:
        raise ValueError(f'no batting logs for completed regular-season games in {season}')

    ev, vla = (45, 50), (30, 40)
    batting_columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_batting)')}
    saved_count = 'b.decision_count_status' if 'decision_count_status' in batting_columns else 'NULL'
    count_ctes = f'''
        WITH completed AS (
            SELECT g.id, g.stadium_id FROM game g WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
        ), pre_pitch_counts AS (
            SELECT c.game_id, c.seq,
                   LAG(c.ball, 1, 0) OVER half AS balls,
                   LAG(c.strike, 1, 0) OVER half AS strikes
            FROM count c JOIN completed g ON g.id=c.game_id
            WINDOW half AS (PARTITION BY c.game_id,c.inning_seq,c.inning_tb ORDER BY c.seq)
        )
    '''
    count_status = f'''COALESCE(NULLIF({saved_count}, ''),
        CASE WHEN c.balls BETWEEN 0 AND 3 AND c.strikes BETWEEN 0 AND 2
             THEN printf('C%d%d',c.balls,c.strikes) END)'''
    plays = [dict(row) for row in conn.execute(f'''
        {count_ctes}
        SELECT b.game_id, b.count_seq, g.stadium_id, b.batter_id, b.pitcher_id,
               {count_status} AS pre_pitch_count,
               p.pitch_type, p.speed AS pitch_speed_ms, p.spin_rate AS pitch_spin_rpm,
               p.spin_angle AS pitch_spin_angle_deg, p.spin_efficiency AS pitch_spin_efficiency,
               p.aim_zone, p.aim_location_x, p.aim_location_y,
               p.actual_location_x, p.actual_location_y,
               p.ball_movement_x_m, p.ball_movement_z_m,
               b.result, b.outbound_result, b.launch_speed AS exit_speed_ms,
               b.launch_angle AS vertical_angle_deg, b.final_hla_deg AS horizontal_angle_deg,
               b.polar_distance AS trajectory_endpoint_distance_m, b.total_time AS trajectory_time_sec,
               b.first_bounce_time, b.fence_impact_distance, b.fence_impact_angle, b.fence_impact_time,
               f.time_to_field, f.catch_type AS first_fielding_catch_type
        FROM completed g JOIN player_game_batting b ON b.game_id=g.id
        LEFT JOIN pre_pitch_counts c ON c.game_id=b.game_id AND c.seq=b.count_seq
        LEFT JOIN player_game_pitching p
            ON p.game_id=b.game_id AND p.count_seq=b.count_seq AND p.pitcher_id=b.pitcher_id
        LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
        WHERE b.launch_speed>=? AND b.launch_speed<? AND b.launch_angle>=? AND b.launch_angle<?
          AND b.result IN ({FAIR_SQL}) AND b.outbound_result IN ({FAIR_TRAJECTORY_SQL})
        ORDER BY b.game_id, b.count_seq
    ''', (season, *ev, *vla))]

    dimensions = {
        'pitcher': ('pitcher_id',),
        'batter': ('batter_id',),
        'pitch_type': ('pitch_type',),
        'pitcher_and_type': ('pitcher_id', 'pitch_type'),
        'count': ('pre_pitch_count',),
        'pitch_location': ('actual_pitch_zone',),
        'stadium': ('stadium_id',),
        'launch_geometry': ('exit_speed_band_ms', 'vertical_angle_band_deg'),
        'horizontal_angle': ('horizontal_angle_band_deg',),
    }
    counts = {key: defaultdict(Counter) for key in dimensions}
    for play in plays:
        x, y = play['actual_location_x'], play['actual_location_y']
        play['actual_pitch_zone'] = (
            'in_zone' if abs(x) <= 1 and abs(y) <= 1 else 'out_of_zone'
        ) if observed_number(x) and observed_number(y) else None
        ev_start = int(play['exit_speed_ms'])
        vla_start = 2 * int(play['vertical_angle_deg'] // 2)
        hla_band = labeled_band(HLA_EDGES, measured_band(HLA_EDGES, play['horizontal_angle_deg']))
        strata = dict(
            play,
            exit_speed_band_ms=(ev_start, ev_start + 1),
            vertical_angle_band_deg=(vla_start, vla_start + 2),
            horizontal_angle_band_deg=tuple(hla_band) if hla_band is not None else None,
        )
        for key, fields in dimensions.items():
            counts[key][tuple(strata[f] for f in fields)][play['result']] += 1

    def line(outcomes):
        contacts = sum(outcomes.values())
        hr = outcomes['HomeRun']
        return dict(fair_contacts=contacts, home_runs=hr, non_home_runs=contacts - hr,
                    home_run_rate=rate(hr, contacts), outcomes=dict(outcomes))

    return dict(
        scope=dict(season=season, completed_regular_games=game_count, games_with_batting_logs=games_with_logs,
                   exit_speed_ms=ev, vertical_angle_deg=vla),
        definitions=dict(
            population='Same measured terminal fair contacts as league_ev_vla. Band lower edges are inclusive and upper edges are exclusive.',
            count='Saved pre-pitch swing-decision count, or the previous count in the same half inning when absent.',
            pitch_location='Saved normalized plate coordinates. Both absolute coordinates at most 1 are in-zone.',
            rates='Home runs divided by fair contacts within this window, not by pitches or plate appearances.',
            spin='Spin fields describe the delivered pitch. Batted-ball spin and fence-crossing height are not saved in standard game logs.',
        ),
        coverage=dict(missing_pitch_rows=sum(play['pitch_type'] is None for play in plays),
                      missing_pre_pitch_counts=sum(play['pre_pitch_count'] is None for play in plays)),
        overall=line(Counter(play['result'] for play in plays)),
        groups={name: [dict(zip(fields, values), **line(outcomes))
                       for values, outcomes in counts[name].items()]
                for name, fields in dimensions.items()},
        pitch_exposure=home_run_pitch_exposure(conn.execute(f'''
            {count_ctes}
            SELECT p.game_id, p.count_seq, p.pitcher_id, p.pitch_type,
                   p.actual_location_x, p.actual_location_y, {count_status} AS pre_pitch_count
            FROM completed g JOIN player_game_pitching p ON p.game_id=g.id
            LEFT JOIN pre_pitch_counts c ON c.game_id=p.game_id AND c.seq=p.count_seq
            LEFT JOIN player_game_batting b
                ON b.game_id=p.game_id AND b.count_seq=p.count_seq AND b.pitcher_id=p.pitcher_id
        ''', (season,)), plays),
        plays=plays,
    )


def pitch_location_tile(value):
    if not observed_number(value):
        return None
    if value < -1:
        return -2
    if value > 1:
        return 2
    return bisect_right((-1 / 3, 1 / 3), value) - 1


def home_run_pitch_exposure(pitches, plays):
    targets = {(row['game_id'], row['count_seq'], row['pitcher_id']): row['result']
               for row in plays}
    dimensions = {
        'by_pitch_type': ('pitch_type',),
        'by_count': ('pitch_type', 'pre_pitch_count'),
        'by_zone': ('pitch_type', 'actual_pitch_zone'),
        'by_count_and_zone': ('pitch_type', 'pre_pitch_count', 'actual_pitch_zone'),
        'by_location': ('pitch_type', 'x_tile', 'y_tile'),
        'by_count_and_location': ('pitch_type', 'pre_pitch_count', 'x_tile', 'y_tile'),
    }
    groups = {name: defaultdict(Counter) for name in dimensions}
    coverage = Counter()
    for row in pitches:
        pid = (row['game_id'], row['count_seq'], row['pitcher_id'])
        target = targets.get(pid)
        x, y = (pitch_location_tile(row[key]) for key in ('actual_location_x', 'actual_location_y'))
        zone = None if x is None or y is None else (
            'out_of_zone' if abs(x) == 2 or abs(y) == 2 else 'in_zone'
        )
        values = dict(pitch_type=row['pitch_type'], pre_pitch_count=row['pre_pitch_count'],
                      actual_pitch_zone=zone, x_tile=x, y_tile=y)
        coverage['pitches'] += 1
        coverage['missing_pre_pitch_counts'] += row['pre_pitch_count'] is None
        coverage['missing_actual_locations'] += zone is None
        coverage['target_contacts'] += target is not None
        coverage['target_home_runs'] += target == 'HomeRun'
        for name, fields in dimensions.items():
            counts = groups[name][tuple(values[field] for field in fields)]
            counts['pitches'] += 1
            counts['target_contacts'] += target is not None
            counts['target_home_runs'] += target == 'HomeRun'

    def line(counts):
        n, contacts, hr = (counts[k] for k in ('pitches', 'target_contacts', 'target_home_runs'))
        return dict(pitches=n, target_contacts=contacts, target_home_runs=hr,
                    target_contacts_per_1000_pitches=1000 * contacts / n if n else None,
                    target_home_runs_per_contact=rate(hr, contacts),
                    target_home_runs_per_1000_pitches=1000 * hr / n if n else None)

    coverage['unlinked_target_contacts'] = len(plays) - coverage['target_contacts']
    coverage['unlinked_target_home_runs'] = (
        sum(row['result'] == 'HomeRun' for row in plays) - coverage['target_home_runs']
    )
    return dict(
        definitions=dict(
            pitches='All saved pitching rows in completed regular-season games, including takes, misses and fouls.',
            target='Fair contacts in the specified speed and angle bands, joined to their pitching row by game, sequence and pitcher.',
            location='Normalized plate coordinates. Tiles -2 and 2 are outside the zone, -1/0/1 divide the zone at -1/3 and 1/3.',
            missing='Unknown count or location is grouped as null. Target contacts without a pitching row are reported in coverage.',
        ),
        overall=line(coverage),
        coverage={key: coverage[key] for key in ('missing_pre_pitch_counts', 'missing_actual_locations',
                                                'unlinked_target_contacts', 'unlinked_target_home_runs')},
        **{name: [dict(zip(fields, key), **line(counts))
                  for key, counts in sorted(groups[name].items(), key=lambda item: str(item[0]))]
           for name, fields in dimensions.items()},
    )


def two_strike_pitch_line(counts):
    pitches = counts.total()
    misses = counts['swinging_strike'] + counts['swinging_strikeout']
    swings = misses + counts['foul'] + counts['fair_contact']
    classified = pitches - counts['strikeout_unknown_swing'] - counts['unrecorded_or_other']
    return dict(
        pitches=pitches, outcomes=dict(sorted(counts.items())), known_swings=swings,
        swing_classified_pitches=classified, swing_rate=rate(swings, classified),
        whiff_per_known_swing=rate(misses, swings),
        foul_per_known_swing=rate(counts['foul'], swings),
        fair_contact_per_known_swing=rate(counts['fair_contact'], swings),
    )


def two_strike_line(pa_counts, pitch_counts):
    pa = pa_counts['plate_appearances']
    covered = pa - pa_counts['unknown_count_pa']
    reached = pa_counts['two_strike_pa']
    overall, by_balls, by_zone = Counter(), defaultdict(Counter), defaultdict(Counter)
    for (balls, zone, outcome), n in pitch_counts.items():
        overall[outcome] += n
        by_balls[balls][outcome] += n
        by_zone[zone][outcome] += n
    return dict(
        plate_appearances=pa, pa_with_known_count=covered, two_strike_pa=reached,
        two_strike_reach_rate=rate(reached, covered), strikeouts=pa_counts['strikeouts'],
        two_strike_strikeouts=pa_counts['two_strike_strikeouts'],
        strikeout_per_two_strike_pa=rate(pa_counts['two_strike_strikeouts'], reached),
        strikeout_per_pa=rate(pa_counts['strikeouts'], pa),
        two_strike_pitches=two_strike_pitch_line(overall),
        by_count={f'{balls}-2': two_strike_pitch_line(by_balls[balls]) for balls in range(4)},
        by_zone={zone: two_strike_pitch_line(by_zone[zone]) for zone in ('in_zone', 'out_of_zone', 'unknown')},
    )


def two_strike_audit(conn, season, batter_ids):
    selected = dict.fromkeys(batter_ids)
    pa_by_batter, pitches_by_batter = defaultdict(Counter), defaultdict(Counter)
    columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_batting)')}
    swung_column = 'b.decision_swung' if 'decision_swung' in columns else 'NULL'
    for row in conn.execute(f'''
        WITH completed AS (
            SELECT g.id FROM game g WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
        ), counts AS (
            SELECT c.game_id, c.seq, c.ball,
                   LAG(c.ball, 1, 0) OVER half AS before_balls,
                   LAG(c.strike, 1, 0) OVER half AS before_strikes
            FROM count c JOIN completed g ON g.id=c.game_id
            WINDOW half AS (PARTITION BY c.game_id,c.inning_seq,c.inning_tb ORDER BY c.seq)
        )
        SELECT b.batter_id, b.result, b.adjusted_contact_type, {swung_column} AS swung,
               c.before_balls, c.before_strikes, c.ball, p.actual_location_x, p.actual_location_y
        FROM player_game_batting b JOIN completed g ON g.id=b.game_id
        LEFT JOIN counts c ON c.game_id=b.game_id AND c.seq=b.count_seq
        LEFT JOIN player_game_pitching p ON p.game_id=b.game_id AND p.count_seq=b.count_seq
        WHERE b.result NOT IN ('BalkNoStop', 'BalkInterruptedDelivery')
    ''', (season,)):
        pid, result, strikes = row['batter_id'], row['result'], row['before_strikes']
        if result in PA_RESULTS:
            counts = pa_by_batter[pid]
            counts['plate_appearances'] += 1
            counts['unknown_count_pa'] += strikes is None
            counts['two_strike_pa'] += strikes == 2
            counts['strikeouts'] += result == 'Strikeout'
            counts['two_strike_strikeouts'] += strikes == 2 and result == 'Strikeout'
        if strikes != 2:
            continue
        swung = row['swung']
        if result == 'Strikeout' and swung is None:
            swung = {'Take': False, 'SwungAndMiss': True}.get(row['adjusted_contact_type'])
        balls = row['before_balls']
        result_type = saved_pitch_outcome(result, swung, row['ball'] > balls)
        x, y = row['actual_location_x'], row['actual_location_y']
        zone = 'unknown'
        if observed_number(x) and observed_number(y):
            zone = 'in_zone' if abs(x) <= 1 and abs(y) <= 1 else 'out_of_zone'
        pitches_by_batter[pid][balls, zone, result_type] += 1

    missing = [pid for pid in selected if pid not in pa_by_batter]
    if missing:
        raise ValueError(f'no completed plate appearances in {season} for batter IDs {missing}')
    players = {row['id']: dict(row) for row in conn.execute(
        'SELECT id, team_id, first_name, last_name FROM player_info WHERE team_id IS NOT NULL'
    )}
    league_pa, league_pitches = Counter(), Counter()
    other_pa, other_pitches = Counter(), Counter()
    for pid in pa_by_batter.keys() | pitches_by_batter.keys():
        league_pa.update(pa_by_batter[pid])
        league_pitches.update(pitches_by_batter[pid])
        if pid not in selected:
            other_pa.update(pa_by_batter[pid])
            other_pitches.update(pitches_by_batter[pid])
    return dict(
        definitions=dict(
            reached='Completed PA with two strikes before the terminal delivery. PA without a saved count are excluded from the reach-rate denominator.',
            pitches='All saved batting pitches thrown with two strikes, including pitches from incomplete PA. Balks are excluded.',
            count='The previous saved count in the same half inning gives the pre-pitch count.',
            swings='Use saved decisions for strikeouts and fall back to recorded Take/SwungAndMiss. Unknown outcomes are excluded from known-swing rates.',
            zones='Use the saved normalized pitch location. Both absolute coordinates at most 1 are in-zone.',
        ),
        league=two_strike_line(league_pa, league_pitches),
        other_batters=two_strike_line(other_pa, other_pitches),
        batters=[
            dict(player=players.get(pid, {'id': pid}), **two_strike_line(pa_by_batter[pid], pitches_by_batter[pid]))
            for pid in selected
        ],
    )


BABIP_EV_EDGES = (30, 40, 45, 47.5, 50)
BABIP_VLA_EDGES = (-10, 0, 5, 7, 10, 15, 25, 50)
BABIP_MIN_REFERENCE_BALLS = 20


def babip_contact_mix_report(qualified, cells_by_batter):
    league = Counter()
    for cells in cells_by_batter.values():
        league.update(cells)
    return dict(
        definition='Compare measured non-HR balls in play in the same exit-speed and vertical-angle bands. '
                   'The reference includes all other batters, including non-qualified batters, and excludes '
                   'the target batter. Metrics on shared bands use only bands with at least the stated '
                   'number of reference balls. Opponent, horizontal angle, and running speed can still differ.',
        decomposition='On shared bands, observed BABIP minus the reference BABIP equals the contact-mix '
                      'difference plus the within-band difference. Expected BABIP applies other batters’ '
                      'hit rates in each band to the target batter’s distribution of balls.',
        min_reference_balls_per_band=BABIP_MIN_REFERENCE_BALLS,
        exit_speed_edges_ms=BABIP_EV_EDGES,
        launch_angle_edges_deg=BABIP_VLA_EDGES,
        qualified_batters=[
            babip_contact_mix_line(line, cells_by_batter.get(line['player']['id'], Counter()), league)
            for line in qualified
        ],
    )


def babip_contact_mix_line(line, cells, league):
    reference = league - cells
    reference_balls = reference_hits = balls = hits = 0
    expected_hits = 0.0
    details = []
    for cell in sorted({cell for cell, _ in cells}):
        target_hits = cells[cell, True]
        target_balls = cells[cell, False] + target_hits
        other_hits = reference[cell, True]
        other_balls = reference[cell, False] + other_hits
        eligible = other_balls >= BABIP_MIN_REFERENCE_BALLS
        other_rate = rate(other_hits, other_balls)
        if eligible:
            balls += target_balls
            hits += target_hits
            reference_balls += other_balls
            reference_hits += other_hits
            expected_hits += target_balls * other_rate
        details.append(dict(
            exit_speed_ms=bands(BABIP_EV_EDGES, cell[0]), launch_angle_deg=bands(BABIP_VLA_EDGES, cell[1]),
            balls=target_balls, hits=target_hits, other_balls=other_balls, other_hits=other_hits,
            used_in_comparison=eligible,
        ))
    observed = rate(hits, balls)
    expected = rate(expected_hits, balls)
    reference_rate = rate(reference_hits, reference_balls)
    return dict(
        player=line['player'], pa=line['pa'], ba=line['ba'], season_babip=line['babip'],
        season_balls_in_play=line['balls_in_play'], measured_balls_in_play=cells.total(),
        compared_balls_in_play=balls, share_of_season_balls_compared=rate(balls, line['balls_in_play']),
        compared_observed_babip=observed, expected_babip_at_target_mix=expected,
        other_babip_on_shared_bands=reference_rate,
        contact_mix_difference=expected - reference_rate if balls else None,
        within_band_difference=observed - expected if balls else None,
        bands=details,
    )


PITCHER_COHORTS = ('qualified_era_under_2', 'qualified_era_2_to_under_4', 'qualified_era_at_least_4',
                   'unqualified', 'unknown')


def pitcher_matchup_report(conn, season, completed_games, team_games, players, qualified, matchups):
    cache_games = conn.execute(f"""
        SELECT COUNT(DISTINCT c.game_id)
        FROM game_pitching_stat_cache c JOIN game g ON g.id=c.game_id
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
    """, (season,)).fetchone()[0]
    if not cache_games:
        raise ValueError(f'no cached pitching lines for completed regular-season games in {season}')
    pitcher_groups = {}
    pitching = {group: Counter() for group in (*PITCHER_COHORTS, 'league', 'qualified')}
    qualified_pitchers = []
    for row in conn.execute(f"""
        SELECT c.player_id, SUM(c.outs) AS outs, SUM(c.runs) AS runs,
               SUM(c.earned_runs) AS earned_runs, SUM(c.unclassified_runs) AS unclassified_runs
        FROM game_pitching_stat_cache c JOIN game g ON g.id=c.game_id
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
        GROUP BY c.player_id
    """, (season,)):
        pid = row['player_id']
        team = team_games[players.get(pid, {}).get('team_id')]
        line = Counter({key: row[key] for key in ('outs', 'runs', 'earned_runs', 'unclassified_runs')})
        line['pitchers'] = 1
        if not team:
            group = 'unknown'
        elif line['outs'] < 3 * team:
            group = 'unqualified'
        else:
            era_runs = 27 * line['earned_runs']
            if era_runs < 2 * line['outs']:
                group = 'qualified_era_under_2'
            elif era_runs < 4 * line['outs']:
                group = 'qualified_era_2_to_under_4'
            else:
                group = 'qualified_era_at_least_4'
            pitching['qualified'].update(line)
            qualified_pitchers.append(dict(player=players[pid], team_games=team, **pitching_matchup_line(line)))
        pitcher_groups[pid] = group
        pitching[group].update(line)
        pitching['league'].update(line)

    by_batter = defaultdict(Counter)
    league_batting = defaultdict(Counter)
    for (pid, pitcher_id), counts in matchups.items():
        group = pitcher_groups.get(pitcher_id, 'unknown')
        by_batter[pid, group].update(counts)
        league_batting[group].update(counts)
    league_outs = pitching['league']['outs']
    qualified_pitchers.sort(key=lambda row: (row['era'], row['player']['id']))
    return dict(
        definitions=dict(
            pitcher_qualification='At least one inning (three outs) per completed regular-season game of the current team, matching the GUI.',
            pitcher_cohorts='Use the season pitching cache and unrounded ERA for qualified tiers. Unknown means the current team has no games in scope or the opposing pitcher has no season pitching line.',
            interpretation='Observed terminal batting results against the recorded pitcher. Season ERA includes these same matchups. Neither player selection nor game context is controlled.',
            innings='Innings are reported as integer outs. Cohort RA9 uses all charged runs; ERA uses cached earned runs.',
            coverage='Partial pitching cache coverage can change qualification and ERA. Batting splits include all terminal batting logs, with unmatched opponents in the unknown cohort.',
        ),
        completed_games_with_pitching_cache=cache_games,
        pitching_cache_covers_all_completed_games=cache_games == completed_games,
        pitching_by_cohort={
            group: dict(**pitching_matchup_line(line), share_of_league_outs=rate(line['outs'], league_outs))
            for group, line in pitching.items()
        },
        qualified_pitchers=qualified_pitchers,
        league_batting_by_pitcher_cohort={
            group: matchup_batting_line(league_batting[group]) for group in PITCHER_COHORTS
        },
        qualified_batter_matchups=[
            dict(player=line['player'], pa=line['pa'], ba=line['ba'], strikeouts_per_ab=line['strikeouts_per_ab'],
                 babip=line['babip'], hr=line['hr'],
                 by_pitcher_cohort={
                     group: matchup_batting_line(by_batter[line['player']['id'], group])
                     for group in PITCHER_COHORTS
                 })
            for line in qualified
        ],
        qualified_batting_avg_distribution={
            'below_200': sum(line['ba'] < .200 for line in qualified),
            '200_to_under_250': sum(.200 <= line['ba'] < .250 for line in qualified),
            '250_through_300': sum(.250 <= line['ba'] <= .300 for line in qualified),
            'over_300_to_under_400': sum(.300 < line['ba'] < .400 for line in qualified),
            '400_to_under_500': sum(.400 <= line['ba'] < .500 for line in qualified),
            'at_least_500': sum(line['ba'] >= .500 for line in qualified),
        },
    )


def pitching_matchup_line(counts):
    return dict(
        **{key: counts[key] for key in ('pitchers', 'outs', 'runs', 'earned_runs', 'unclassified_runs')},
        era=rate(27 * counts['earned_runs'], counts['outs']),
        ra9=rate(27 * counts['runs'], counts['outs']),
    )


def batting_outcome_rates(counts):
    ab = sum(counts[result] for result in AB_RESULTS) - counts['sf']
    non_hr_hits = sum(counts[result] for result in NON_HR_HITS)
    hr, k = counts['HomeRun'], counts['Strikeout']
    hits = non_hr_hits + hr
    bip = ab - k - hr + counts['sf']
    return dict(
        pa=sum(counts[result] for result in PA_RESULTS),
        ab=ab, hits=hits, ba=rate(hits, ab), strikeouts=k, strikeouts_per_ab=rate(k, ab),
        singles=counts['Single'], doubles=counts['Double'], triples=counts['Triple'], hr=hr,
        sacrifice_flies=counts['sf'], balls_in_play=bip, babip=rate(non_hr_hits, bip),
    )


def matchup_batting_line(counts):
    line = batting_outcome_rates(counts)
    return dict(**line, walks=counts['Walk'], walks_per_pa=rate(counts['Walk'], line['pa']),
                hr_per_pa=rate(line['hr'], line['pa']))


def league_batting_line(counts, batted_balls):
    by_type = {}
    for kind in (*VLA_TYPES, 'Unknown'):
        results = {result: batted_balls[kind, result] for result in IN_PLAY_RESULTS}
        balls = sum(results.values())
        type_hits = sum(results[result] for result in NON_HR_HITS)
        by_type[kind] = dict(balls=balls, hits=type_hits, hit_rate=rate(type_hits, balls), outcomes=results)
    return dict(**batting_outcome_rates(counts), bip_by_launch_angle=by_type)


HARD_EV_EDGES = (45, 47.5, 50)
LOW_VLA_EDGES = (0, 2.5, 5, 7.5, 10)
HARD_VLA_EDGES = (-10, 0, 10, 20, 30, 40, 50)
HLA_EDGES = (-30, -20, -10, 0, 10, 20, 30)
BOUNCE_DISTANCE_EDGES = (10, 20, 30, 40, 50, 60)
CONTACT_Z_CM_EDGES = (-4, -3, -2, -1, -0.5, 0, 0.5, 1, 2, 3, 4)
HARD_CONTACT_COHORTS = ('top_qualified', 'other_batters')
VERTICAL_INPUTS = ('contact_offset_z_m', 'adapted_vertical_offset_m', 'swing_error_z_m')


def observed_number(value):
    return value is not None and isfinite(value)


def measured_band(edges, value):
    return bisect_right(edges, value) if observed_number(value) else -1


def labeled_band(edges, band):
    return bands(edges, band) if band >= 0 else None


def summary(values):
    values = sorted(value for value in values if observed_number(value))
    n = len(values)
    return dict(n=n, mean=rate(sum(values), n), p50=values[(n - 1) // 2] if n else None)


def is_outfield_fly_out(result, fielding):
    position = fielding['interception_fielder_position'] or fielding['catch_fielder_position']
    return (
        result == 'Out' and position in ('LF', 'CF', 'RF')
        and (fielding['catch_type'] == 'DirectFly'
             or (fielding['catch_type'] is None and fielding['play_type'] == 'CatchPlay'))
    )


OUTFIELD_EV_EDGES = (40, 45, 47.5)
OUTFIELD_VLA_EDGES = (15, 25, 50)
OUTFIELD_MIN_REFERENCE_BALLS = 20


def outfield_window_rows(conn, season):
    field_columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_fielding)')}
    field_names = ('catch_fielder_position', 'interception_fielder_position', 'play_type', 'catch_type')
    field_select = ', '.join(f'f.{name}' if name in field_columns else f'NULL AS {name}'
                             for name in field_names)
    field_record = 'f.seq IS NOT NULL' if field_columns else '0'
    field_join = (
        'LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1'
        if field_columns else ''
    )
    return conn.execute(f'''
        SELECT b.game_id, b.count_seq, b.batter_id, b.result, b.outbound_result, g.stadium_id,
               b.launch_speed, b.launch_angle, b.final_hla_deg,
               b.first_bounce_time, b.fence_impact_time,
               {field_record} AS fielding_recorded, {field_select}
        FROM game g JOIN player_game_batting b ON b.game_id=g.id
        {field_join}
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
          AND b.launch_speed>=? AND b.launch_speed<?
          AND b.launch_angle>=? AND b.launch_angle<?
          AND b.outbound_result IN ({FAIR_TRAJECTORY_SQL})
    ''', (season, OUTFIELD_EV_EDGES[0], OUTFIELD_EV_EDGES[-1],
          OUTFIELD_VLA_EDGES[0], OUTFIELD_VLA_EDGES[-1]))


def outfield_geometry(play):
    return (measured_band(OUTFIELD_EV_EDGES, play['launch_speed']),
            measured_band(OUTFIELD_VLA_EDGES, play['launch_angle']),
            measured_band(HLA_EDGES, play['final_hla_deg']))


def outfield_rates(counts):
    balls, hits = counts['balls'], counts['hits']
    doubles = counts['doubles'] - counts['ground_rule_doubles']
    advance_hits = hits - counts['ground_rule_doubles']
    return dict(
        balls=balls, hits=hits, hit_rate=rate(hits, balls),
        recorded_outfield_catches=counts['recorded_outfield_catches'],
        recorded_outfield_catch_rate=rate(counts['recorded_outfield_catches'], balls),
        fielding_records=counts['fielding_records'],
        doubles=counts['doubles'], ground_rule_doubles=counts['ground_rule_doubles'],
        non_awarded_hits=advance_hits, non_awarded_doubles=doubles,
        double_rate_given_non_awarded_hit=rate(doubles, advance_hits),
    )


def matched_outfield_rates(groups):
    target_total, reference_total = Counter(), Counter()
    target_hits_with_reference = target_doubles_with_reference = 0
    expected_hits = expected_catches = expected_doubles = 0.0
    matched_cells = 0
    for target, reference in groups.values():
        if not target['balls'] or reference['balls'] < OUTFIELD_MIN_REFERENCE_BALLS:
            continue
        matched_cells += 1
        target_total.update(target)
        reference_total.update(reference)
        t, r = outfield_rates(target), outfield_rates(reference)
        expected_hits += t['balls'] * r['hit_rate']
        expected_catches += t['balls'] * r['recorded_outfield_catch_rate']
        if r['non_awarded_hits']:
            target_hits_with_reference += t['non_awarded_hits']
            target_doubles_with_reference += t['non_awarded_doubles']
            expected_doubles += t['non_awarded_hits'] * r['double_rate_given_non_awarded_hit']
    return dict(
        cells=matched_cells, target=outfield_rates(target_total), reference=outfield_rates(reference_total),
        expected_target_hits=expected_hits,
        expected_target_hit_rate=rate(expected_hits, target_total['balls']),
        expected_target_recorded_outfield_catch_rate=rate(expected_catches, target_total['balls']),
        target_hits_compared_for_doubles=target_hits_with_reference,
        target_double_rate_on_compared_hits=rate(target_doubles_with_reference, target_hits_with_reference),
        expected_target_double_rate_on_compared_hits=rate(expected_doubles, target_hits_with_reference),
    )


def outfield_hit_audit(conn, season, batter_id):
    player = conn.execute(
        'SELECT id, team_id, first_name, last_name FROM player_info WHERE id=? AND team_id IS NOT NULL', (batter_id,),
    ).fetchone()
    if player is None:
        raise ValueError(f'unknown batter ID {batter_id}')
    totals = (Counter(), Counter())
    by_ev_vla = defaultdict(lambda: (Counter(), Counter()))
    by_direction = defaultdict(lambda: (Counter(), Counter()))
    by_stadium = defaultdict(lambda: (Counter(), Counter()))
    for play in outfield_window_rows(conn, season):
        result = play['result']
        if result not in IN_PLAY_RESULTS:
            continue
        cohort = int(play['batter_id'] != batter_id)
        counts = Counter(
            balls=1, hits=int(result in NON_HR_HITS), doubles=int(result == 'Double'),
            ground_rule_doubles=int(result == 'Double' and play['outbound_result'] == 'GroundRuleDouble'),
            fielding_records=int(play['fielding_recorded']),
            recorded_outfield_catches=int(is_outfield_fly_out(result, play)),
        )
        ev, vla, hla = outfield_geometry(play)
        totals[cohort].update(counts)
        by_ev_vla[ev, vla][cohort].update(counts)
        if hla >= 0:
            direction = (ev, vla, hla)
            by_direction[direction][cohort].update(counts)
            if play['stadium_id'] is not None:
                by_stadium[(*direction, play['stadium_id'])][cohort].update(counts)
    return dict(
        player=dict(player),
        definitions=dict(
            population='Completed regular-season non-HR balls in play with EV [40,47.5) m/s and VLA [15,50) degrees.',
            reference='All other batters. Expected rates apply their cell rates to the target distribution.',
            catches='Recorded LF/CF/RF direct catches for outs, using CatchPlay when catch type is missing. '
                    'Interpret alongside fielding-record coverage.',
            doubles='Doubles as a share of hits after excluding recorded ground-rule doubles. '
                    'Direction and stadium matching do not control for fielding or runner speed.',
        ),
        matching_edges=dict(
            exit_speed_ms=OUTFIELD_EV_EDGES, vertical_angle_deg=OUTFIELD_VLA_EDGES,
            horizontal_angle_deg=HLA_EDGES, min_reference_balls=OUTFIELD_MIN_REFERENCE_BALLS,
        ),
        raw=dict(target=outfield_rates(totals[0]), reference=outfield_rates(totals[1])),
        matched=dict(
            ev_vla=matched_outfield_rates(by_ev_vla),
            ev_vla_direction=matched_outfield_rates(by_direction),
            ev_vla_direction_stadium=matched_outfield_rates(by_stadium),
        ),
    )


AIR_SAMPLE_FIELDS = ('air_samples', 'height_ok_samples', 'reachable_samples', 'risk_ok_samples')
AIR_STAGE_LABELS = (
    'all_filtered', 'no_air_samples', 'no_catchable_height', 'too_late', 'risk_rejected', 'passed_risk',
)
AIR_OUTCOMES = ('hit', 'recorded_outfield_catch', 'other')
AIR_PROBES = ('fine_probe', 'coarse_probe')
AIR_FILTER_ARMS = ('current_filters', 'without_direction', 'without_distance', 'without_both')


def outfield_candidate_rows(conn, season):
    columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_fielding_candidate)')}
    if not columns:
        return ()
    fields = ('evaluated', 'lane_eligible', 'distance_eligible', 'interception_error_type',
              'air_probe_max_margin_sec', 'air_probe_max_margin_time_sec')
    fields += tuple(prefix + name for prefix in ('', 'air_probe_', 'air_probe_coarse_')
                    for name in AIR_SAMPLE_FIELDS)
    selected = ', '.join(f'c.{name}' if name in columns else f'NULL AS {name}' for name in fields)
    return conn.execute(f'''
        SELECT c.game_id, c.count_seq, c.fielder_position, {selected}
        FROM player_game_fielding_candidate c JOIN game g ON g.id=c.game_id
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL} AND c.fielder_position IN ('LF','CF','RF')
    ''', (season,))


def air_search_stage(candidate, prefix):
    if not prefix and candidate['evaluated'] == 0:
        return 0
    counts = [candidate[prefix + name] for name in AIR_SAMPLE_FIELDS]
    if any(count is None for count in counts):
        return None
    return 1 + sum(count > 0 for count in counts)


def air_filter_opportunities(candidates, stages):
    """Apply each filter mask to the same set of probe-qualified outfielders."""
    eligibility = [(c['lane_eligible'], c['distance_eligible']) for c in candidates]
    if any(lane not in (0, 1) or distance not in (0, 1) for lane, distance in eligibility):
        return None
    possible = [(lane, distance) for (lane, distance), stage in zip(eligibility, stages) if stage == 5]
    return dict(
        current_filters=any(lane and distance for lane, distance in possible),
        without_direction=any(distance for _, distance in possible),
        without_distance=any(lane for lane, _ in possible),
        without_both=bool(possible),
    )


def classify_outfield_air_play(play, candidates):
    searches = {}
    for key, prefix in (('normal', ''), ('fine_probe', 'air_probe_'), ('coarse_probe', 'air_probe_coarse_')):
        stages = [air_search_stage(candidate, prefix) for candidate in candidates]
        if len(stages) == 3 and all(stage is not None for stage in stages):
            searches[key] = stages
    best_margin = None
    if 'fine_probe' in searches:
        measured = [c for c in candidates if observed_number(c['air_probe_max_margin_sec'])]
        best_margin = max(measured, key=lambda c: c['air_probe_max_margin_sec'], default=None)
    margin = best_margin['air_probe_max_margin_sec'] if best_margin is not None else None
    point_time = best_margin['air_probe_max_margin_time_sec'] if best_margin is not None else None
    end_sec = min((play[key] for key in ('first_bounce_time', 'fence_impact_time')
                   if observed_number(play[key]) and play[key] > 0), default=None)
    flags = []
    if 'normal' in searches and 'fine_probe' in searches and max(searches['normal']) < 5:
        possible = [s for s, p in zip(searches['normal'], searches['fine_probe']) if p == 5]
        if 0 in possible:
            flags.append('filtered_fielder_passed_fine_probe')
        if any(s > 0 for s in possible):
            flags.append('evaluated_fielder_passed_fine_probe_after_normal_failed')
    if ('fine_probe' in searches and 'coarse_probe' in searches
            and max(searches['fine_probe']) == 5 and max(searches['coarse_probe']) < 5):
        flags.append('fine_probe_passed_but_coarse_probe_failed')
    if 'normal' in searches and any(
        stage == 5 and candidate['interception_error_type'] is not None
        for stage, candidate in zip(searches['normal'], candidates)
    ):
        flags.append('normal_air_error_recorded')
    return dict(
        game_id=play['game_id'], count_seq=play['count_seq'], result=play['result'],
        stages={key: AIR_STAGE_LABELS[max(stages)] for key, stages in searches.items()},
        filter_opportunities={key: air_filter_opportunities(candidates, searches[key])
                              for key in AIR_PROBES if key in searches},
        flags=flags, projected_air_window_end_sec=end_sec, best_fine_margin_sec=margin,
        ball_time_at_best_margin_sec=point_time,
        fielder_needed_sec_at_best_margin=(point_time - margin if observed_number(point_time) else None),
    )


def air_filter_trial_profile(plays, probe):
    matched = [
        play['filter_opportunities'][probe]
        for play in plays
        if play['filter_opportunities'].get(probe) is not None
    ]
    opportunities = {arm: sum(ball[arm] for ball in matched) for arm in AIR_FILTER_ARMS}
    baseline = opportunities['current_filters']
    return dict(
        complete_balls=len(matched),
        opportunity_balls=opportunities,
        additional_vs_current={arm: opportunities[arm] - baseline for arm in AIR_FILTER_ARMS[1:]},
        either_relaxation_adds_opportunity=sum(
            not ball['current_filters'] and ball['without_direction'] and ball['without_distance']
            for ball in matched
        ),
        both_relaxations_required=sum(
            ball['without_both'] and not (ball['without_direction'] or ball['without_distance'])
            for ball in matched
        ),
    )


def air_outcome_profiles(rows):
    profiles = {}
    for outcome in AIR_OUTCOMES:
        plays = [classified for _, result, classified in rows if result == outcome]
        profiles[outcome] = dict(
            balls=len(plays),
            searches={key: dict(
                complete_balls=sum(key in play['stages'] for play in plays),
                deepest_stage_counts=Counter(play['stages'][key] for play in plays if key in play['stages']),
            ) for key in ('normal', 'fine_probe', 'coarse_probe')},
            filter_trials={probe: air_filter_trial_profile(plays, probe) for probe in AIR_PROBES},
            flags=Counter(flag for play in plays for flag in play['flags']),
            timing={key: summary(play[key] for play in plays) for key in (
                'projected_air_window_end_sec', 'best_fine_margin_sec', 'ball_time_at_best_margin_sec',
                'fielder_needed_sec_at_best_margin',
            )},
        )
    return profiles


def outfield_air_audit(conn, season, batter_ids):
    players = {row['id']: dict(row) for row in conn.execute(
        'SELECT id, team_id, first_name, last_name FROM player_info WHERE team_id IS NOT NULL',
    )}
    ids = list(dict.fromkeys(batter_ids))
    for pid in ids:
        if pid not in players:
            raise ValueError(f'unknown batter ID {pid}')
    plays = [play for play in outfield_window_rows(conn, season) if play['result'] in IN_PLAY_RESULTS]
    candidates = {(play['game_id'], play['count_seq']): [] for play in plays}
    for row in outfield_candidate_rows(conn, season):
        key = row['game_id'], row['count_seq']
        if key in candidates:
            candidates[key].append(row)
    league = []
    by_batter = defaultdict(list)
    for play in plays:
        outcome = ('hit' if play['result'] in NON_HR_HITS else
                   'recorded_outfield_catch' if is_outfield_fly_out(play['result'], play) else 'other')
        classified = classify_outfield_air_play(play, candidates[play['game_id'], play['count_seq']])
        row = (outfield_geometry(play), outcome, classified)
        league.append(row)
        by_batter[play['batter_id']].append(row)
    comparisons = []
    for pid in ids:
        target = by_batter[pid]
        reference = [row for other, rows in by_batter.items() if other != pid for row in rows]
        reference_counts = Counter(geometry for geometry, _, _ in reference)
        shared = {geometry for geometry, _, _ in target
                  if geometry[-1] >= 0 and reference_counts[geometry] >= OUTFIELD_MIN_REFERENCE_BALLS}
        example_hits = [play for _, outcome, play in target if outcome == 'hit' and play['flags']]
        comparisons.append(dict(
            player=players[pid], target=air_outcome_profiles(target),
            shared_geometry=dict(
                cells=len(shared),
                target=air_outcome_profiles([row for row in target if row[0] in shared]),
                reference=air_outcome_profiles([row for row in reference if row[0] in shared]),
            ),
            example_hits=sorted(example_hits, key=lambda p: (p['game_id'], p['count_seq']))[:10],
        ))
    return dict(
        definitions=dict(
            population='Non-HR balls in play with EV [40,47.5) m/s and vertical angle [15,50) degrees.',
            coverage='Each search needs records for all three outfielders. Missing searches have no stage.',
            stages='Deepest stage reached by any outfielder. Probe bypasses filters and omits live errors.',
            geometry='Common EV/VLA and signed direction bands with at least 20 reference balls. '
                     'Counts within the shared bands are pooled without reweighting.',
            timing='Air window ends at the first saved bounce or wall impact. The probe margin is ball time '
                   'minus fielder needed time, including preparation and travel. The distance is not logged.',
            flags='Flags may overlap. Probe opportunities are geometric and do not guarantee a catch.',
            filter_trials='Apply the saved direction and distance flags separately to the same probe for every arm. '
                         'Complete balls have both flags and probe records for all three outfielders. '
                         'Count a ball once per arm when any eligible outfielder passes the probe. '
                         'The single-filter gains can overlap. Live errors and catch selection are outside the comparison.',
        ),
        league=air_outcome_profiles(league), comparisons=comparisons,
    )


def hard_contact_rows(conn, season):
    optional = []
    for alias, table, names in (
        ('b', 'player_game_batting', VERTICAL_INPUTS),
        ('f', 'player_game_fielding', ('interception_fielder_position', 'selection_path', 'catch_type')),
    ):
        columns = {row['name'] for row in conn.execute(f'PRAGMA table_info({table})')}
        optional.extend(f'{alias}.{name}' if name in columns else f'NULL AS {name}' for name in names)
    return conn.execute(f'''
        SELECT b.batter_id, b.result, b.launch_speed, b.launch_angle, b.final_hla_deg,
               b.first_bounce_time, b.first_bounce_distance, b.first_bounce_angle,
               f.seq IS NOT NULL AS has_fielding, f.catch_fielder_position, f.time_to_field,
               r.seq IS NOT NULL AS has_primary_play, r.throw_target_base, r.target_runner_id,
               r.defense_time, r.runner_time, r.ruling, {', '.join(optional)}
        FROM game g JOIN player_game_batting b ON b.game_id=g.id
        LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
        LEFT JOIN player_game_running r ON r.game_id=b.game_id AND r.count_seq=b.count_seq
          AND r.seq=(SELECT MIN(saved.seq) FROM player_game_running saved
                     WHERE saved.game_id=b.game_id AND saved.count_seq=b.count_seq AND saved.event='GrounderPlay')
        WHERE g.season=? AND {COMPLETED_REGULAR_SQL}
          AND b.launch_speed>=45 AND b.launch_angle IS NOT NULL
          AND b.result IN ({FAIR_SQL}) AND b.outbound_result IN ({FAIR_TRAJECTORY_SQL})
    ''', (season,))


def first_base_phase(play, field):
    if not play['has_primary_play']:
        return 'no_primary_grounder_play', {}
    if not play['throw_target_base']:
        return 'base_unrecorded', {}
    if play['throw_target_base'] != 'First':
        return 'other_base', {}
    if play['target_runner_id'] != play['batter_id']:
        return 'first_base_target_unverified', {}
    runner, defense = play['runner_time'], play['defense_time']
    if not (observed_number(runner) and runner > 0 and observed_number(defense) and defense >= 0):
        return 'first_base_times_missing', {}
    margin = defense - runner
    if (field is not None and defense < field) or play['ruling'] != ('Safe' if margin >= 0 else 'Out'):
        return 'first_base_times_inconsistent', {}
    times = dict(batter_first_sec=runner, defense_first_sec=defense, defense_minus_batter_sec=margin)
    if field is not None:
        times['defense_after_field_sec'] = defense - field
    if margin < 0:
        return 'defense_before_batter', times
    if field is None:
        return 'safe_field_time_missing', times
    if field >= runner:
        return 'fielding_completed_at_or_after_batter', times
    return 'delivery_completed_at_or_after_batter', times


def bounce_checkpoint(play, field):
    bounce = play['first_bounce_time']
    if not observed_number(bounce) or bounce < 0:
        return 'no_saved_bounce', -1, -1
    if field is not None and bounce > field:
        return 'projected_after_fielding', -1, -1
    status = 'by_fielding' if field is not None else 'field_time_unrecorded'
    return (status, measured_band(BOUNCE_DISTANCE_EDGES, play['first_bounce_distance']),
            measured_band(HLA_EDGES, play['first_bounce_angle']))


def low_contact_line(counts):
    n = counts.total()
    return dict(balls=n, singles=counts['Single'], single_rate=rate(counts['Single'], n),
                outcomes={result: counts[result] for result in IN_PLAY_RESULTS})


def shared_geometry_rates(geometry):
    top, others = (geometry[cohort] for cohort in HARD_CONTACT_COHORTS)
    shared = sorted(key for key in top.keys() & others.keys() if key[2] >= 0)
    shared_balls = sum(top[key].total() + others[key].total() for key in shared)
    return dict(cells=len(shared), **{
        cohort: dict(
            shared_balls=sum(groups[key].total() for key in shared),
            total_balls=sum(cell.total() for cell in groups.values()),
            standardized_single_rate=rate(sum(
                (top[key].total() + others[key].total()) * groups[key]['Single'] / groups[key].total()
                for key in shared
            ), shared_balls),
        )
        for cohort, groups in geometry.items()
    })


def hard_contact_audit(conn, season, top_ids):
    geometry = {cohort: defaultdict(Counter) for cohort in HARD_CONTACT_COHORTS}
    bounces = defaultdict(Counter)
    fielding = defaultdict(list)
    vertical_angles = defaultdict(list)
    vertical_offsets = defaultdict(list)
    for play in hard_contact_rows(conn, season):
        ev, angle = play['launch_speed'], play['launch_angle']
        result = play['result']
        cohort = 'top_qualified' if play['batter_id'] in top_ids else 'other_batters'
        ev_band = measured_band(HARD_EV_EDGES, ev)
        z = play['contact_offset_z_m']
        z_band = measured_band(CONTACT_Z_CM_EDGES, 100 * z if observed_number(z) else None)
        for cohort_key in ('league', cohort):
            vertical_angles[cohort_key, measured_band(HARD_VLA_EDGES, angle)].append(play)
            vertical_offsets[cohort_key, ev_band, z_band].append(play)
        if result not in IN_PLAY_RESULTS or not 0 <= angle < 10:
            continue
        angle_band = measured_band(LOW_VLA_EDGES, angle)
        hla_band = measured_band(HLA_EDGES, play['final_hla_deg'])
        geometry[cohort][ev_band, angle_band, hla_band][result] += 1
        field = play['time_to_field']
        field = field if observed_number(field) and field >= 0 else None
        bounces[(cohort, *bounce_checkpoint(play, field))][result] += 1
        phase, times = first_base_phase(play, field)
        position = play['interception_fielder_position'] or play['catch_fielder_position']
        key = (cohort, result, bool(play['has_fielding']), position or 'Unknown',
               play['selection_path'] or 'Unknown', play['catch_type'] or 'Unknown', phase)
        fielding[key].append(dict(field_complete_sec=field, **times))

    return dict(
        definitions=dict(
            low_angle='Non-HR terminal fair balls in play with EV >=45 m/s and saved VLA [0°,10°).',
            geometry='Signed HLA is field-relative. Shared cells require known HLA and at least one ball per cohort. Both standardized rates use pooled cell weights. Counts show shared coverage.',
            first_bounce='Saved first bounce by the first fielding completion. A projected bounce after fielding carries no location in this report. When fielding time is absent, bounce timing is unverified.',
            first_base='First saved GrounderPlay only. An observed first-base play must target the batter. Positive defense-minus-batter time means the batter was earlier; a tie is safe. Time after fielding includes transfer, throw, receipt, or carry. Missing plays have no inferred timing.',
            vertical_contact='Terminal measured fair contact with EV >=45 m/s, including HR. Signed contact Z in centimeters is positive toward higher VLA in the live launch calculation. Null bands identify missing observations.',
        ),
        low_angle_by_geometry=[
            dict(cohort=cohort, ev_ms=bands(HARD_EV_EDGES, ev), vla_deg=bands(LOW_VLA_EDGES, vla),
                 hla_deg=labeled_band(HLA_EDGES, hla), **low_contact_line(counts))
            for cohort, cells in geometry.items() for (ev, vla, hla), counts in sorted(cells.items())
        ],
        low_angle_shared_geometry=shared_geometry_rates(geometry),
        low_angle_by_first_bounce=[
            dict(cohort=cohort, phase=phase, distance_m=labeled_band(BOUNCE_DISTANCE_EDGES, distance),
                 angle_deg=labeled_band(HLA_EDGES, angle), **low_contact_line(counts))
            for (cohort, phase, distance, angle), counts in sorted(bounces.items())
        ],
        low_angle_by_fielding_and_first_base=[
            dict(cohort=cohort, result=result, fielding_recorded=recorded, fielder_position=position,
                 selection_path=path, catch_type=catch, first_base_phase=phase, balls=len(records),
                 timing_seconds={metric: summary(row.get(metric) for row in records)
                                 for metric in ('field_complete_sec', 'batter_first_sec', 'defense_first_sec',
                                                'defense_minus_batter_sec', 'defense_after_field_sec')})
            for (cohort, result, recorded, position, path, catch, phase), records in sorted(fielding.items())
        ],
        hard_by_launch_angle=[
            dict(cohort=cohort, vla_deg=bands(HARD_VLA_EDGES, vla), balls=len(plays),
                 home_runs=sum(row['result'] == 'HomeRun' for row in plays),
                 vertical_cm={name.removesuffix('_m'): summary(
                     100 * row[name] for row in plays if observed_number(row[name])
                 ) for name in VERTICAL_INPUTS})
            for (cohort, vla), plays in sorted(vertical_angles.items())
        ],
        hard_by_vertical_offset=[
            dict(cohort=cohort, ev_ms=bands(HARD_EV_EDGES, ev), contact_offset_z_cm=labeled_band(CONTACT_Z_CM_EDGES, z),
                 balls=len(plays), launch_angle_deg=summary(row['launch_angle'] for row in plays),
                 vla_at_least_20=sum(row['launch_angle'] >= 20 for row in plays),
                 vla_at_least_30=sum(row['launch_angle'] >= 30 for row in plays),
                 home_runs=sum(row['result'] == 'HomeRun' for row in plays))
            for (cohort, ev, z), plays in sorted(vertical_offsets.items())
        ],
    )


def compare_batters(conn, season, limit, players, batter_id, batter_line, *, batted_balls=False,
                    contact_ev=None):
    """Compare the selected batter with active hitters on their current roster."""
    raw = {player['batter_id']: player for player in players}
    cache_table = 'batting_stat_totals' if season is None else 'game_batting_stat_cache'
    cache_columns = {row['name'] for row in conn.execute(f'PRAGMA table_info({cache_table})')}
    cached = {}
    if {'pa', 'ab', 'homerun', 'single', 'double', 'triple'} <= cache_columns:
        cache_source = 'batting_stat_totals c' if season is None else (
            'game_batting_stat_cache c JOIN game g ON g.id=c.game_id WHERE g.season=?'
        )
        cached = {row['player_id']: dict(row) for row in conn.execute(f'''
            SELECT c.player_id,SUM(c.pa) AS pa,SUM(c.ab) AS ab,SUM(c.homerun) AS hr,
                   SUM(c.single+c.double+c.triple+c.homerun) AS hits
            FROM {cache_source} GROUP BY c.player_id
        ''', () if season is None else (season,))}
        for line in cached.values():
            line['ba'] = line['hits'] / line['ab'] if line['ab'] else None
            line['hr_per_pa'] = line['hr'] / line['pa'] if line['pa'] else None
    if batter_line is not None:
        source = cached or raw
        matches = [key for key, row in source.items() if (row['pa'], row['hr']) == tuple(batter_line)]
        if len(matches) != 1:
            pa, hr = batter_line
            if matches:
                raise ValueError(f'{pa} PA / {hr} HR matches batter IDs {matches}; use --batter-id')
            raise ValueError(f'no batter matches {pa} PA / {hr} HR in the selected scope; use --batter-id')
        batter_id = matches[0]
    if batter_id not in raw:
        raise ValueError(f'no batting logs for batter ID {batter_id} in the selected scope')

    info = conn.execute('SELECT team_id FROM player_info WHERE id=? AND team_id IS NOT NULL', (batter_id,)).fetchone()
    if info is None:
        raise ValueError(f'no roster information for batter ID {batter_id}')
    roster = {row['id']: dict(row) for row in conn.execute('''
        SELECT id,team_id,first_name,last_name FROM player_info WHERE team_id IS ?
    ''', (info['team_id'],))}
    peers = sorted(
        (pid for pid in roster if pid != batter_id and raw.get(pid, {}).get('pa', 0) > 0),
        key=lambda pid: (-raw[pid]['pa'], pid),
    )[:limit]
    ids = [batter_id, *peers]
    placeholders = ','.join('?' for _ in ids)
    skills = {row['player_id']: dict(row) for row in conn.execute(
        f'SELECT * FROM batter_info WHERE player_id IN ({placeholders})', ids
    )}
    columns = {row['name'] for row in conn.execute('PRAGMA table_info(player_game_batting)')}
    swung = 'b.decision_swung' if 'decision_swung' in columns else 'NULL'
    by_player = defaultdict(list)
    for row in conn.execute(f'''
        SELECT b.batter_id,g.stadium_id,s.name AS stadium_name,b.result,b.outbound_result,
               b.adjusted_contact_type,b.launch_speed,b.launch_angle,b.final_hla_deg,
               b.first_bounce_time,{swung} AS swung
        FROM player_game_batting b JOIN game g ON g.id=b.game_id
        LEFT JOIN stadium s ON s.id=g.stadium_id
        WHERE (? IS NULL OR g.season=?) AND b.batter_id IN ({placeholders})
    ''', (season, season, *ids)):
        by_player[row['batter_id']].append(row)

    def profile(pid):
        line = cached.get(pid)
        raw_line = raw[pid]
        return dict(player=roster[pid], skills=skills.get(pid), raw=raw_line, cached=line,
                    hr_matches_cache=(raw_line['hr'] == line['hr']) if line is not None else None,
                    batting=batting_profile(by_player[pid]))

    report = dict(
        scope=dict(season=season, all_seasons=season is None, team_id=info['team_id']),
        definitions=dict(
            teammates='Other hitters on the current roster, ordered by raw PA in this scope.',
            raw_pa='Terminal batting results including BB/HBP. Raw AB/BA may differ from cache because the cache identifies sacrifice flies.',
            swings='Saved swing decision when available. Older logs infer swings from contact type or positive exit speed.',
            contact='A saved swing with positive exit speed, including fouls.',
            fair_contact='A positive-EV contact with a terminal fair batting result and non-foul trajectory.',
            stadium='Uses exposures (raw PA and fair contacts), not just home-run totals.',
            percentiles='Nearest-rank percentiles over contacts. Exit speeds are m/s; angles are degrees.',
        ),
        selected=profile(batter_id), teammates=[profile(pid) for pid in peers],
        teammate_pool=batting_profile(row for pid in peers for row in by_player[pid]),
    )
    if batted_balls:
        report['batted_balls'] = batted_ball_report(conn, season, batter_id, ids, swung)
    if contact_ev is not None:
        fair_results = tuple(result for result in AB_RESULTS if result != 'Strikeout')
        report['contact_ev'] = contact_ev_report(conn, season, batter_id, ids, swung, fair_results, contact_ev)
    return report


def batted_ball_report(conn, season, batter_id, ids, swung):
    """Attach saved flight checkpoints and first fielding records to fair contacts."""
    fielding_table = 'player_game_fielding'
    fielding_columns = {row['name'] for row in conn.execute(f'PRAGMA table_info({fielding_table})')}
    fielding_fields = ('catch_fielder_position', 'interception_fielder_position', 'selection_path',
                       'play_type', 'catch_type', 'error_type', 'time_to_field', 'catch_time_sec',
                       'catch_z_m', 'waiting_time_sec', 'final_fielder_id', 'final_fielder_position')
    fielding_select = ', '.join(f'f.{name}' if name in fielding_columns else f'NULL AS {name}'
                                for name in fielding_fields)
    fielding_join = (
        f'LEFT JOIN {fielding_table} f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1'
        if fielding_columns else ''
    )
    fielding_seq = 'f.seq' if fielding_columns else 'NULL'
    placeholders = ','.join('?' for _ in ids)
    game_scope = 'FROM player_game_batting b JOIN game g ON g.id=b.game_id'
    conditions = f'''WHERE (?1 IS NULL OR g.season=?1) AND b.batter_id IN ({placeholders})
        AND b.launch_speed>0 AND b.result IN ({FAIR_SQL}) AND b.outbound_result<>'Foul'
        AND COALESCE({swung},1)<>0'''
    params = (season, *ids)
    plays = []
    for saved in conn.execute(f'''
        SELECT b.game_id, b.count_seq, b.batter_id, b.pitcher_id, g.season, g.stadium_id,
               b.result, b.outbound_result, b.adjusted_contact_type,
               b.launch_speed, b.launch_angle, b.final_hla_deg,
               b.polar_distance, b.polar_angle, b.total_time,
               b.first_bounce_distance, b.first_bounce_angle, b.first_bounce_time,
               b.fence_impact_distance, b.fence_impact_angle, b.fence_impact_time,
               {fielding_seq} AS fielding_seq, {fielding_select}
        {game_scope} {fielding_join}
        {conditions}
        ORDER BY b.game_id, b.count_seq
    ''', params):
        play = dict(saved)
        play['cohort'] = 'selected' if play['batter_id'] == batter_id else 'teammate'
        has_fielding = play.pop('fielding_seq') is not None
        fielding = {name: play.pop(name) for name in fielding_fields}
        play['first_fielding'] = fielding if has_fielding else None
        play['outfield_fly_out'] = is_outfield_fly_out(play['result'], fielding)
        plays.append(play)

    candidate_table = 'player_game_fielding_candidate'
    has_candidates = conn.execute('SELECT 1 FROM sqlite_master WHERE type=\'table\' AND name=?',
                                  (candidate_table,)).fetchone()
    candidates = None
    if has_candidates:
        candidates = [dict(row) for row in conn.execute(f'''
            SELECT c.game_id, c.count_seq, c.fielder_position, c.fielder_id, c.lane_eligible, c.distance_eligible,
                   c.evaluated, c.air_samples, c.reachable_samples, c.risk_ok_samples,
                   c.max_air_margin_sec, c.required_margin_sec, c.end_reason,
                   c.interception_catch_type, c.interception_time_sec, c.selected, c.selected_path
            {game_scope}
            JOIN {candidate_table} c ON c.game_id=b.game_id AND c.count_seq=b.count_seq
            {conditions} AND c.fielder_position IN ('LF','CF','RF')
            ORDER BY c.game_id, c.count_seq, c.fielder_position
        ''', params)]
    stadium_ids = sorted({play['stadium_id'] for play in plays if play['stadium_id'] is not None})
    stadium_columns = {row['name'] for row in conn.execute('PRAGMA table_info(stadium)')}
    stadium_fields = ('id', 'name', 'foul_pole_distance', 'center_fence_distance', 'fence_height', 'fence_line')
    stadium_select = ', '.join(name if name in stadium_columns else f'NULL AS {name}'
                               for name in stadium_fields)
    stadium_parameters = ','.join('?' for _ in stadium_ids)
    stadiums = [dict(row) for row in conn.execute(f'''
        SELECT {stadium_select} FROM stadium WHERE id IN ({stadium_parameters}) ORDER BY id
    ''', stadium_ids)] if stadium_ids else []
    return dict(
        definitions=dict(
            population='One row per measured terminal fair contact for the selected batter and teammates.',
            units='Distances and heights are meters, times are seconds, speed is m/s, and angles are degrees. '
                  'final_hla_deg is the horizontal launch angle. polar_distance and polar_angle are the saved trajectory endpoint.',
            checkpoints='Bounce and fence checkpoints are saved trajectory projections and can occur after fielding. '
                        'The database does not store the complete trajectory, batted-ball spin, or fence-crossing height.',
            fielding='Sequence 1 of the batted-ball play. Outfield fly outs require an Out and a recorded LF/CF/RF direct '
                     'catch, using CatchPlay when the catch type is unavailable.',
            candidates='Saved outfielder search records keyed by game_id and count_seq. Null means the table is unavailable.',
            stadiums='Current saved stadium geometry keyed by ID; fence_line stores the serialized custom boundary, when present.',
        ),
        plays=plays,
        outfield_candidates=candidates,
        stadiums=stadiums,
    )


def batting_profile(records):
    counts = Counter()
    contact_types = defaultdict(Counter)
    parks = defaultdict(Counter)
    power_bins = defaultdict(Counter)
    ev, angle, hr_ev, hr_angle = [], [], [], []
    for row in records:
        result = row['result']
        park = parks[row['stadium_id'], row['stadium_name']]
        park['pa'] += result in PA_RESULTS
        park['hr'] += result == 'HomeRun'
        kind = row['adjusted_contact_type']
        decision = row['swung']
        measured = row['launch_speed'] > 0
        counts['pitches'] += 1
        counts['pa'] += result in PA_RESULTS
        counts['hr'] += result == 'HomeRun'
        counts['strikeouts'] += result == 'Strikeout'
        if result == 'HomeRun':
            counts['hr_with_prior_bounce'] += row['first_bounce_time'] is not None
            counts['hr_with_foul_launch_angle'] += abs(row['final_hla_deg']) >= 45
            counts['hr_with_other_trajectory_result'] += row['outbound_result'] != 'HomeRun'
        if decision is None:
            if measured or kind in {'SolidContact', 'WeakContact', 'MarginalContact', 'SwungAndMiss'}:
                decision = True
            elif kind == 'Take':
                decision = False
            if decision is not None:
                counts['inferred_swing_decisions'] += 1
        if decision is None:
            counts['unknown_swing_decisions'] += 1
        if not decision:
            continue
        counts['swings'] += 1
        if not measured:
            continue
        counts['contacts'] += 1
        contact_types[kind]['contacts'] += 1
        ev.append(row['launch_speed'])
        angle.append(row['launch_angle'])
        if result not in FAIR_RESULTS or row['outbound_result'] == 'Foul':
            continue
        counts['fair_contacts'] += 1
        counts['non_hr_hits'] += result in ('Single', 'Double', 'Triple')
        park['fair_contacts'] += 1
        cell = power_bins[bisect_right(EV_EDGES, row['launch_speed']), bisect_right(VLA_EDGES, row['launch_angle'])]
        cell['fair_contacts'] += 1
        if result == 'HomeRun':
            contact_types[kind]['hr'] += 1
            cell['hr'] += 1
            hr_ev.append(row['launch_speed'])
            hr_angle.append(row['launch_angle'])

    def distribution(values):
        if not values:
            return None
        values.sort()
        n = len(values)
        return dict(n=n, mean=sum(values) / n, p50=values[(50*n - 1)//100],
                    p90=values[(90*n - 1)//100], p95=values[(95*n - 1)//100], max=values[-1])

    return dict(
        **{key: counts[key] for key in ('pitches','pa','swings','contacts','fair_contacts','hr','strikeouts',
                                       'inferred_swing_decisions','unknown_swing_decisions','hr_with_prior_bounce',
                                       'hr_with_foul_launch_angle','hr_with_other_trajectory_result')},
        contact_per_swing=rate(counts['contacts'], counts['swings']),
        solid_contact_per_swing=rate(contact_types.get('SolidContact', {}).get('contacts', 0), counts['swings']),
        hr_per_pa=rate(counts['hr'], counts['pa']),
        hr_per_fair_contact=rate(len(hr_ev), counts['fair_contacts']),
        strikeout_per_pa=rate(counts['strikeouts'], counts['pa']),
        non_hr_hit_per_non_hr_fair_contact=rate(counts['non_hr_hits'], counts['fair_contacts'] - len(hr_ev)),
        ev_ms=distribution(ev), launch_angle_deg=distribution(angle),
        home_run_ev_ms=distribution(hr_ev), home_run_launch_angle_deg=distribution(hr_angle),
        contact_types={kind: dict(contacts=c['contacts'], hr=c['hr']) for kind, c in sorted(contact_types.items())},
        by_stadium=[dict(stadium_id=sid, stadium_name=name, pa=c['pa'], hr=c['hr'],
                         fair_contacts=c['fair_contacts'], hr_per_pa=rate(c['hr'], c['pa']),
                         hr_per_fair_contact=rate(c['hr'], c['fair_contacts']))
                    for (sid, name), c in sorted(parks.items(), key=lambda item: (-item[1]['pa'], str(item[0][0])))],
        fair_ev_angle=[dict(ev_ms=bands(EV_EDGES, e), angle_deg=bands(VLA_EDGES, a),
                            fair_contacts=c['fair_contacts'], hr=c['hr'])
                       for (e, a), c in sorted(power_bins.items())],
    )


def bands(edges, index):
    return [edges[index - 1] if index else None, edges[index] if index < len(edges) else None]


def outcomes(counts):
    return {result: counts[result] for result in FAIR_RESULTS}


def ev_vla_grid(grid):
    return [
        dict(ev_ms=bands(EV_EDGES, ev), vla_deg=bands(VLA_EDGES, vla), fair_contacts=counts.total(),
             home_run_rate=counts['HomeRun'] / counts.total(), outcomes=outcomes(counts))
        for (ev, vla), counts in sorted(grid.items())
    ]


def in_power_window(ev, vla):
    return ev >= 40 and 20 <= vla < 50


def wall_before_fielding(hit):
    wall_time, field_time = hit['fence_impact_time'], hit['time_to_field']
    return wall_time is not None and (field_time is None or wall_time <= field_time)


def airborne_wall_impact(hit):
    bounce_time = hit['first_bounce_time']
    return wall_before_fielding(hit) and (bounce_time is None or hit['fence_impact_time'] < bounce_time)


def extra_base_audit(conn, season):
    """Use first fielding and ordinary batted-ball running rows, one row per play."""
    grid = defaultdict(Counter)
    conversion = defaultdict(Counter)
    timing = defaultdict(list)
    flight = Counter()
    for hit in conn.execute(f"""
        SELECT b.result, b.launch_speed, b.launch_angle, b.outbound_result,
               b.fence_impact_time, b.first_bounce_time, b.first_bounce_distance,
               b.first_bounce_angle, b.fielder_position,
               f.time_to_field, f.catch_type, f.play_type,
               r.defense_time,
               CASE WHEN r.target_runner_id=b.batter_id THEN r.runner_time END AS batter_target_time,
               r.throw_target_base
        FROM player_game_batting b
        JOIN game g ON g.id=b.game_id
        LEFT JOIN player_game_fielding f ON f.game_id=b.game_id AND f.count_seq=b.count_seq AND f.seq=1
        LEFT JOIN player_game_running r ON r.game_id=b.game_id AND r.count_seq=b.count_seq
          AND r.seq=(SELECT MIN(saved.seq) FROM player_game_running saved
                     WHERE saved.game_id=b.game_id AND saved.count_seq=b.count_seq
                       AND saved.event='GrounderPlay')
        WHERE (?1 IS NULL OR g.season=?1) AND b.launch_speed>0
          AND b.result IN ({FAIR_SQL}) AND b.outbound_result IN ('InField','HomeRun','GroundRuleDouble')
    """, (season,)):
        result = hit['result']
        ev, vla = hit['launch_speed'], hit['launch_angle']
        grid[bisect_right(EV_EDGES, ev), bisect_right(VLA_EDGES, vla)][result] += 1

        field_time = hit['time_to_field']
        bounce_time = hit['first_bounce_time']
        deep_gap = (
            hit['first_bounce_distance'] is not None and hit['first_bounce_distance'] >= 75
            and hit['first_bounce_angle'] is not None and 8 <= abs(hit['first_bounce_angle']) < 18
            and bounce_time is not None and (field_time is None or bounce_time <= field_time)
        )
        if in_power_window(ev, vla):
            flight['fair_contacts'] += 1
            if result == 'HomeRun':
                flight['home_runs'] += 1
            elif airborne_wall_impact(hit):
                flight['airborne_wall_impacts'] += 1

        if result == 'HomeRun':
            continue
        if hit['outbound_result'] == 'GroundRuleDouble':
            location = 'ground_rule_double'
        elif wall_before_fielding(hit):
            location = 'wall_impact'
        elif deep_gap:
            location = 'deep_gap_first_bounce'
        elif hit['fielder_position'] in ('LF', 'CF', 'RF'):
            location = 'other_outfield'
        else:
            location = 'other_or_unknown'
        fielding = hit['catch_type'] or hit['play_type'] or 'unrecorded'
        conversion[location, fielding][result] += 1
        for metric in ('time_to_field', 'defense_time', 'batter_target_time'):
            value = hit[metric]
            if value is not None and value > 0:
                target = hit['throw_target_base'] if metric == 'batter_target_time' else None
                timing[location, fielding, result, metric, target].append(value)

    return dict(
        definitions=dict(
            population='Positive-EV terminal fair results, including HR. EV is m/s and angles are degrees. Bins are lower-inclusive and upper-exclusive; null is unbounded.',
            power_window='EV >= 40 m/s and 20 <= VLA < 50 degrees; a descriptive slice, not a home-run eligibility rule.',
            wall_impact='Saved fair wall impact at or before first recorded fielding; if fielding time is absent, timing is unverified.',
            deep_gap_first_bounce='First bounce at least 75 m from home and absolute spray angle [8,18) degrees, at or before first recorded fielding when present. Uses nominal gap sectors, not dynamic fielder positions.',
            timing='First fielding time and first GrounderPlay defense time. Batter target time is only recorded when the throw targets the batter; it is grouped by actual target base. Missing observations are omitted. These logs do not record the batter’s unattempted base-arrival times or fence-crossing height.',
        ),
        ev_vla=ev_vla_grid(grid),
        power_window={key: flight[key] for key in ('fair_contacts', 'home_runs', 'airborne_wall_impacts')},
        conversion=[
            dict(location=location, fielding=fielding, balls=counts.total(), outcomes=outcomes(counts))
            for (location, fielding), counts in sorted(conversion.items())
        ],
        timing_seconds=[
            dict(location=location, fielding=fielding, result=result, metric=metric, target_base=target,
                 n=len(values), mean=sum(values) / len(values), min=min(values), max=max(values))
            for (location, fielding, result, metric, target), values in sorted(timing.items())
        ],
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--season', type=int, help='Defaults to the latest completed regular season with --league-batting, otherwise all seasons')
    parser.add_argument('--extra-base', action='store_true', help='Include saved fair-contact and extra-base conversion diagnostics')
    parser.add_argument('--hard-contact', action='store_true',
                        help='With --league-batting, diagnose low-angle fielding and vertical contact at EV >=45 m/s')
    parser.add_argument('--pitcher-matchups', action='store_true',
                        help='With --league-batting, split batting by opposing pitcher cohort and report league pitching workload')
    parser.add_argument('--babip-fielding', action='store_true',
                        help='Break down league BABIP by trajectory, fielding and air reach')
    parser.add_argument('--babip-contact-mix', action='store_true',
                        help='With --league-batting, compare each qualified batter with others in the same EV/VLA bands')
    parser.add_argument('--power-batter-id', type=int, action='append', default=[],
                        help='With --league-batting, audit power, pitch heights and matched launch bands. Repeat for more batters.')
    parser.add_argument('--two-strike', action='store_true',
                        help='With --league-batting, audit how often batting leaders reach two strikes and what follows')
    parser.add_argument('--two-strike-batter-id', type=int, action='append', default=[],
                        help='With --league-batting, audit this batter instead of the default leaders. Repeat for more batters.')
    parser.add_argument('--outfield-hit-batter-id', type=int,
                        help='With --league-batting, compare a batter’s hit and double rates on matched balls in play')
    parser.add_argument('--outfield-air-batter-id', type=int, action='append', default=[],
                        help='With --league-batting, audit outfield catch opportunities for a batter. Repeat for more batters.')
    parser.add_argument('--batted-balls', action='store_true',
                        help='With --batter-id or --batter-line, include per-ball flight and fielding logs')
    parser.add_argument('--contact-ev', type=float, metavar='BAT_SPEED_MS',
                        help='With --season and a selected batter, audit EV at this effective bat speed')
    parser.add_argument('--top', type=int, default=10)
    target = parser.add_mutually_exclusive_group()
    target.add_argument('--batter-id', type=int, help='Compare this batter with the --top current teammates by PA')
    target.add_argument('--batter-line', type=int, nargs=2, metavar=('PA', 'HR'),
                        help='Select the batter by displayed PA and HR, then compare with teammates')
    target.add_argument('--league-batting', action='store_true',
                        help='Compare the --top qualified batting-average leaders with the league')
    target.add_argument('--home-run-pitch-window', action='store_true',
                        help='Export fair contacts at 45–50 m/s and 30–40 degrees and compare with all pitches')
    options = parser.parse_args()
    if options.top < 1:
        parser.error('--top must be positive')
    if options.extra_base and (options.batter_id is not None or options.batter_line is not None):
        parser.error('--extra-base is only available in the league audit')
    if options.extra_base and options.home_run_pitch_window:
        parser.error('--extra-base and --home-run-pitch-window are independent reports; choose one')
    if options.extra_base and options.league_batting:
        parser.error('--extra-base and --league-batting are independent reports; choose one')
    if options.hard_contact and not options.league_batting:
        parser.error('--hard-contact requires --league-batting')
    if options.pitcher_matchups and not options.league_batting:
        parser.error('--pitcher-matchups requires --league-batting')
    if options.babip_contact_mix and not options.league_batting:
        parser.error('--babip-contact-mix requires --league-batting')
    if (options.two_strike or options.two_strike_batter_id) and not options.league_batting:
        parser.error('--two-strike and --two-strike-batter-id require --league-batting')
    if options.outfield_hit_batter_id is not None and not options.league_batting:
        parser.error('--outfield-hit-batter-id requires --league-batting')
    if options.outfield_air_batter_id and not options.league_batting:
        parser.error('--outfield-air-batter-id requires --league-batting')
    try:
        report = audit(db_from_env(), options.season, options.top, options.extra_base,
                       batter_id=options.batter_id, batter_line=options.batter_line,
                       league_batting=options.league_batting, hard_contact=options.hard_contact,
                       pitcher_matchups=options.pitcher_matchups, babip_contact_mix=options.babip_contact_mix,
                       fielding=options.babip_fielding, batted_balls=options.batted_balls, contact_ev=options.contact_ev,
                       outfield_hit_batter_id=options.outfield_hit_batter_id,
                       outfield_air_batter_ids=options.outfield_air_batter_id,
                       two_strike=options.two_strike, two_strike_batter_ids=options.two_strike_batter_id,
                       home_run_pitch_window=options.home_run_pitch_window, power_batter_ids=options.power_batter_id)
    except (ValueError, sqlite3.Error) as exc:
        parser.exit(1, f'offense audit failed: {exc}\n')
    print(json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
