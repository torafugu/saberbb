import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

import babip_fielding
import offense_audit


class BabipFieldingTest(unittest.TestCase):
    def test_reach_requires_complete_coverage_and_distinguishes_filters(self):
        rows = [dict(fielder_position=p, evaluated=0, lane_eligible=0,
                     air_probe_risk_ok_samples=0, air_probe_reachable_samples=0,
                     air_probe_max_margin_sec=-0.2) for p in ('LF', 'CF', 'RF')]
        def status():
            return babip_fielding.reach(rows, babip_fielding.OUTFIELD)[0]

        self.assertEqual(status(), 'late')
        rows[0].update(air_probe_reachable_samples=1, air_probe_max_margin_sec=0.03)
        self.assertEqual(status(), 'reachable_below_required_margin')
        rows[0].update(air_probe_risk_ok_samples=1, air_probe_max_margin_sec=0.1)
        self.assertEqual(status(), 'probe_viable_filtered_lane')
        rows[0].update(lane_eligible=1)
        self.assertEqual(status(), 'probe_viable_filtered_distance')
        rows[0].update(evaluated=1)
        self.assertEqual(status(), 'probe_viable_evaluated')
        rows.pop()
        self.assertEqual(status(), 'unknown')

    def test_cli_totals_reconcile_and_joins_preserve_one_row_per_ball(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'season.db'
            with sqlite3.connect(path) as conn:
                conn.executescript("""
                    CREATE TABLE game(id,season,game_type,actual_date,away_team_id,home_team_id);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01',1,2),
                        (2,2026,'Regular','1900-01-01',1,2),(3,2025,'Regular','2025-04-01',1,2);
                    CREATE TABLE player_info(id,team_id,first_name,last_name);
                    INSERT INTO player_info VALUES(1,1,'Test','Batter');
                    CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,launch_speed,
                        launch_angle,outbound_result,first_bounce_time,first_bounce_distance,fence_impact_time);
                    INSERT INTO player_game_batting VALUES
                        (1,1,1,'Single',45,5,'InField',1,35,NULL),
                        (1,2,1,'Out',38,30,'InField',4,75,NULL),
                        (1,3,1,'Double',45,27,'InField',4,99,3),
                        (1,4,1,'HomeRun',48,32,'HomeRun',NULL,NULL,NULL),
                        (1,5,1,'ReachedOnError',0,0,NULL,NULL,NULL,NULL),
                        (2,1,1,'Single',35,5,'InField',1,20,NULL),
                        (3,1,1,'Single',35,5,'InField',1,20,NULL);
                    CREATE TABLE count(game_id,seq,point);
                    INSERT INTO count VALUES(1,2,1);
                    CREATE TABLE player_game_fielding(game_id,count_seq,seq,time_to_field,
                        catch_fielder_position,catch_type,error_type);
                    INSERT INTO player_game_fielding VALUES (1,1,1,2,'LF','FinalPickup',NULL),
                        (1,1,2,3,'C',NULL,NULL),(1,2,1,3,'CF','DirectFly',NULL),
                        (1,3,1,5,'CF','FinalPickup',NULL);
                    CREATE TABLE player_game_running(game_id,count_seq,seq,event,throw_target_base,
                        defense_time,runner_time);
                    INSERT INTO player_game_running VALUES (1,1,1,'GrounderPlay','First',4.1,4),
                        (1,1,2,'DoublePlay','Second',5,4),(1,2,1,'TagUp','Home',5,4);
                """)
            before = path.read_bytes()
            run = subprocess.run([sys.executable, offense_audit.__file__, '--season', '2026',
                                  '--league-batting', '--babip-fielding'],
                                 env=dict(os.environ, SABERBB_DB=str(path)), check=True,
                                 capture_output=True, text=True)
            self.assertEqual(path.read_bytes(), before)
            data = json.loads(run.stdout)['babip_fielding']
            self.assertEqual(data['totals']['babip'], 0.5)
            for buckets in data['groups'].values():
                self.assertEqual(sum(v['bip'] for v in buckets.values()), 4)
                self.assertAlmostEqual(sum(v['contribution'] for v in buckets.values()), 0.5)
            groups = data['groups']
            self.assertEqual(groups['angle']['5..10']['mean_pickup_delay_s'], 1)
            self.assertEqual(groups['angle']['unknown']['bip'], 1)
            self.assertEqual(groups['path']['direct_catch']['bip'], 1)
            self.assertEqual(groups['path']['airborne_wall']['hits'], 1)
            self.assertEqual(groups['air_probe']['unknown']['bip'], 4)
            self.assertEqual(groups['first_throw_late_s']['0..0.2']['hits'], 1)
