import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from . import season_batted_ball_profile as profile
else:
    import season_batted_ball_profile as profile

DDL = Path(__file__).resolve().parents[2] / "migrations" / "ddl"


class SeasonBattedBallProfile(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        for table in ("game", "count", "team", "stadium"):
            self.db.executescript((DDL / (table + "_table.sql")).read_text(encoding="utf-8"))
        self.db.executescript("""
            CREATE TABLE player_game_batting(
                game_id INTEGER,count_seq INTEGER,result TEXT,outbound_result TEXT,
                launch_speed REAL,launch_angle REAL,PRIMARY KEY(game_id,count_seq)
            );
            INSERT INTO team(id,league_id,name) VALUES (1,1,'川崎 <A>'),(2,1,'相手球団');
            INSERT INTO stadium(id,name,foul_pole_distance,center_fence_distance,fence_height)
            VALUES (2,'川崎 & ドーム',100,122,4),(3,'他球場',99,120,3);
            INSERT INTO game(id,season,planned_date,actual_date,game_type,away_team_id,home_team_id,stadium_id)
            VALUES (1,2056,'2056-04-01','2056-04-01','Regular',2,1,2),
                   (2,2056,'2056-04-02','2056-04-02','Regular',1,2,3),
                   (3,2056,'2056-04-03','2056-04-03','Regular',2,1,3),
                   (4,2056,'2056-04-04','2056-04-04','Regular',1,2,2),
                   (5,2056,'2056-04-05',NULL,'Regular',2,1,2),
                   (6,2056,'2056-04-06','1900-01-01','Regular',2,1,2),
                   (7,2056,'2056-04-07','2056-04-07','Exhibition',2,1,2),
                   (8,2056,'2056-04-08','2056-04-08','Postseason',2,1,2),
                   (9,2057,'2057-04-01','2057-04-01','Regular',2,1,2);
        """)
        self.add_batting(1, "Top", [
            ("HomeRun", "HomeRun", 41, 21),
            ("Out", "Foul", 44, 21),
            ("Foul", "Foul", 41, 21),
            ("Strikeout", "None", 0, 0),
        ])
        self.add_batting(1, "Bottom", [
            ("Out", "HomeRun", 40, 20),
            ("HomeRun", "Fair", 44.99, 24.99),
            ("Out", "Fair", 39.99, 20),
            ("SacrificeBunt", "Fair", 7, -11),
            ("HomeRun", "HomeRun", None, 25),
            ("Out", "Fair", 0, 0),
            ("Out", "Fair", 41, float("inf")),
            ("Walk", "None", 0, 0),
        ])
        self.add_batting(2, "Top", [("Out", "Fair", 44, 22), ("Double", "Fair", 45, 25)])
        self.add_batting(2, "Bottom", [("HomeRun", "HomeRun", 44, 22)])
        self.db.commit()

    def add_batting(self, game, side, records):
        start = 1 if side == "Top" else 101
        for seq, record in enumerate(records, start=start):
            self.db.execute(
                "INSERT INTO count(game_id,inning_seq,inning_tb,seq,point,ball,strike,out) VALUES (?,1,?,?,0,0,0,0)",
                (game, side, seq))
            self.db.execute("INSERT INTO player_game_batting VALUES (?,?,?,?,?,?)", (game, seq, *record))

    def test_same_bands_across_lineups_and_missing_measurements(self):
        report = profile.audit(self.db, 2056, 1, 2)
        home, away, visitors = (report["groups"][key] for key in profile.GROUPS)
        self.assertEqual([g["games"] for g in (home, away, visitors)], [1, 1, 1])
        self.assertEqual(home, dict(games=1, fair_batted_balls=7, home_runs=2,
                                    measured_batted_balls=4, unmeasured_batted_balls=3, unmeasured_home_runs=1))
        self.assertEqual(away["home_runs"], 0)
        self.assertEqual(visitors["fair_batted_balls"], 1)

        speed = report["launch_speed_ms"]
        angle = report["launch_angle_deg"]
        speed_band = next(i for i, row in enumerate(speed) if row["min_inclusive"] == 40)
        angle_band = next(i for i, row in enumerate(angle) if row["min_inclusive"] == 20)
        cells = {(row["speed_band"], row["angle_band"]): row["groups"]
                 for row in report["home_run_rates_by_band"]}
        self.assertEqual(cells[speed_band, angle_band], {
            "home": dict(batted_balls=2, home_runs=1, home_run_rate=.5),
            "away": dict(batted_balls=1, home_runs=0, home_run_rate=0.),
            "visitors": dict(batted_balls=1, home_runs=1, home_run_rate=1.),
        })
        self.assertEqual(cells[speed_band + 1, angle_band + 1]["away"]["batted_balls"], 1)
        self.assertIsNone(cells[0, 1]["home"]["home_run_rate"])
        self.assertEqual(speed[speed_band]["groups"]["home"]["share"], .5)
        self.assertEqual(angle[angle_band]["groups"]["home"]["share"], .75)
        for key in profile.GROUPS:
            for axis in (speed, angle):
                self.assertAlmostEqual(sum(row["groups"][key]["share"] for row in axis), 1.)
            self.assertEqual(sum(cell[key]["batted_balls"] for cell in cells.values()),
                             report["groups"][key]["measured_batted_balls"])

    def test_mismatched_inning_and_no_away_games(self):
        self.db.execute("UPDATE game SET actual_date=NULL WHERE id=2")
        report = profile.audit(self.db, 2056, 1, 2)
        self.assertEqual(report["groups"]["away"]["games"], 0)
        self.assertIsNone(report["launch_speed_ms"][0]["groups"]["away"]["share"])
        self.db.execute("DELETE FROM count WHERE game_id=1 AND seq=101")
        with self.assertRaisesRegex(ValueError, "試合 1 の一球番号 101"):
            profile.audit(self.db, 2056, 1, 2)
        self.db.execute("INSERT INTO count VALUES (1,2,'Top',1,0,0,0,0,NULL)")
        with self.assertRaisesRegex(ValueError, "試合 1 の一球番号 1"):
            profile.audit(self.db, 2056, 1, 2)

    def test_cli_writes_html_and_json_without_modifying_the_database(self):
        with tempfile.TemporaryDirectory() as folder:
            db_path = Path(folder) / "save.sqlite"
            with sqlite3.connect(db_path) as db:
                self.db.backup(db)
            before = db_path.read_bytes()
            html_path = Path(folder) / "profile.html"
            json_path = Path(folder) / "profile.json"
            cmd = [sys.executable, "-B", profile.__file__, "--season", "2056", "--home-team", "1",
                   "--home-stadium", "2", "--html", str(html_path), "--output", str(json_path)]
            env = dict(os.environ, SABERBB_DB=str(db_path))
            result = subprocess.run(cmd, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(db_path.read_bytes(), before)
            self.assertEqual(json.loads(json_path.read_text(encoding="utf-8")), profile.audit(self.db, 2056, 1, 2))
            page = html_path.read_text(encoding="utf-8")
            self.assertIn("川崎 &lt;A&gt;", page)
            self.assertIn("川崎 &amp; ドーム", page)
            self.assertIn("50.00%<small>1本 / 2打球", page)
            repeat = subprocess.run(cmd, env=env, capture_output=True, text=True)
            self.assertNotEqual(repeat.returncode, 0)


if __name__ == "__main__":
    unittest.main()
