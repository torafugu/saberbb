import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

import swing_error_audit


class SwingErrorAuditTest(unittest.TestCase):
    def test_cli_matches_swings_and_reports_each_stage_with_one_denominator(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'season.db'
            with sqlite3.connect(path) as conn:
                conn.executescript("""
                    CREATE TABLE game(id PRIMARY KEY, season, game_type, actual_date);
                    INSERT INTO game VALUES (1,2026,'Regular','2026-04-01'),
                        (2,2026,'Regular','1900-01-01'), (3,2026,'Playoff','2026-10-01'),
                        (4,2027,'Regular','2027-04-01');
                    CREATE TABLE player_info(id PRIMARY KEY, team_id, first_name, last_name);
                    INSERT INTO player_info VALUES (584,1,'A','A'),(521,2,'B','B');
                    CREATE TABLE count(game_id, seq, inning_seq, inning_tb, ball, strike);
                    INSERT INTO count VALUES (1,1,1,'Top',1,2),(1,2,1,'Top',0,0);
                    CREATE TABLE player_game_batting(
                        game_id,count_seq,batter_id,result,outbound_result,adjusted_contact_type,
                        adapted_horizontal_offset_m,adapted_vertical_offset_m,adapted_timing_offset_sec,
                        contact_offset_x_m,contact_offset_z_m,timing_error,timing_impact_x_m,
                        length_offset_m,thickness_offset_m,decision_count_status,decision_swung
                    );
                    CREATE TABLE player_game_pitching(
                        game_id,count_seq,pitch_type,speed,actual_location_x,actual_location_y,
                        horizontal_offset_m,vertical_offset_m,timing_offset_sec
                    );
                """)

                def swing(seq, pid, raw, *, game=1, x=1.0, speed=41.0, status='C12',
                          result='Single', contact='SolidContact', outbound='InField',
                          swung=1, pitch_type='FourSeamFastball', adapted=0.006):
                    conn.execute('INSERT INTO player_game_batting VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)',
                                 (game, seq, pid, result, outbound, contact, adapted, -0.005, 0.002,
                                  0.022, -0.004, 0.003, 0.014, 0.041, 0.012, status, swung))
                    if pitch_type:
                        conn.execute('INSERT INTO player_game_pitching VALUES (?,?,?,?,?,?,?,?,?)',
                                     (game, seq, pitch_type, speed, x, 0.0, raw, -0.010, 0.004))

                # The first saved count is after a take. This old swinging third strike
                # uses the prior row's 1-2 count because its swing decision is absent.
                swing(1, 584, 0.010, result='Take', contact='Take', swung=0)
                swing(2, 584, 0.010, status=None, swung=None, result='Strikeout', contact='SwungAndMiss')
                swing(3, 584, -0.010)
                swing(4, 584, 0.010, result='Out', outbound='Foul')
                swing(5, 584, 0.010, x=1.001)
                swing(6, 584, 0.010, speed=45.0)  # Different speed band, too few controls.
                swing(7, 584, 0.010, adapted=None)
                swing(8, 584, 0.010, pitch_type=None)
                swing(9, 584, 0.010, status=None)  # Missing both count sources.
                swing(10, 521, 0.0, speed=45.0)
                swing(11, 521, 0.0, status='C00')
                swing(12, 521, 0.0, status='C01')
                for game in (2, 3, 4):
                    swing(2, 584, 7.0, game=game)
                for seq in range(20, 25):
                    swing(seq, 777, 0.020)
                for seq in range(25, 35):
                    swing(seq, 777, 0.100, x=1.001)
                for seq in range(35, 39):
                    swing(seq, 777, 0.500, speed=45.0)
                swing(39, 777, 1.000, status='C02')
                swing(40, 777, 1.000, pitch_type='Slider')

            before = path.read_bytes()
            args = [sys.executable, swing_error_audit.__file__, '--season', '2026',
                    '--batter-id', '584', '--batter-id', '521']
            proc = subprocess.run(args, env=dict(os.environ, SABERBB_DB=str(path)),
                                  text=True, capture_output=True, check=True)
            report = json.loads(proc.stdout)
            self.assertEqual(report['scope']['completed_regular_games'], 1)
            batter, control = report['batters']
            self.assertEqual(batter['coverage'], {'swings': 8, 'unknown_strikes': 1})
            self.assertEqual(control['by_strikes']['0']['target_all_complete']['swings'], 1)
            self.assertEqual(control['by_strikes']['1']['target_all_complete']['swings'], 1)
            matched = batter['by_strikes']['2']
            self.assertEqual(matched['coverage']['target'],
                             {'swings': 7, 'missing_error_measurements': 2, 'missing_pitch_cell': 1})
            self.assertEqual(matched['target_matched_fraction'], 4/5)
            self.assertEqual(matched['shared_pitch_cells'], 2)
            self.assertEqual(matched['target']['outcome_rates'], {'whiff': .25, 'foul': .25, 'fair': .50, 'other': 0})
            self.assertEqual(matched['reference']['swings'], 15)
            target, reference = (matched[name]['stages'] for name in ('target', 'reference'))
            self.assertAlmostEqual(reference['before_adaptation']['horizontal_mm']['mean_abs'], 40)
            self.assertEqual(reference['before_adaptation']['horizontal_mm']['p90_abs'], 100)
            self.assertAlmostEqual(target['after_adaptation']['horizontal_mm']['mean_abs'], 6)
            self.assertAlmostEqual(target['after_execution']['horizontal_mm']['mean_abs'], 8)
            self.assertAlmostEqual(target['execution_delta']['timing_ms']['mean'], 1)
            self.assertAlmostEqual(target['contact_geometry']['world_x_mm']['mean'], 22)
            self.assertEqual(path.read_bytes(), before)

            with sqlite3.connect(path) as conn:
                conn.execute('ALTER TABLE player_game_batting DROP COLUMN timing_impact_x_m')
            old = swing_error_audit.audit(path, 2026, [584])['batters'][0]['by_strikes']['2']
            self.assertEqual(old['target']['swings'], 0)
            self.assertEqual(old['coverage']['target']['missing_error_measurements'], 7)
            self.assertIsNone(old['target']['stages']['before_adaptation']['horizontal_mm']['p90_abs'])


if __name__ == '__main__':
    unittest.main()
