import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

import roster_audit

ROOT = Path(__file__).resolve().parents[2]


def fixture(db):
    for name in ("game_table", "team_table", "player_info_table", "manager_table",
                 "team_manager_table", "defense_skills_table", "registration_history",
                 "game_player_injury_table", "game_pitcher_workload_table", "game_bullpen",
                 "stat_cache_table", "bullpen_policy"):
        db.executescript((ROOT / "migrations/ddl" / (name + ".sql")).read_text())
    db.executescript("""
        INSERT INTO team(id,league_id,name) VALUES(1,1,'球団Ａ'),(2,1,'B');
        INSERT INTO player_info(id,team_id,first_name,last_name,birth_date,height_cm,
          weight_kg,birthplace,uniform_number) VALUES
          (11,1,'A','B','2000-01-01',180,80,'Tokyo',1),
          (12,2,'C','D','2000-01-01',180,80,'Tokyo',2);
        INSERT INTO defense_skills VALUES(11,'CF'),(12,'P');
        INSERT INTO manager(id,player_info_id,batting_policy,lineup_strategy) VALUES
          (4,100,'situational',NULL),(5,101,'situational','defense_first');
        INSERT INTO team_manager VALUES(1,4),(2,5);
        INSERT INTO bullpen_policy VALUES(2,5,'Protect');
        INSERT INTO game(id,season,seq,planned_date,actual_date,away_team_id,home_team_id,game_type)
        VALUES (1,2026,1,'2026-04-01','2026-04-01',1,2,'Regular'),
               (2,2026,1,'2026-04-02','2026-04-02',1,2,'Regular'),
               (3,2026,1,'2026-04-03','2026-04-03',1,2,'Regular'),
               (4,2026,1,'2026-04-07','2026-04-07',1,2,'Regular'),
               (5,2026,1,'2026-04-17','2026-04-17',1,2,'Regular'),
               (6,2026,1,'2026-04-28','2026-04-28',1,2,'Regular'),
               (7,2026,1,'2026-04-29',NULL,1,2,'Regular'),
               (8,2026,1,'2026-04-05','2026-04-05',1,2,'Exhibition'),
               (9,2025,1,'2025-04-01','2025-04-01',1,2,'Regular');
        INSERT INTO registration_history VALUES
          (1,'2026-04-07',4,1,11,0,'2026-04-17','performance'),
          (2,'2026-04-17',5,1,11,1,NULL,'vacancy'),
          (3,'2026-04-28',6,1,11,0,'2026-05-08','performance'),
          (4,'2026-04-07',4,2,12,0,'2026-04-17','injury'),
          (5,'2026-04-18',NULL,2,12,1,NULL,'manual'),
          (6,'2026-04-05',8,2,12,1,NULL,'vacancy');
        INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
          VALUES(1,11,10,0,0,0,0,0,10),(5,11,4,4,0,0,0,0,4);
        INSERT INTO game_player_injury VALUES
          (3,12,'shoulder','moderate','2026-04-03','2026-04-25'),
          (6,11,'wrist_hand','mild','2026-04-28','2026-05-01'),
          (9,12,'knee','mild','2025-04-01','2025-04-06');
        INSERT INTO game_pitcher_workload VALUES
          (1,12,10,4,100),(2,12,20,0,100),(3,12,10,0,100);
        INSERT INTO game_bullpen VALUES
          (1,2,5,12,'Setup',10,0,100,0,0),
          (2,2,5,12,'Setup',10,0.15,100,10,1),
          (3,2,5,12,'Setup',10,0.3,100,20,2),
          (6,2,5,12,'Setup',6,0,100,0,0),
          (4,2,5,12,'Setup',0,0,100,52,3);
    """)


class RosterTest(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        fixture(self.db)

    def decision(self, key, alternate=None):
        data = dict(farm=dict(ab=40, walks=10, hits=12, bases=20, innings=0, runs=0),
                    without_farm=alternate, removed_id=99, cycle="Hot", cycle_before_training="AfterCold")
        self.db.execute("INSERT INTO registration_decision VALUES(?,?)", (key, json.dumps(data)))

    def test_farm_effect_and_first_stint(self):
        self.decision(2)
        self.db.executescript("""
            INSERT INTO registration_decision VALUES(1,'{"cycle":"Cold"}');
            INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
              VALUES(6,11,4,0,0,0,0,0,4);
        """)
        self.db.commit()
        audit = roster_audit.audit(self.db, 2026)["transactions"]["farm_audit"]
        self.assertEqual(audit["effects"], {"no_move": 1})
        self.assertEqual(audit["training_changes"], 1)
        row, = audit["details"]
        self.assertEqual(row["previous_removal_cycle"], "Cold")
        self.assertEqual(row["follow_up"], "removed")
        self.assertEqual(row["days_to_next_removal"], 11)
        self.assertEqual(row["farm"]["ops"], .94)
        self.assertEqual(row["farm"]["avg"], .3)
        self.assertEqual(row["first_team_30d"]["pa"], 4)
        self.assertEqual(row["first_team_30d"]["ops"], 2.)

    def test_farm_pitching_and_incomplete_window(self):
        self.db.execute("UPDATE registration_history SET game_id=5,moved_on='2026-04-17' WHERE id=5")
        self.decision(5, dict(player_id=88, removed_id=99))
        self.db.executescript("""
            UPDATE registration_decision SET detail=json_set(detail,'$.farm.innings',12,'$.farm.runs',4);
            INSERT INTO game_pitching_stat_cache VALUES(5,12,1,6,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0);
        """)
        self.db.commit()
        audit = roster_audit.audit(self.db, 2026)["transactions"]["farm_audit"]
        self.assertEqual(audit["missing"], 1)
        row, = audit["details"]
        self.assertEqual(row["effect"], "different_player")
        self.assertEqual(row["follow_up"], "incomplete")
        self.assertEqual(row["farm"]["ra9"], 3.)
        self.assertEqual(row["first_team_30d"]["ra9"], 4.5)

    def test_farm_legacy(self):
        self.db.executescript("DROP TRIGGER clear_registration_decision; DROP TABLE registration_decision;")
        self.db.commit()
        audit = roster_audit.audit(self.db, 2026)["transactions"]["farm_audit"]
        self.assertEqual((audit["recorded"], audit["missing"]), (0, 1))
        self.assertEqual(audit["effects"], {})

    def test_farm_day_30_excluded_and_retirement_game_included(self):
        self.decision(2, dict(player_id=11, removed_id=99))
        self.db.executescript("""
            DELETE FROM registration_history WHERE id=3;
            UPDATE game SET actual_date='2026-05-17' WHERE id=6;
            INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
              VALUES(6,11,4,0,0,0,0,0,4);
            INSERT INTO registration_history VALUES(7,'2026-05-17',6,1,11,1,NULL,'vacancy'),
              (8,'2026-05-17',6,1,11,0,NULL,'retirement');
        """)
        self.decision(7)
        self.db.commit()
        a, b = roster_audit.audit(self.db, 2026)["transactions"]["farm_audit"]["details"]
        self.assertEqual(a["follow_up"], "complete")
        self.assertEqual(a["first_team_30d"]["pa"], 4)
        self.assertEqual(b["first_team_30d"]["pa"], 4)
        self.assertEqual(b["follow_up"], "removed")

    def test_pitcher_callup_prior_outs_and_pregame_checks(self):
        self.db.executescript((ROOT / "migrations/ddl/game_pitcher_review.sql").read_text())
        self.db.executescript("""
            UPDATE registration_history SET moved_on='2026-04-17',game_id=5 WHERE id=5;
            INSERT INTO registration_history VALUES(7,'2026-04-28',6,2,12,0,NULL,'performance');
            INSERT INTO game_pitching_stat_cache VALUES
            (9,12,1,3,1,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0),
            (1,12,1,51,5,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0),
            (5,12,1,3,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0),
            (6,12,1,6,4,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0);
            INSERT INTO game_bullpen VALUES(5,2,5,12,'Closer',5,0,100,0,0);
            INSERT INTO game_pitcher_review VALUES
            (6,2,'[{"player_id":12,"gate":"qualified","vulnerable":true,"replacement":{"player_id":19},"season_outs":54,"required_outs":24}]');
        """)
        report = roster_audit.audit(self.db, 2026)["transactions"]["pitcher_callups"]
        self.assertEqual(report["roles_30d"]["Closer"]["outs"], 3)
        self.assertEqual(report["recorded"], 1)
        self.assertEqual(report["retained_at_risk"], {})
        row, = report["details"]
        self.assertEqual(row["prior_seasons"]["saves"], 1)
        self.assertEqual(row["prior_seasons"]["games"], 1)
        self.assertEqual(row["prior_seasons"]["last_season"], 2025)
        self.assertEqual(row["days_to_observed_threshold"], 11)
        self.assertEqual(row["season_before"]["outs"], 51)
        self.assertEqual(row["days_to_season_18_ip"], 0)
        self.assertEqual(row["days_to_removal"], 11)
        self.assertEqual(row["first_30d"]["games"], 1)
        self.assertTrue(row["reviews"][0]["removed"])
        self.assertEqual(row["reviews"][0]["replacement"]["player_id"], 19)
        self.assertEqual(report["follow_up"]["30"]["eligible"], 0)

    def test_pitcher_review_cooldown_with_no_appearance(self):
        self.db.executescript((ROOT / "migrations/ddl/game_pitcher_review.sql").read_text())
        self.db.executescript("""
            UPDATE registration_history SET moved_on='2026-04-17',game_id=5 WHERE id=5;
            INSERT INTO game_pitching_stat_cache VALUES
            (1,12,1,54,18,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0);
            INSERT INTO game_pitcher_review VALUES
            (6,2,'[{"player_id":12,"gate":"qualified","vulnerable":true,"cooldown":true}]');
        """)
        report = roster_audit.audit(self.db, 2026)["transactions"]["pitcher_callups"]
        row, = report["details"]
        self.assertIsNone(row["prior_seasons"])
        self.assertIsNone(row["days_to_observed_threshold"])
        self.assertEqual(row["team_games_30d"], 2)
        self.assertIsNone(row["days_to_first_outing"])
        self.assertEqual(row["retained_at_risk"], {"cooldown": 1})
        self.assertEqual(row["follow_up"], "incomplete")

    def test_spells_form_and_manual(self):
        t = roster_audit.audit(self.db, 2026)["transactions"]
        self.assertEqual(t["total"]["promotions"], 2)
        self.assertEqual(t["total"]["game_linked_promotions"], 1)
        self.assertEqual(t["teams"][2]["bullpen_policy"], "Protect")
        self.assertEqual(t["by_strategy"]["condition_first"]["teams"], [1])
        self.assertEqual(t["active_days"]["mean"], 11)
        self.assertEqual(t["farm_days"]["mean"], 10.5)
        self.assertEqual(t["day_10_then_performance_removal"], 1)
        usage = t["call_up_usage"]
        self.assertEqual(usage["games_with_pa"], dict(zero=0, one=1, two_plus=0))
        self.assertEqual(usage["details"][0]["pa"], 4)
        self.assertEqual(usage["promotion_game_pa"], 1)
        self.assertEqual(usage["details"][0]["days_to_first_pa"], 0)
        trip = t["returns"][0]
        self.assertEqual(trip["form_at_removal"]["adjustment"], -.175)
        self.assertEqual(trip["form_at_return"], dict(pa=0, adjustment=0))
        self.assertEqual(trip["days_to_next_removal"], 11)

    def test_call_up_window_and_incomplete_follow_up(self):
        self.db.executescript("""
        INSERT INTO defense_skills VALUES(13,'SS'),(14,'C');
        INSERT INTO registration_history VALUES
          (7,'2026-04-17',5,1,13,1,NULL,'performance'),
          (8,'2026-04-28',6,2,14,1,NULL,'injury');
        INSERT INTO game(id,season,seq,planned_date,actual_date,away_team_id,home_team_id,game_type)
          VALUES (10,2026,2,'2026-04-17','2026-04-17',1,2,'Regular'),
                 (11,2026,1,'2026-04-27','2026-04-27',1,2,'Regular');
        INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
          VALUES(10,11,1,0,0,0,0,0,1),(5,13,0,0,0,0,0,0,0),(11,13,1,0,0,0,0,0,1);
        """)
        usage = roster_audit.audit(self.db, 2026)["transactions"]["call_up_usage"]
        self.assertEqual(usage["games_with_pa"], dict(zero=1, one=0, two_plus=1))
        self.assertEqual((usage["completed"], usage["incomplete"]), (2, 1))

    def test_workload_and_removals(self):
        data = roster_audit.audit(self.db, 2026)
        self.assertEqual(data["games"], 6)
        injuries = data["injuries"]
        self.assertEqual(injuries["player_removal_rate"], .5)
        self.assertEqual(injuries["days_to_removal"]["mean"], 4)
        p = data["pitching"]
        self.assertEqual(p["selection_by_entering_load"]["50plus"]["unused"], 1)
        self.assertEqual(p["by_player"][12]["total_pitch_equivalents"], 77)
        self.assertEqual(p["by_use"]["prepared_only"]["warmup"], 6)
        line = p["relief_by_consecutive_day"]["3"]
        self.assertEqual(line["injuries_per_100_outings"], 100)
        self.assertEqual(line["mean_entering"], .2)
        self.assertEqual(line["mean_leaving"], .4)

    def test_retirement_and_same_day_order(self):
        self.db.executescript("""
            DELETE FROM registration_history WHERE id=5;
            INSERT INTO game_player_injury VALUES(5,12,'knee','career_ending','2026-04-17','9999-12-31');
            INSERT INTO registration_history VALUES(7,'2026-04-17',5,2,12,0,NULL,'retirement');
        """)
        data = roster_audit.audit(self.db, 2026)
        self.assertEqual(data["injuries"]["matched_reasons"], {"retirement": 1, "injury": 1})
        self.assertEqual(data["injuries"]["days_to_removal"]["histogram"], {0: 1, 4: 1})
        self.assertIsNone(data["injuries"]["details"][-1]["removal_reason"])

    def test_missing_tracking_is_not_zero(self):
        self.db.executescript("DROP TABLE game_bullpen; DROP TABLE registration_history; DROP TABLE game_player_injury;")
        data = roster_audit.audit(self.db, 2026)
        self.assertIsNone(data["transactions"])
        self.assertIsNone(data["injuries"])
        self.assertIsNone(data["pitching"]["overall"]["total"]["mean_entering"])
        self.assertTrue(data["warnings"])

    def test_cli_read_only_and_environment(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "シーズン 2026.db"
            target = Path(tmp) / "result.json"
            db = sqlite3.connect(source)
            self.db.backup(db)
            db.close()
            original = source.read_bytes()
            cmd = [sys.executable, roster_audit.__file__, "--season", "2026", "--output", str(target)]
            subprocess.run(cmd, env=dict(os.environ, SABERBB_DB=str(source)), check=True)
            self.assertEqual(json.loads(target.read_bytes())["games"], 6)
            self.assertEqual(source.read_bytes(), original)
            res = subprocess.run(cmd, env=dict(os.environ, SABERBB_DB=" "), capture_output=True)
            self.assertNotEqual(res.returncode, 0)
            self.assertIn(b"SABERBB_DB", res.stderr)
