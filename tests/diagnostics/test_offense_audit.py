import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

import offense_audit


class OffenseAuditTest(unittest.TestCase):
    def fixture(self, path):
        with sqlite3.connect(path) as conn:
            conn.executescript('''
                CREATE TABLE game(id INTEGER PRIMARY KEY,season INTEGER,actual_date TEXT);
                INSERT INTO game VALUES(1,2026,'2026-04-01'),(2,2027,'2027-04-01');
                CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,launch_speed,launch_angle,
                    adjusted_contact_type,length_offset_m,thickness_offset_m,first_bounce_time,final_hla_deg,polar_distance);
                INSERT INTO player_game_batting VALUES
                    (1,1,7,'Take',0,0,'Take',0,0,NULL,0,0),
                    (1,2,7,'Foul',25,35,'WeakContact',.1,.04,NULL,60,20),
                    (1,3,7,'HomeRun',45,25,'SolidContact',.01,.01,NULL,10,110),
                    (1,4,7,'Walk',0,0,'Take',0,0,NULL,0,0),
                    (1,5,7,'Strikeout',0,0,'SwungAndMiss',0,0,NULL,0,0),
                    (2,1,7,'HomeRun',47,27,'SolidContact',.01,.01,NULL,10,115);
                CREATE TABLE batter_info(player_id,batter_type);
                INSERT INTO batter_info VALUES(7,'AggressiveFreeSwinger');
                CREATE TABLE stat_cache_state(id,version,ready);
                INSERT INTO stat_cache_state VALUES(1,3,1);
                CREATE TABLE game_batting_stat_cache(game_id,player_id,ab,homerun);
                INSERT INTO game_batting_stat_cache VALUES(1,7,5,1),(2,7,1,1);
                CREATE TABLE batting_stat_totals(player_id,ab,homerun);
                INSERT INTO batting_stat_totals VALUES(7,6,2);
            ''')

    def test_pitches_pa_ab_hr_and_season_scope_are_distinct_without_writes(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            self.fixture(path)
            before = path.read_bytes()
            all_years = offense_audit.audit(path)
            selected = offense_audit.audit(path, 2026)
            leader = selected['top_batters'][0]
            self.assertEqual((leader['pitches'], leader['pa'], leader['ab'], leader['hr']), (5, 3, 2, 1))
            self.assertEqual(all_years['top_batters'][0]['hr'], 2)
            self.assertEqual(selected['cache_mismatches'], [dict(batter_id=7, raw_ab=2, raw_hr=1, cached_ab=5, cached_hr=1)])
            self.assertEqual(selected['career_totals_mismatches'], [])
            self.assertEqual(selected['by_batter_type'][0]['hr'], 1)
            self.assertEqual(selected['home_run_geometry'][0]['hr_with_prior_bounce'], 0)
            self.assertEqual(path.read_bytes(), before)
            self.assertEqual(offense_audit.audit(path, 2099)['top_batters'], [])
            json.dumps(all_years, allow_nan=False)

    def test_extra_base_uses_fair_results_and_fielding_event_order(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            self.fixture(path)
            with sqlite3.connect(path) as conn:
                conn.executescript("""
                    ALTER TABLE player_game_batting ADD outbound_result DEFAULT 'InField';
                    ALTER TABLE player_game_batting ADD fence_impact_time;
                    ALTER TABLE player_game_batting ADD first_bounce_distance;
                    ALTER TABLE player_game_batting ADD first_bounce_angle;
                    ALTER TABLE player_game_batting ADD fielder_position;
                    INSERT INTO player_game_batting VALUES
                        (1,6,7,'Single',42,25,'SolidContact',0,0,4,0,90,'InField',3,95,0,'CF'),
                        (1,7,7,'Double',40,20,'SolidContact',0,0,2,13,90,'InField',5,85,13,'CF'),
                        (1,8,7,'Out',40,20,'SolidContact',0,0,4,13,90,'InField',5,85,13,'CF'),
                        (1,9,7,'Out',40,20,'SolidContact',0,0,NULL,60,90,'Foul',2,85,13,'CF'),
                        (1,10,7,'Double',40,20,'SolidContact',0,0,2,13,90,'GroundRuleDouble',NULL,85,13,NULL);
                    INSERT INTO player_game_batting VALUES
                        (1,11,7,'Triple',41,19,'SolidContact',0,0,2,25,90,'InField',NULL,85,25,'CF'),
                        (2,11,7,'Triple',41,19,'SolidContact',0,0,2,25,90,'InField',NULL,85,25,'CF');
                    ALTER TABLE game_batting_stat_cache ADD triple INTEGER DEFAULT 0;
                    UPDATE game_batting_stat_cache SET triple=1 WHERE game_id=2;
                    ALTER TABLE batting_stat_totals ADD triple INTEGER DEFAULT 0;
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field,catch_type,play_type);
                    INSERT INTO player_game_fielding VALUES
                        (1,6,1,5,'BounceCatch','TouchPlay'),
                        (1,6,2,0,NULL,'ForcePlay'),
                        (1,7,1,4,'BounceCatch','TouchPlay'),
                        (1,8,1,3,'AirCatch','CatchPlay');
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event,defense_time,
                        target_runner_id,runner_time,throw_target_base);
                    INSERT INTO player_game_running VALUES
                        (1,6,1,'BaseSteal',2,9,2,'Second'),
                        (1,6,2,'GrounderPlay',7,9,6,'Home'),
                        (1,6,3,'DoublePlay',8,7,8,'Second'),
                        (1,7,1,'GrounderPlay',8,7,7,'Second');
                """)
            before = path.read_bytes()
            audited = offense_audit.audit(path, 2026, extra_base=True)
            self.assertEqual([(r['game_id'], r['count_seq'], r['batter_id']) for r in audited['triples']], [(1, 11, 7)])
            self.assertEqual(audited['triple_cache_checks']['game_batting_stat_cache'],
                             [dict(game_id=1, player_id=7, raw_triples=1, cached_triples=0)])
            self.assertEqual(audited['triple_cache_checks']['batting_stat_totals'],
                             [dict(player_id=7, raw_triples=2, cached_triples=0)])
            report = audited['extra_base']
            self.assertEqual(sum(row['fair_contacts'] for row in report['ev_vla']), 6)
            self.assertEqual(report['power_window'], dict(fair_contacts=5, home_runs=1, airborne_wall_impacts=1))
            groups = {row['location']: row['outcomes'] for row in report['conversion']}
            self.assertEqual(groups['wall_impact']['Single'], 1)
            self.assertEqual(groups['deep_gap_first_bounce']['Double'], 1)
            self.assertEqual(next(row['outcomes']['Out'] for row in report['conversion'] if row['location'] == 'other_outfield' and row['fielding'] == 'AirCatch'), 1)
            self.assertEqual(groups['ground_rule_double']['Double'], 1)
            batter_times = [row for row in report['timing_seconds'] if row['metric'] == 'batter_target_time']
            self.assertEqual([(row['result'], row['target_base'], row['mean']) for row in batter_times],
                             [('Double', 'Second', 7)])
            self.assertEqual(path.read_bytes(), before)

    def test_missing_database_is_not_created(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'missing.db'
            with self.assertRaises(sqlite3.OperationalError):
                offense_audit.audit(path)
            self.assertFalse(path.exists())

    def test_league_batting_compares_qualified_leaders_with_all_regular_season_batters(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    CREATE TABLE game(id INTEGER PRIMARY KEY, season INTEGER, game_type TEXT,
                        actual_date TEXT, away_team_id INTEGER, home_team_id INTEGER);
                    INSERT INTO game VALUES
                        (1,2026,'Regular','2026-04-01',1,2),
                        (2,2026,'Regular','2026-04-02',1,3),
                        (3,2026,'Regular','1900-01-01',1,2),
                        (4,2027,'Playoff','2027-04-01',1,2),
                        (5,2027,'Regular',NULL,1,2);
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (10,1,'A','A'),(20,2,'B','B'),(30,1,'C','C'),(40,3,'D','D');
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,
                        launch_speed,launch_angle,outbound_result,first_bounce_time,fence_impact_time);
                    INSERT INTO player_game_batting VALUES
                        (1,1,10,'Single',32,9.9,'InField',1,NULL),
                        (1,2,10,'Strikeout',0,0,'InField',NULL,NULL),
                        (1,3,10,'Out',41,25,'InField',NULL,3),
                        (1,4,10,'Walk',0,0,'InField',NULL,NULL),
                        (2,1,10,'HomeRun',50,25,'HomeRun',NULL,NULL),
                        (2,2,10,'Double',43,20,'InField',4,3),
                        (1,5,20,'Strikeout',0,0,'InField',NULL,NULL),
                        (1,6,20,'Single',0,0,'InField',NULL,NULL),
                        (1,7,20,'Out',25,50,'InField',NULL,NULL),
                        (2,3,40,'Walk',0,0,'InField',NULL,NULL),
                        (2,4,40,'Walk',0,0,'InField',NULL,NULL),
                        (2,5,40,'Walk',0,0,'InField',NULL,NULL),
                        (2,6,10,'Foul',45,25,'Foul',NULL,NULL),
                        (3,1,10,'HomeRun',50,25,'HomeRun',NULL,NULL),
                        (4,1,10,'HomeRun',50,25,'HomeRun',NULL,NULL),
                        (5,1,10,'HomeRun',50,25,'HomeRun',NULL,NULL);
                    CREATE TABLE count(game_id,seq,point);
                    INSERT INTO count VALUES (1,3,1),(1,7,1);
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event);
                    INSERT INTO player_game_running VALUES (1,3,1,'TagUp'),(1,7,1,'TagUp'),(1,7,2,'FlyPlay');
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field);
                    INSERT INTO player_game_fielding VALUES (1,3,1,2),(2,2,2,1),(2,2,1,5);
                ''')
                conn.executemany('INSERT INTO player_game_batting VALUES (2,?,30,\'Single\',25,10,\'InField\',1,NULL)',
                                 ((seq,) for seq in range(7, 12)))
                conn.executescript("""
                    ALTER TABLE player_game_batting ADD pitcher_id;
                    UPDATE player_game_batting SET pitcher_id=60 WHERE game_id=1;
                    UPDATE player_game_batting SET pitcher_id=70 WHERE game_id=2;
                    UPDATE player_game_batting SET pitcher_id=71 WHERE game_id=2 AND count_seq IN (2,3);
                    UPDATE player_game_batting SET pitcher_id=999 WHERE game_id=2 AND count_seq=4;
                    INSERT INTO player_info VALUES
                        (60,2,'P','Elite'),(70,3,'P','Short'),(71,3,'P','Middle'),(72,1,'P','High');
                    CREATE TABLE game_pitching_stat_cache(game_id,player_id,outs,runs,earned_runs,unclassified_runs);
                    INSERT INTO game_pitching_stat_cache VALUES
                        (1,60,18,3,1,2),(2,70,2,2,2,0),(2,71,9,1,1,0),(1,72,3,1,1,0),(2,72,3,1,1,0),
                        (3,60,0,90,90,0),(4,60,0,90,90,0);
                """)
            before = path.read_bytes()
            env = dict(os.environ, SABERBB_DB=str(path))
            proc = subprocess.run([sys.executable, offense_audit.__file__, '--league-batting', '--top', '2'],
                                  env=env, text=True, capture_output=True, check=True)
            report = json.loads(proc.stdout)
            self.assertEqual(report['scope'], dict(season=2026, completed_regular_games=2,
                                                   games_with_terminal_batting_logs=2))
            self.assertEqual(report['qualified_batters'], 3)
            self.assertEqual(report['qualified_without_at_bats'], 1)
            self.assertEqual(report['qualified_batting_avg_counts'], {'at_least_500': 1, '400_to_under_500': 0})
            self.assertEqual(report['max_home_runs'], 1)
            first, second = report['top_qualified']
            self.assertEqual((first['player']['id'], first['minimum_pa'], first['pa'], first['ab']), (10, 6, 6, 4))
            self.assertEqual((second['player']['id'], second['minimum_pa']), (20, 3))
            self.assertEqual((first['ba'], first['strikeouts_per_ab'], first['babip']), (0.75, 0.25, 2/3))
            self.assertEqual(first['sacrifice_flies'], 1)
            self.assertEqual(second['sacrifice_flies'], 0)
            self.assertEqual(first['bip_by_launch_angle']['Grounder']['hits'], 1)
            self.assertEqual(first['bip_by_launch_angle']['Liner']['hits'], 1)
            self.assertEqual(first['bip_by_launch_angle']['Fly']['balls'], 1)
            self.assertEqual(second['bip_by_launch_angle']['PopUp']['hit_rate'], 0)
            self.assertEqual(second['bip_by_launch_angle']['Unknown']['hits'], 1)
            self.assertEqual(report['league']['pa'], 17)
            self.assertEqual(report['league']['babip'], 0.8)
            self.assertEqual(report['top_qualified_pool']['babip'], 0.6)
            power = report['league_power']
            self.assertEqual((power['fair_contacts'], power['home_runs'], power['trajectory_home_runs'],
                              power['airborne_wall_impacts']), (3, 1, 1, 1))
            self.assertEqual(power['home_runs_per_window_contact'], 1/3)
            self.assertEqual(sum(cell['fair_contacts'] for cell in report['league_ev_vla']),
                             power['measured_fair_contacts'])
            self.assertEqual(path.read_bytes(), before)

            matchup = offense_audit.audit(path, league_batting=True, pitcher_matchups=True)['pitcher_matchups']
            self.assertTrue(matchup['pitching_cache_covers_all_completed_games'])
            pitching = matchup['pitching_by_cohort']
            self.assertEqual(pitching['qualified']['outs'], 33)
            self.assertEqual(pitching['unqualified']['outs'], 2)
            self.assertEqual(pitching['league']['outs'], 35)
            self.assertEqual(pitching['qualified_era_under_2']['era'], 1.5)
            self.assertEqual(pitching['qualified_era_under_2']['ra9'], 4.5)
            self.assertEqual(pitching['qualified_era_2_to_under_4']['outs'], 9)
            self.assertEqual(pitching['qualified_era_at_least_4']['outs'], 6)
            batter = matchup['qualified_batter_matchups'][0]['by_pitcher_cohort']
            self.assertEqual((batter['qualified_era_under_2']['pa'], batter['qualified_era_under_2']['ab']), (4, 2))
            self.assertEqual(batter['qualified_era_under_2']['walks'], 1)
            self.assertEqual(batter['unqualified']['hr'], 1)
            self.assertEqual(batter['qualified_era_2_to_under_4']['doubles'], 1)
            self.assertEqual(sum(row['pa'] for row in matchup['league_batting_by_pitcher_cohort'].values()), 17)
            self.assertEqual(matchup['league_batting_by_pitcher_cohort']['unknown']['pa'], 1)
            self.assertEqual(sum(matchup['qualified_batting_avg_distribution'].values()), 2)
            self.assertEqual(path.read_bytes(), before)

    def test_power_batter_matches_other_batters_and_keeps_unmeasured_homers(self):
        from collections import Counter

        def play(result, y, measured=True, ev=48):
            return dict(result=result, actual_location_y=y, measured_fair=measured,
                        exit_speed_ms=ev if measured else 0, vertical_angle_deg=32)

        plays = [
            play('HomeRun', -1.9), play('Out', -1.0),
            play('HomeRun', None, measured=False), play('Out', 0.5, ev=39),
        ]
        reference = {
            offense_audit.power_cell(48, 32): Counter(HomeRun=6, Out=16),
            offense_audit.power_cell(39, 32): Counter(Out=2),
        }
        result = offense_audit.power_batter_line(
            {'id': 909}, Counter(HomeRun=2, Strikeout=1, Out=2), plays, reference,
        )
        self.assertEqual(result['batting']['pa'], 5)
        self.assertEqual(result['hard_fair_contacts_per_pa'], 2 / 5)
        self.assertEqual(result['matched_geometry']['contacts'], 2)
        self.assertEqual(result['matched_geometry']['home_runs'], 1)
        self.assertEqual(result['matched_geometry']['expected_home_runs'], 0.5)
        self.assertEqual(result['by_pitch_height'][0]['pitch_height_m'], None)
        self.assertEqual(result['by_pitch_height'][0]['home_runs'], 1)
        self.assertEqual(result['plays'][1]['pitch_height_m'], 0.5)

    def test_home_run_pitch_window_includes_controls_and_preserves_missing_logs(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            with sqlite3.connect(path) as conn:
                conn.executescript("""
                    CREATE TABLE game(id INTEGER PRIMARY KEY, season, game_type, actual_date, stadium_id);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01',9),
                        (2,2026,'Regular','1900-01-01',9), (3,2026,'Playoff','2026-10-01',9);
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,pitcher_id,result,
                        launch_speed,launch_angle,outbound_result,decision_count_status,final_hla_deg,
                        polar_distance,total_time,first_bounce_time,fence_impact_distance,
                        fence_impact_angle,fence_impact_time);
                    INSERT INTO player_game_batting VALUES
                        (1,2,909,20,'HomeRun',45,30,'HomeRun','C21',20,110,4,NULL,105,20,3),
                        (1,3,938,20,'Out',49,39,'InField',NULL,-10,90,3,NULL,NULL,NULL,NULL),
                        (1,4,909,21,'Out',47,35,'InField',NULL,10,85,2,NULL,NULL,NULL,NULL),
                        (1,5,909,20,'Out',50,35,'InField',NULL,10,85,2,NULL,NULL,NULL,NULL),
                        (1,6,909,20,'Out',47,40,'InField',NULL,10,85,2,NULL,NULL,NULL,NULL),
                        (1,7,909,20,'Out',47,35,'Foul',NULL,50,85,2,NULL,NULL,NULL,NULL),
                        (2,2,909,20,'HomeRun',45,30,'HomeRun','C00',20,110,4,NULL,105,20,3),
                        (3,2,909,20,'HomeRun',45,30,'HomeRun','C00',20,110,4,NULL,105,20,3);
                    CREATE TABLE count(game_id,seq,inning_seq,inning_tb,ball,strike);
                    INSERT INTO count VALUES (1,1,1,'Top',1,0), (1,2,1,'Top',0,0), (1,3,1,'Top',0,0), (1,5,1,'Top',0,0);
                    CREATE TABLE player_game_pitching(game_id,count_seq,pitcher_id,pitch_type,speed,
                        spin_rate,spin_angle,spin_efficiency,aim_zone,aim_location_x,aim_location_y,
                        actual_location_x,actual_location_y,ball_movement_x_m,ball_movement_z_m);
                    INSERT INTO player_game_pitching VALUES
                        (1,2,20,'Curveball',35,2200,160,.8,'Center',0,0,.2,-.3,0,-1),
                        (1,3,20,'FourSeamFastball',42,2300,0,.9,'Center',0,0,1.1,-.3,0,-.1),
                        (1,4,20,'Curveball',35,2200,160,.8,'Center',0,0,.2,-.3,0,-1),
                        (1,5,20,'FourSeamFastball',42,2300,0,.9,'Center',0,0,1.1,-.3,0,-.1),
                        (1,8,20,'FourSeamFastball',42,2300,0,.9,'Center',0,0,1,-1,0,-.1),
                        (2,2,20,'Curveball',35,2200,160,.8,'Center',0,0,.2,-.3,0,-1);
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field,catch_type);
                    INSERT INTO player_game_fielding VALUES (1,3,1,2.5,'AirCatch'), (1,3,2,2.6,'BounceCatch');
                """)
            before = path.read_bytes()
            env = dict(os.environ, SABERBB_DB=str(path))
            result = subprocess.run([sys.executable, offense_audit.__file__, '--home-run-pitch-window'],
                                    env=env, capture_output=True, check=True, text=True)
            report = json.loads(result.stdout)
            self.assertEqual(report['scope']['completed_regular_games'], 1)
            self.assertEqual(report['overall']['outcomes'], {'HomeRun': 1, 'Out': 2})
            self.assertEqual(report['coverage'], {'missing_pitch_rows': 1, 'missing_pre_pitch_counts': 1})
            hr, caught, missing = report['plays']
            self.assertEqual((hr['pitch_type'], hr['pre_pitch_count'], hr['actual_pitch_zone']),
                             ('Curveball', 'C21', 'in_zone'))
            self.assertEqual((caught['pre_pitch_count'], caught['actual_pitch_zone'],
                              caught['first_fielding_catch_type']), ('C00', 'out_of_zone', 'AirCatch'))
            self.assertIsNone(missing['pitch_type'])
            self.assertEqual(report['groups']['pitcher'][0]['home_run_rate'], 0.5)
            exposure = report['pitch_exposure']
            self.assertEqual(exposure['coverage'], {'missing_pre_pitch_counts': 2,
                'missing_actual_locations': 0, 'unlinked_target_contacts': 1, 'unlinked_target_home_runs': 0})
            self.assertEqual(exposure['overall']['pitches'], 5)
            self.assertEqual(exposure['overall']['target_contacts'], 2)
            self.assertEqual(exposure['overall']['target_home_runs_per_1000_pitches'], 200)
            outside = next(row for row in exposure['by_count_and_zone']
                           if row['pre_pitch_count'] == 'C00' and row['actual_pitch_zone'] == 'out_of_zone')
            self.assertEqual((outside['pitch_type'], outside['pitches'], outside['target_contacts_per_1000_pitches']),
                             ('FourSeamFastball', 2, 500))
            self.assertEqual(outside['target_home_runs_per_contact'], 0)
            edge = next(row for row in exposure['by_location'] if (row['x_tile'], row['y_tile']) == (1, -1))
            self.assertEqual((edge['pitches'], edge['target_home_runs_per_contact']), (1, None))
            self.assertEqual(path.read_bytes(), before)

    def test_two_strike_audit_uses_pre_pitch_counts_and_excludes_balks(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            with sqlite3.connect(path) as conn:
                conn.executescript("""
                    CREATE TABLE game(id INTEGER PRIMARY KEY, season, game_type, actual_date, away_team_id, home_team_id);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01',1,2),
                        (2,2026,'Regular','1900-01-01',1,2), (3,2026,'Playoff','2026-10-01',1,2),
                        (4,2027,'Regular','2027-04-01',1,2);
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (10,1,'A','A'),(20,2,'B','B'),(30,2,'C','C');
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,adjusted_contact_type,
                        launch_speed,launch_angle,outbound_result,first_bounce_time,fence_impact_time);
                    CREATE TABLE count(game_id,seq,inning_seq,inning_tb,ball,strike,point);
                    CREATE TABLE player_game_pitching(game_id,count_seq,actual_location_x,actual_location_y);
                    INSERT INTO player_game_pitching VALUES (1,5,1,-1),(1,6,1.1,0);
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field);
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event);
                """)
                plays = [
                    (1, 10, 'Single', 'SolidContact', 0, 0),
                    (2, 10, 'Take', 'Take', 0, 1),
                    (3, 10, 'StrikeSwung', 'SwungAndMiss', 0, 2),
                    (4, 10, 'BalkNoStop', 'Take', 0, 2),
                    (5, 10, 'Foul', 'WeakContact', 0, 2),
                    (6, 10, 'Take', 'Take', 1, 2),
                    (7, 10, 'HomeRun', 'SolidContact', 0, 0),
                    (8, 20, 'Take', 'Take', 0, 1),
                    (9, 20, 'Take', 'Take', 0, 2),
                    (10, 20, 'Strikeout', 'Take', 0, 0),
                    (11, 20, 'Take', 'Take', 0, 1),
                    (12, 20, 'StrikeSwung', 'SwungAndMiss', 0, 2),
                    (13, 20, 'Strikeout', 'SwungAndMiss', 0, 0),
                    (14, 10, 'Take', 'Take', 0, 1),
                    (15, 10, 'StrikeSwung', 'SwungAndMiss', 0, 2),
                    (16, 10, 'Foul', 'WeakContact', 0, 2),
                    (17, 30, 'Single', 'SolidContact', 0, 0),
                    (18, 20, 'Take', 'Take', 0, 1),
                    (19, 20, 'StrikeSwung', 'SwungAndMiss', 0, 2),
                    (20, 20, 'Strikeout', None, 0, 0),
                    (21, 10, 'Single', 'SolidContact', 0, 0),
                ]
                conn.executemany('INSERT INTO player_game_batting VALUES (1,?,?,?,?,0,0,NULL,NULL,NULL)',
                                 ((seq, pid, result, contact) for seq, pid, result, contact, _, _ in plays))
                conn.executemany('INSERT INTO count VALUES (1,?,1,?,?,?,0)',
                                 ((seq, 'Top' if seq <= 16 else 'Bottom', balls, strikes)
                                  for seq, _, _, _, balls, strikes in plays if seq != 21))
                conn.executemany("INSERT INTO player_game_batting VALUES (?,1,10,'Single','SolidContact',0,0,NULL,NULL,NULL)",
                                 ((game,) for game in (2, 3, 4)))
            before = path.read_bytes()
            env = dict(os.environ, SABERBB_DB=str(path))
            proc = subprocess.run([sys.executable, offense_audit.__file__, '--season', '2026',
                                   '--league-batting', '--two-strike-batter-id', '10'],
                                  env=env, text=True, capture_output=True, check=True)
            report = json.loads(proc.stdout)['two_strike']
            target, = report['batters']
            self.assertEqual(target['player']['id'], 10)
            self.assertEqual((target['plate_appearances'], target['pa_with_known_count'], target['two_strike_pa']),
                             (3, 2, 1))
            self.assertEqual(target['two_strike_reach_rate'], 1/2)
            self.assertEqual(target['two_strike_pitches']['outcomes'],
                             {'called_ball': 1, 'fair_contact': 1, 'foul': 2})
            self.assertEqual(target['two_strike_pitches']['swing_rate'], 3/4)
            self.assertEqual(target['two_strike_pitches']['fair_contact_per_known_swing'], 1/3)
            self.assertEqual(target['by_count']['1-2']['outcomes'], {'fair_contact': 1})
            self.assertEqual(target['by_zone']['in_zone']['outcomes'], {'foul': 1})
            self.assertEqual(target['by_zone']['out_of_zone']['outcomes'], {'called_ball': 1})
            self.assertEqual(target['by_zone']['unknown']['pitches'], 2)
            others = report['other_batters']
            self.assertEqual((others['plate_appearances'], others['two_strike_pa']), (4, 3))
            self.assertEqual(others['strikeout_per_two_strike_pa'], 1)
            self.assertEqual(others['two_strike_pitches']['outcomes'],
                             {'called_strikeout': 1, 'strikeout_unknown_swing': 1, 'swinging_strikeout': 1})
            self.assertEqual(others['two_strike_pitches']['swing_classified_pitches'], 2)
            self.assertEqual(report['league']['two_strike_pitches']['pitches'], 7)
            self.assertEqual(path.read_bytes(), before)

            with sqlite3.connect(path) as conn:
                conn.execute('ALTER TABLE player_game_batting ADD decision_swung')
                conn.execute('UPDATE player_game_batting SET decision_swung=0 WHERE game_id=1 AND count_seq=20')
            defaults = offense_audit.audit(path, 2026, league_batting=True, two_strike=True)['two_strike']
            self.assertEqual([line['player']['id'] for line in defaults['batters']], [10, 20])
            self.assertEqual(defaults['batters'][1]['two_strike_pitches']['outcomes'],
                             {'called_strikeout': 2, 'swinging_strikeout': 1})

    def test_babip_contact_mix_uses_shared_bands_and_excludes_target_from_reference(self):
        from collections import Counter
        first, second, sparse = (4, 4), (4, 5), (5, 5)
        target = Counter({(first, True): 15, (first, False): 5,
                          (second, True): 3, (second, False): 7, (sparse, True): 1})
        other = Counter({(first, True): 10, (first, False): 10,
                         (second, True): 12, (second, False): 28, (sparse, True): 2})
        line = dict(player={'id': 1}, pa=40, ba=.500, babip=.600, balls_in_play=32)
        row = offense_audit.babip_contact_mix_report([line], {1: target, 2: other})['qualified_batters'][0]
        self.assertEqual((row['measured_balls_in_play'], row['compared_balls_in_play']), (31, 30))
        self.assertEqual(row['compared_observed_babip'], 18 / 30)
        self.assertEqual(row['expected_babip_at_target_mix'], 13 / 30)
        self.assertEqual(row['other_babip_on_shared_bands'], 22 / 60)
        self.assertAlmostEqual(row['contact_mix_difference'] + row['within_band_difference'],
                               18 / 30 - 22 / 60)
        self.assertFalse(row['bands'][-1]['used_in_comparison'])
        unmatched = offense_audit.babip_contact_mix_report([line], {1: target})['qualified_batters'][0]
        self.assertIsNone(unmatched['within_band_difference'])
        json.dumps(unmatched, allow_nan=False)

    def test_outfield_audits_match_geometry_and_report_air_search_coverage(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    CREATE TABLE game(id, season, game_type, actual_date, away_team_id, home_team_id, stadium_id);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01',1,2,3),
                        (2,2026,'Regular','2026-04-02',1,2,4), (3,2026,'Exhibition','2026-04-03',1,2,3);
                    CREATE TABLE player_info(id,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (7,1,'Target','Batter'), (8,2,'Other','Batter');
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,launch_speed,
                        launch_angle,final_hla_deg,outbound_result,first_bounce_time,fence_impact_time);
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event);
                    CREATE TABLE count(game_id,seq,point);
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field,catch_fielder_position,
                        play_type,catch_type);
                    CREATE TABLE player_game_fielding_candidate(
                        game_id,count_seq,fielder_position,evaluated,interception_error_type,
                        air_samples,height_ok_samples,reachable_samples,risk_ok_samples,
                        air_probe_air_samples,air_probe_height_ok_samples,air_probe_reachable_samples,
                        air_probe_risk_ok_samples,air_probe_max_margin_sec,air_probe_max_margin_time_sec,
                        air_probe_coarse_air_samples,air_probe_coarse_height_ok_samples,
                        air_probe_coarse_reachable_samples,air_probe_coarse_risk_ok_samples,
                        lane_eligible,distance_eligible);
                    INSERT INTO player_game_fielding_candidate VALUES
                        (1,1,'LF',0,NULL,NULL,NULL,NULL,NULL,20,5,2,1,.25,3,4,1,0,0,0,1),
                        (1,1,'CF',1,NULL,20,5,0,0,20,5,1,1,.1,2,4,1,0,0,1,1),
                        (1,1,'RF',1,NULL,20,0,0,0,20,0,0,0,NULL,NULL,4,0,0,0,1,1),
                        (1,2,'LF',0,NULL,NULL,NULL,NULL,NULL,20,5,2,1,.25,3,4,1,0,0,0,1);
                ''')
                plays = [
                    (1, 1, 7, 'Double', 40, 15, 12, 'InField'),
                    (1, 2, 7, 'Double', 41, 16, 12, 'GroundRuleDouble'),
                    (1, 3, 7, 'Out', 41, 16, 12, 'InField'),
                    (1, 4, 7, 'Single', 41, 16, None, 'InField'),
                    (1, 5, 7, 'HomeRun', 42, 18, 12, 'HomeRun'),
                    (1, 6, 7, 'Single', 47.5, 20, 12, 'InField'),
                    (1, 7, 7, 'Single', 43, 50, 12, 'InField'),
                    (3, 1, 7, 'Single', 41, 16, 12, 'InField'),
                ]
                for seq in range(101, 121):
                    result = 'Out' if seq <= 110 else 'Double' if seq <= 112 else 'Single'
                    plays.extend([(1, seq, 8, result, 41, 16, 12, 'InField'),
                                  (2, seq, 8, 'Single', 41, 16, 12, 'InField')])
                conn.executemany('INSERT INTO player_game_batting VALUES (?,?,?,?,?,?,?,?,NULL,NULL)', plays)
                conn.executemany('INSERT INTO player_game_fielding VALUES (?, ?, ?, ?, ?, ?, ?)', [
                    (1, 3, 1, 3.5, 'RF', 'CatchPlay', None),
                    (1, 3, 2, 5.0, 'RF', 'TouchPlay', 'BounceCatch'),
                    (1, 101, 1, 3.0, 'CF', 'CatchPlay', 'DirectFly'),
                ])
            before = path.read_bytes()
            command = [sys.executable, offense_audit.__file__, '--season', '2026', '--league-batting',
                       '--outfield-hit-batter-id', '7', '--outfield-air-batter-id', '7',
                       '--outfield-air-batter-id', '8']
            proc = subprocess.run(command, env=dict(os.environ, SABERBB_DB=str(path)), text=True,
                                  capture_output=True, check=True)
            data = json.loads(proc.stdout)
            report = data['outfield_hit_audit']
            self.assertEqual(report['raw']['target']['balls'], 4)
            self.assertEqual(report['raw']['target']['ground_rule_doubles'], 1)
            self.assertEqual(report['matched']['ev_vla']['target']['balls'], 4)
            self.assertEqual(report['matched']['ev_vla_direction']['target']['balls'], 3)
            matched = report['matched']['ev_vla_direction_stadium']
            self.assertEqual(matched['reference']['balls'], 20)
            self.assertEqual(matched['target']['recorded_outfield_catches'], 1)
            self.assertAlmostEqual(matched['expected_target_hit_rate'], 0.5)
            self.assertAlmostEqual(matched['expected_target_recorded_outfield_catch_rate'], 0.05)
            self.assertEqual(matched['target_hits_compared_for_doubles'], 1)
            self.assertEqual(matched['target_double_rate_on_compared_hits'], 1)
            self.assertAlmostEqual(matched['expected_target_double_rate_on_compared_hits'], 0.2)
            air = data['outfield_air_audit']
            self.assertEqual([target['player']['id'] for target in air['comparisons']], [7, 8])
            target = air['comparisons'][0]
            hits = target['target']['hit']
            self.assertEqual(hits['balls'], 3)
            self.assertEqual(hits['searches']['normal']['complete_balls'], 1)
            self.assertEqual(hits['searches']['normal']['deepest_stage_counts'], {'too_late': 1})
            self.assertEqual(hits['searches']['fine_probe']['deepest_stage_counts'], {'passed_risk': 1})
            self.assertEqual(hits['searches']['coarse_probe']['deepest_stage_counts'], {'too_late': 1})
            trials = hits['filter_trials']['fine_probe']
            self.assertEqual(trials['complete_balls'], 1)
            self.assertEqual(trials['opportunity_balls']['current_filters'], 1)
            self.assertEqual(trials['additional_vs_current']['without_direction'], 0)
            self.assertEqual(hits['filter_trials']['coarse_probe']['opportunity_balls']['without_both'], 0)
            self.assertEqual(hits['flags'], {
                'filtered_fielder_passed_fine_probe': 1,
                'evaluated_fielder_passed_fine_probe_after_normal_failed': 1,
                'fine_probe_passed_but_coarse_probe_failed': 1,
            })
            self.assertEqual(hits['timing']['fielder_needed_sec_at_best_margin']['mean'], 2.75)
            self.assertEqual(target['target']['recorded_outfield_catch']['searches']['normal']['complete_balls'], 0)
            self.assertEqual(target['shared_geometry']['target']['hit']['balls'], 2)
            self.assertEqual([play['count_seq'] for play in target['example_hits']], [1])
            self.assertEqual(path.read_bytes(), before)

    def test_outfield_filter_trials_count_each_ball_once_and_track_joint_gains(self):
        probe = 'fine_probe'
        plays = []
        for qualifiers in ([(1, 1), (0, 1)], [(0, 1), (0, 1)], [(1, 0)], [(0, 1), (1, 0)], [(0, 0)], []):
            eligibility = [*qualifiers, *([(1, 1)] * (3 - len(qualifiers)))]
            candidates = [dict(lane_eligible=lane, distance_eligible=distance) for lane, distance in eligibility]
            opportunities = offense_audit.air_filter_opportunities(
                candidates, [5] * len(qualifiers) + [4] * (3 - len(qualifiers)),
            )
            plays.append(dict(filter_opportunities={probe: opportunities}))
        missing = offense_audit.air_filter_opportunities(
            [dict(lane_eligible=None, distance_eligible=1)] * 3, [5, 5, 5],
        )
        self.assertIsNone(missing)
        plays.append(dict(filter_opportunities={probe: missing}))
        profile = offense_audit.air_filter_trial_profile(plays, probe)
        self.assertEqual(profile['complete_balls'], 6)
        self.assertEqual(profile['opportunity_balls'], dict(
            current_filters=1, without_direction=3, without_distance=3, without_both=5,
        ))
        self.assertEqual(profile['additional_vs_current'], dict(
            without_direction=2, without_distance=2, without_both=4,
        ))
        self.assertEqual(profile['either_relaxation_adds_opportunity'], 1)
        self.assertEqual(profile['both_relaxations_required'], 1)

    def test_hard_contact_uses_shared_geometry_and_observed_first_base_clocks(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    CREATE TABLE game(id INTEGER PRIMARY KEY, season INTEGER, game_type TEXT,
                        actual_date TEXT, away_team_id INTEGER, home_team_id INTEGER);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01',1,2),(2,2026,'Playoff','2026-09-01',1,2);
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (7,1,'A','A'),(8,2,'B','B');
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,launch_speed,launch_angle,
                        outbound_result,first_bounce_time,fence_impact_time,final_hla_deg,first_bounce_distance,
                        first_bounce_angle,contact_offset_z_m,adapted_vertical_offset_m);
                    INSERT INTO player_game_batting VALUES
                        (1,1,7,'Single',45,0,'InField',.8,NULL,-5,15,-4,-.005,-.003),
                        (1,2,7,'Single',46,1,'InField',1.4,NULL,-5,17,-4,.003,.004),
                        (1,3,7,'Single',45,3,'InField',.5,NULL,5,18,4,NULL,.01),
                        (1,4,7,'Out',49,7,'InField',.5,NULL,NULL,16,9,.008,NULL),
                        (1,5,7,'HomeRun',51,30,'HomeRun',NULL,NULL,5,NULL,NULL,.032,.030),
                        (1,6,8,'Out',45,0,'InField',.6,NULL,-5,15,-5,-.002,-.003),
                        (1,7,8,'Single',46,2,'InField',.6,NULL,-5,15,-5,.003,.001),
                        (1,8,8,'Out',45,4,'InField',.4,NULL,5,15,5,-.004,-.003),
                        (1,9,8,'Out',45,9,'InField',.8,NULL,-5,19,-4,-.004,-.002),
                        (1,10,8,'Out',44.99,0,'InField',.6,NULL,-5,15,-5,0,0),
                        (1,11,8,'Out',47.5,10,'InField',.6,NULL,-5,15,-5,.013,.011),
                        (2,1,7,'HomeRun',51,31,'HomeRun',NULL,NULL,5,NULL,NULL,.033,.031);
                    CREATE TABLE count(game_id,seq,point);
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event,throw_target_base,target_runner_id,
                        defense_time,runner_time,ruling);
                    INSERT INTO player_game_running VALUES
                        (1,1,1,'BaseSteal','Second',8,4,3,'Safe'),
                        (1,1,2,'GrounderPlay','First',7,3.4,3,'Safe'),
                        (1,2,1,'GrounderPlay','First',7,3,3,'Safe'),
                        (1,2,2,'DoublePlay','Second',8,4,3,'Safe'),
                        (1,3,1,'GrounderPlay','Second',8,4,3,'Safe'),
                        (1,6,1,'GrounderPlay','First',8,2,3,'Out'),
                        (1,7,1,'GrounderPlay','First',8,2,3,'Safe'),
                        (1,8,1,'GrounderPlay','First',8,0,0,'Safe'),
                        (1,9,1,'GrounderPlay','First',7,2,3,'Out');
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field,
                        catch_fielder_position,interception_fielder_position,selection_path,catch_type);
                    INSERT INTO player_game_fielding VALUES
                        (1,1,1,3.1,'FB','SS','final_pickup','FinalPickup'),
                        (1,2,1,1,'FB','SB','interception','BounceCatch'),
                        (1,2,2,10,'SS',NULL,NULL,NULL),
                        (1,3,1,3.8,'CF',NULL,'final_pickup','FinalPickup'),
                        (1,6,1,1,'FB','SB','interception','BounceCatch'),
                        (1,7,1,1,'FB','SS','interception','BounceCatch');
                ''')
            before = path.read_bytes()
            env = dict(os.environ, SABERBB_DB=str(path))
            proc = subprocess.run(
                [sys.executable, offense_audit.__file__, '--league-batting', '--hard-contact', '--top', '1'],
                env=env, text=True, capture_output=True, check=True,
            )
            report = json.loads(proc.stdout)['hard_contact']
            shared = report['low_angle_shared_geometry']
            self.assertEqual(shared, dict(cells=2,
                top_qualified=dict(shared_balls=3, total_balls=4, standardized_single_rate=1.0),
                other_batters=dict(shared_balls=3, total_balls=4, standardized_single_rate=1/3)))
            stages = {row['first_base_phase']: row for row in report['low_angle_by_fielding_and_first_base']}
            late = stages['fielding_completed_at_or_after_batter']
            self.assertEqual(late['fielder_position'], 'SS')
            self.assertAlmostEqual(late['timing_seconds']['defense_minus_batter_sec']['mean'], 0.4)
            tie = stages['delivery_completed_at_or_after_batter']
            self.assertEqual(tie['timing_seconds']['defense_minus_batter_sec']['mean'], 0)
            self.assertEqual(tie['timing_seconds']['defense_after_field_sec']['mean'], 2.0)
            for phase in ('other_base', 'no_primary_grounder_play', 'first_base_times_missing',
                          'first_base_times_inconsistent', 'first_base_target_unverified'):
                self.assertEqual(stages[phase]['timing_seconds']['defense_minus_batter_sec']['n'], 0)
            self.assertEqual(stages['defense_before_batter']['timing_seconds']['defense_minus_batter_sec']['mean'], -1)
            bounces = {row['phase']: row for row in report['low_angle_by_first_bounce']}
            self.assertIsNone(bounces['projected_after_fielding']['distance_m'])
            self.assertEqual(bounces['field_time_unrecorded']['distance_m'], [10, 20])
            vertical = [row for row in report['hard_by_vertical_offset'] if row['cohort'] == 'league']
            self.assertEqual(sum(row['balls'] for row in vertical), 10)
            self.assertEqual(sum(row['balls'] for row in vertical if row['contact_offset_z_cm'] is None), 1)
            lifted = next(row for row in vertical if row['home_runs'])
            self.assertEqual((lifted['ev_ms'], lifted['contact_offset_z_cm'], lifted['vla_at_least_30']),
                             ([50, None], [3, 4], 1))
            launch = next(row for row in report['hard_by_launch_angle']
                          if row['cohort'] == 'league' and row['vla_deg'] == [30, 40])
            self.assertAlmostEqual(launch['vertical_cm']['adapted_vertical_offset']['mean'], 3.0)
            self.assertEqual(launch['vertical_cm']['swing_error_z']['n'], 0)
            self.assertEqual(path.read_bytes(), before)

    def test_targeted_comparison_uses_display_line_but_checks_raw_plays(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            self.fixture(path)
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    ALTER TABLE game ADD stadium_id DEFAULT 3;
                    ALTER TABLE player_game_batting ADD outbound_result DEFAULT 'InField';
                    UPDATE player_game_batting SET outbound_result='HomeRun' WHERE result='HomeRun';
                    INSERT INTO player_game_batting VALUES
                        (1,6,8,'Single',36,15,'SolidContact',0,0,4,0,70,'InField'),
                        (1,7,9,'HomeRun',51,35,'SolidContact',0,0,NULL,5,120,'HomeRun');
                    CREATE TABLE stadium(id PRIMARY KEY,name);
                    INSERT INTO stadium VALUES (3,'Park');
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (7,1,'A','A'),(8,1,'B','B'),(9,2,'C','C');
                    ALTER TABLE batting_stat_totals ADD pa;
                    ALTER TABLE batting_stat_totals ADD single DEFAULT 0;
                    ALTER TABLE batting_stat_totals ADD double DEFAULT 0;
                    ALTER TABLE batting_stat_totals ADD triple DEFAULT 0;
                    UPDATE batting_stat_totals SET pa=525,homerun=118 WHERE player_id=7;
                ''')
            before = path.read_bytes()
            report = offense_audit.audit(path, batter_line=(525, 118))
            selected = report['selected']
            self.assertEqual(selected['player']['id'], 7)
            self.assertEqual(selected['cached']['hr'], 118)
            self.assertEqual(selected['raw']['hr'], 2)
            self.assertFalse(selected['hr_matches_cache'])
            self.assertEqual([row['player']['id'] for row in report['teammates']], [8])
            self.assertEqual(selected['batting']['contact_per_swing'], 0.75)
            self.assertEqual(selected['batting']['ev_ms']['p95'], 47)
            self.assertEqual(selected['batting']['by_stadium'][0]['hr'], 2)
            self.assertEqual(report['teammate_pool']['hr'], 0)
            scoped = offense_audit.audit(path, 2026, batter_id=7)
            self.assertEqual(scoped['selected']['raw']['hr'], 1)
            self.assertEqual(path.read_bytes(), before)
            json.dumps(report, allow_nan=False)

    def test_batted_ball_export_joins_the_first_fielding_leg_in_scope(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            self.fixture(path)
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    ALTER TABLE game ADD stadium_id DEFAULT 3;
                    ALTER TABLE player_game_batting ADD outbound_result DEFAULT 'InField';
                    ALTER TABLE player_game_batting ADD pitcher_id DEFAULT 30;
                    ALTER TABLE player_game_batting ADD polar_angle;
                    ALTER TABLE player_game_batting ADD total_time;
                    ALTER TABLE player_game_batting ADD first_bounce_distance;
                    ALTER TABLE player_game_batting ADD first_bounce_angle;
                    ALTER TABLE player_game_batting ADD fence_impact_distance;
                    ALTER TABLE player_game_batting ADD fence_impact_angle;
                    ALTER TABLE player_game_batting ADD fence_impact_time;
                    ALTER TABLE player_game_batting ADD decision_swung;
                    UPDATE player_game_batting SET outbound_result='HomeRun' WHERE result='HomeRun';
                    INSERT INTO player_game_batting
                        (game_id,count_seq,batter_id,result,launch_speed,launch_angle,adjusted_contact_type,
                         final_hla_deg,first_bounce_time,first_bounce_distance,fence_impact_time)
                    VALUES (1,6,7,'Double',43,35,'SolidContact',-32,4,90,3),
                           (1,7,8,'Out',44,34,'SolidContact',10,NULL,NULL,NULL),
                           (1,8,8,'Out',40,17,'SolidContact',27,2,58,NULL),
                           (1,9,9,'HomeRun',48,35,'SolidContact',0,NULL,NULL,NULL);
                    UPDATE player_game_batting SET decision_swung=0 WHERE count_seq=8;
                    CREATE TABLE stadium(id PRIMARY KEY,name,fence_height);
                    INSERT INTO stadium VALUES (3,'Park',4);
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES (7,1,'A','A'),(8,1,'B','B'),(9,2,'C','C');
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,catch_fielder_position,
                        interception_fielder_position,catch_type,play_type,time_to_field);
                    INSERT INTO player_game_fielding VALUES
                        (1,6,0,'C',NULL,NULL,'TouchPlay',0),
                        (1,6,1,'LF','LF','BounceCatch','TouchPlay',5),
                        (1,6,2,'SB',NULL,NULL,'TouchPlay',6),
                        (1,7,1,'CF','CF','DirectFly','CatchPlay',3.5),
                        (2,7,1,'RF',NULL,'BounceCatch','TouchPlay',6);
                    CREATE TABLE player_game_fielding_candidate(game_id,count_seq,fielder_position,fielder_id,
                        lane_eligible,distance_eligible,evaluated,air_samples,reachable_samples,risk_ok_samples,
                        max_air_margin_sec,required_margin_sec,end_reason,interception_catch_type,
                        interception_time_sec,selected,selected_path);
                    INSERT INTO player_game_fielding_candidate VALUES
                        (1,6,'LF',55,1,1,1,6,1,0,-.2,.3,'FenceImpact',NULL,NULL,0,NULL),
                        (1,6,'SS',56,1,1,1,6,1,0,-.2,.3,'FenceImpact',NULL,NULL,0,NULL),
                        (2,6,'RF',58,1,1,1,6,1,0,-.2,.3,'FenceImpact',NULL,NULL,0,NULL);
                ''')
            before = path.read_bytes()
            command = [sys.executable, offense_audit.__file__, '--batter-id', '7', '--season', '2026',
                       '--batted-balls']
            proc = subprocess.run(command, env=dict(os.environ, SABERBB_DB=str(path)), text=True,
                                  capture_output=True, check=True)
            report = json.loads(proc.stdout)
            details = report['batted_balls']
            self.assertEqual([(row['game_id'], row['count_seq'], row['cohort'], row['result'])
                              for row in details['plays']],
                             [(1, 3, 'selected', 'HomeRun'), (1, 6, 'selected', 'Double'),
                              (1, 7, 'teammate', 'Out')])
            hr, double, fly_out = details['plays']
            self.assertIsNone(hr['first_fielding'])
            self.assertEqual((double['final_hla_deg'], double['fence_impact_time']), (-32, 3))
            self.assertEqual(double['first_fielding']['time_to_field'], 5)
            self.assertIsNone(double['first_fielding']['catch_z_m'])
            self.assertFalse(double['outfield_fly_out'])
            self.assertTrue(fly_out['outfield_fly_out'])
            self.assertEqual([(row['count_seq'], row['fielder_id']) for row in details['outfield_candidates']],
                             [(6, 55)])
            self.assertEqual(details['stadiums'][0]['fence_height'], 4)
            self.assertEqual(report['selected']['batting']['fair_contacts'], 2)
            self.assertEqual(path.read_bytes(), before)

    def test_contact_ev_checks_the_saved_model_and_intent_on_same_speed_balls(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'test.db'
            self.fixture(path)
            with sqlite3.connect(path) as conn:
                conn.executescript('''
                    ALTER TABLE game ADD COLUMN stadium_id DEFAULT 1;
                    ALTER TABLE game ADD COLUMN game_type DEFAULT 'Regular';
                    ALTER TABLE game ADD COLUMN away_team_id DEFAULT 1;
                    ALTER TABLE game ADD COLUMN home_team_id DEFAULT 2;
                    CREATE TABLE stadium(id PRIMARY KEY,name);
                    INSERT INTO stadium VALUES(1,'Test');
                    CREATE TABLE player_info(id PRIMARY KEY,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES(7,1,'Selected','Batter'),(8,1,'Team','Mate');
                    ALTER TABLE batter_info ADD COLUMN swing_power REAL DEFAULT 0;
                    UPDATE batter_info SET swing_power=1.0986122886681098 WHERE player_id=7;
                    INSERT INTO batter_info VALUES(8,'ClassicAnalyst',-1.0986122886681098);
                    CREATE TABLE defense_skills(player_id PRIMARY KEY,position);
                    INSERT INTO defense_skills VALUES(7,'RF'),(8,'LF');
                    ALTER TABLE player_game_batting ADD COLUMN outbound_result DEFAULT 'InField';
                    ALTER TABLE player_game_batting ADD COLUMN pitcher_id DEFAULT 11;
                    ALTER TABLE player_game_batting ADD COLUMN bat_speed DEFAULT 34.0;
                    ALTER TABLE player_game_batting ADD COLUMN timing_impact_x_m DEFAULT 0;
                    CREATE TABLE player_game_pitching(game_id,count_seq,pitcher_id,speed);
                    INSERT INTO player_game_pitching VALUES(1,3,11,40),(1,7,11,40);
                    CREATE TABLE player_game_contact_state(game_id,count_seq,state_json);
                    INSERT INTO player_game_contact_state VALUES(1,3,
                        '{"observed_intent_plans":{"decision":{"selected_intent":"LineDrive"}}}');
                    UPDATE player_game_batting
                    SET launch_speed=48.1105,launch_angle=30,timing_impact_x_m=.10,length_offset_m=0
                    WHERE game_id=1 AND count_seq=3;
                    INSERT INTO player_game_batting VALUES
                        (1,7,8,'Double',46.64,35,'SolidContact',0,0,NULL,0,100,'InField',11,34,0),
                        (1,8,8,'Out',43,39,'SolidContact',0,0,NULL,0,100,'InField',11,34,0),
                        (1,9,8,'Out',43,39,'SolidContact',0,0,NULL,0,100,'InField',11,33,0);
                ''')
            before = path.read_bytes()
            report = offense_audit.audit(path, 2026, batter_id=7, contact_ev=34)['contact_ev']
            self.assertEqual(report['current_season_roster_power_median'], 0)
            selected = report['cohorts']['selected']['matched_bat_speed_hard_lift']
            teammate = report['cohorts']['teammate']['matched_bat_speed_hard_lift']
            self.assertEqual(selected['by_intent']['LineDrive']['home_runs'], 1)
            live = selected['reconstruction']['roster_median_25pct']
            self.assertEqual(live['coverage']['matched'], 1)
            self.assertAlmostEqual(sum(live['mean_terms'].values()), 48.1105)
            self.assertEqual(selected['reconstruction']['uncompressed']['coverage']['reconstruction_mismatch'], 1)
            self.assertEqual(teammate['by_intent']['Unknown']['fair_contacts'], 2)
            raw = teammate['reconstruction']['uncompressed']['coverage']
            self.assertEqual((raw['matched'], raw['missing_or_invalid_inputs']), (1, 1))
            self.assertEqual(path.read_bytes(), before)

    def test_cli_requires_database_environment(self):
        env = dict(os.environ)
        env.pop('SABERBB_DB', None)
        result = subprocess.run([sys.executable, offense_audit.__file__], env=env, text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('SABERBB_DB is not set', result.stderr)
