"""Compare saved exit velocities at the same effective bat speed."""
from collections import Counter, defaultdict
from math import cos, exp, isfinite, pi
from statistics import fmean, median

BAT_SPEED_TOLERANCE_MS = 1e-6
EV_REPLAY_TOLERANCE_MS = 1e-5


def table_columns(conn, table):
    return {row['name'] for row in conn.execute(f'PRAGMA table_info({table})')}


def season_roster_power_median(conn, season):
    # Same roster and exhibition fallback as load_season_roster_swing_powers.
    if not table_columns(conn, 'defense_skills') or 'game_type' not in table_columns(conn, 'game'):
        return None
    powers = [row[0] for row in conn.execute('''
        WITH season_games AS (
            SELECT away_team_id, home_team_id, game_type FROM game WHERE season=?
        ), roster_games AS (
            SELECT away_team_id, home_team_id FROM season_games
            WHERE game_type='Regular'
               OR NOT EXISTS (SELECT 1 FROM season_games WHERE game_type='Regular')
        ), roster_teams AS (
            SELECT away_team_id AS team_id FROM roster_games
            UNION SELECT home_team_id FROM roster_games
        )
        SELECT b.swing_power FROM roster_teams r
        JOIN player_info p ON p.team_id=r.team_id
        JOIN defense_skills d ON d.player_id=p.id
        JOIN batter_info b ON b.player_id=p.id
        WHERE d.position<>'P' COLLATE NOCASE
    ''', (season,))]
    return median(powers) if powers and all(finite(power) for power in powers) else None


def finite(value):
    return isinstance(value, (int, float)) and isfinite(value)


def read_rows(conn, season, ids, swung, fair_results):
    batting = table_columns(conn, 'player_game_batting')

    def field(name):
        return f'b.{name}' if name in batting else 'NULL'

    state_json = 'NULL'
    state_join = ''
    if {'game_id', 'count_seq', 'state_json'} <= table_columns(conn, 'player_game_contact_state'):
        state_json = 'CASE WHEN json_valid(s.state_json) THEN s.state_json END'
        state_join = '''LEFT JOIN player_game_contact_state s
          ON s.game_id=b.game_id AND s.count_seq=b.count_seq'''

    pitch_speed = 'NULL'
    pitch_join = ''
    if {'game_id', 'count_seq', 'pitcher_id', 'speed'} <= table_columns(conn, 'player_game_pitching'):
        pitch_speed = 'p.speed'
        pitch_join = '''LEFT JOIN player_game_pitching p
          ON p.game_id=b.game_id AND p.count_seq=b.count_seq AND p.pitcher_id=b.pitcher_id'''

    id_params = ','.join('?' for _ in ids)
    result_params = ','.join('?' for _ in fair_results)
    return conn.execute(f'''
        SELECT b.batter_id,b.result,b.launch_speed AS ev,b.launch_angle AS vla,
               {field('bat_speed')} AS bat_speed,{pitch_speed} AS pitch_speed,i.swing_power AS power,
               {field('timing_impact_x_m')} AS depth,
               {field('thickness_offset_m')} AS thickness,{field('length_offset_m')} AS length,
               COALESCE(
                   json_extract({state_json},'$.observed_intent_plans.decision.selected_intent'),
                   json_extract({state_json},'$.batting_selection.decision.selected_intent')
               ) AS intent
        FROM player_game_batting b JOIN game g ON g.id=b.game_id
        LEFT JOIN batter_info i ON i.player_id=b.batter_id
        {pitch_join}
        {state_join}
        WHERE g.season=? AND b.batter_id IN ({id_params})
          AND b.launch_speed>0 AND b.outbound_result<>'Foul' AND COALESCE({swung},1)<>0
          AND b.result IN ({result_params})
        ORDER BY b.game_id,b.count_seq
    ''', (season, *ids, *fair_results))


def retention(row):
    # See launch_speed_terms in src/domain/resolver/batting_resolver.rs.
    if not all(finite(row[key]) and row[key] >= 0 for key in ('length', 'thickness')):
        return None
    thickness_fraction = min(max((row['thickness'] - 0.020) / 0.050, 0), 1)
    thickness = cos(thickness_fraction * pi / 2)**2 if thickness_fraction < 1 else 0.0
    length = max(0.0, 1 - (min(row['length'], 0.35) / 0.35)**2)
    return thickness, length


def sigmoid(value):
    magnitude = exp(-abs(value))
    return 1 / (1 + magnitude) if value >= 0 else magnitude / (1 + magnitude)


def collision_terms(row, factors, median_power, retained):
    if factors is None or not all(finite(row[k]) for k in ('bat_speed', 'pitch_speed', 'power', 'depth')):
        return None
    if row['pitch_speed'] <= 0:
        return None
    power = sigmoid(row['power'])
    if retained is None:
        power = 0.25 + 0.50 * power
    elif retained != 1:
        center = sigmoid(median_power)
        power = center + retained * (power - center)
    depth = row['depth']
    if depth < 0:
        depth_scale = 1 + 0.05 * min(-depth / 0.20, 1)
    else:
        depth_scale = 1 - 0.15 * min(depth / 0.20, 1)
    pitch_term = 0.18 * row['pitch_speed']
    bat_term = 1.12 * row['bat_speed']
    power_term = 0.16 * row['bat_speed'] * power
    depth_term = power_term * (depth_scale - 1)
    before_geometry = pitch_term + bat_term + power_term + depth_term
    thick, length = factors
    return dict(pitch_ms=pitch_term, base_bat_ms=bat_term, power_ms=power_term, depth_ms=depth_term,
                thickness_loss_ms=before_geometry * (thick - 1),
                length_loss_ms=before_geometry * thick * (length - 1))


def mean_components(rows):
    return {key: fmean(row[key] for row in rows) for key in rows[0]} if rows else None


def launch_band(row):
    return finite(row['vla']) and 30 <= row['vla'] < 40


def hard_lift(row):
    return row['ev'] >= 40 and launch_band(row)


def counts(rows):
    return dict(fair_contacts=len(rows), home_runs=sum(row['result'] == 'HomeRun' for row in rows),
                hard_lift_contacts=sum(hard_lift(row) for row in rows),
                mean_ev_ms=fmean(row['ev'] for row in rows) if rows else None)


def intent_counts(rows):
    groups = defaultdict(list)
    for row in rows:
        intent = row['intent']
        groups[intent if isinstance(intent, str) and intent else 'Unknown'].append(row)
    return {intent: counts(group) for intent, group in sorted(groups.items())}


def profile(rows, median_power):
    geometries = []
    models = {'fixed_power_curve': None, 'uncompressed': 1.0}
    if median_power is not None:
        models['roster_median_25pct'] = 0.25
    matched = {model: [] for model in models}
    replay_coverage = {model: Counter() for model in models}
    for row in rows:
        factors = retention(row)
        if factors is not None and factors[0] * factors[1] > 1e-10:
            thick, length = factors
            before_geometry = row['ev'] / (thick * length)
            geometries.append(dict(before_geometry_ms=before_geometry,
                                   thickness_loss_ms=before_geometry * (thick - 1),
                                   length_loss_ms=before_geometry * thick * (length - 1)))
        for model, retained in models.items():
            terms = collision_terms(row, factors, median_power, retained)
            if terms is None:
                replay_coverage[model]['missing_or_invalid_inputs'] += 1
            elif abs(sum(terms.values()) - row['ev']) > EV_REPLAY_TOLERANCE_MS:
                replay_coverage[model]['reconstruction_mismatch'] += 1
            else:
                replay_coverage[model]['matched'] += 1
                replay_coverage[model]['matched_home_runs'] += row['result'] == 'HomeRun'
                matched[model].append(terms)
    return dict(
        **counts(rows),
        contacts_by_batter=Counter(row['batter_id'] for row in rows),
        by_intent=intent_counts(rows),
        geometry_from_saved_ev=dict(contacts=len(geometries), means=mean_components(geometries)),
        reconstruction={model: dict(
            coverage={key: replay_coverage[model][key] for key in (
                'matched', 'matched_home_runs', 'missing_or_invalid_inputs', 'reconstruction_mismatch')},
            mean_terms=mean_components(matched[model]),
        ) for model in models},
    )


def contact_ev_report(conn, season, batter_id, ids, swung, fair_results, bat_speed):
    median_power = season_roster_power_median(conn, season)
    by_cohort = {'selected': [], 'teammate': []}
    for row in read_rows(conn, season, ids, swung, fair_results):
        if finite(row['ev']):
            by_cohort['selected' if row['batter_id'] == batter_id else 'teammate'].append(row)

    return dict(
        bat_speed_ms=bat_speed, bat_speed_tolerance_ms=BAT_SPEED_TOLERANCE_MS,
        ev_replay_tolerance_ms=EV_REPLAY_TOLERANCE_MS, current_season_roster_power_median=median_power,
        definitions=dict(
            cohort='Saved terminal fair contacts, with one shared effective bat speed for detailed comparisons.',
            hard_lift='Exit velocity at least 40 m/s and vertical launch angle in [30, 40) degrees.',
            intent='Saved selected intent from the contact-state snapshot. Unknown has no saved intent.',
            geometry_from_saved_ev='Reverse the current collision retention factors using saved exit velocity.',
            reconstruction='Compare current roster power with and without live compression. Mean terms include only contacts that reproduce the saved EV for that model.',
            mean_terms='Add the pitch, base bat, power and depth terms, then the signed thickness and length losses to reproduce EV.',
        ),
        cohorts={name: cohort_report(rows, bat_speed, median_power) for name, rows in by_cohort.items()},
    )


def cohort_report(rows, bat_speed, median_power):
    same_speed = [r for r in rows if finite(r['bat_speed']) and abs(r['bat_speed'] - bat_speed) <= BAT_SPEED_TOLERANCE_MS]
    return dict(
        all_speeds=dict(**counts(rows), by_intent=intent_counts(rows)),
        matched_bat_speed=profile(same_speed, median_power),
        matched_bat_speed_vla_30_to_40=profile([r for r in same_speed if launch_band(r)], median_power),
        matched_bat_speed_hard_lift=profile([r for r in same_speed if hard_lift(r)], median_power),
    )
