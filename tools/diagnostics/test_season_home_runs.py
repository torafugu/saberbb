import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from . import season_home_runs as audit
else:
    import season_home_runs as audit

DDL = Path(__file__).resolve().parents[2] / "migrations" / "ddl"


class SeasonHomeRuns(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        for table in ("game", "count", "team", "stadium"):
            self.db.executescript((DDL / (table + "_table.sql")).read_text(encoding="utf-8"))
        self.db.executescript("""
            CREATE TABLE player_game_batting(game_id,count_seq,result,PRIMARY KEY(game_id,count_seq));
            CREATE TABLE season_team_names(season,team_id,name,PRIMARY KEY(season,team_id));
            INSERT INTO team(id,league_id,name) VALUES
                (1,1,'川崎スピカズ'),(2,1,'仙台フレアーズ'),(3,1,'東京ブレイカーズ');
            INSERT INTO season_team_names VALUES (2027,2,'仙台 <旧>');
            INSERT INTO stadium(id,name,foul_pole_distance,center_fence_distance,fence_height)
            VALUES (1,'川崎球場',100,122,4),(2,'仙台球場',96,118,2.5),(9,'代替 & 球場',100,121,3);
            INSERT INTO game(id,season,planned_date,actual_date,game_type,weather,away_team_id,home_team_id,stadium_id)
            VALUES (1,2027,'2027-04-01','2027-04-01','Regular',NULL,1,2,2),
                   (2,2027,'2027-04-02','2027-04-02','Regular',NULL,2,1,1),
                   (3,2028,'2028-04-01','2028-04-01','Regular',NULL,3,2,9),
                   (4,2028,'2028-04-02',NULL,'Regular',NULL,2,3,9),
                   (5,2027,'2027-04-03',NULL,'Regular','Rain',1,2,2),
                   (6,2027,'2027-04-04','2027-04-04','Exhibition',NULL,1,2,2),
                   (7,2027,'2027-10-04','2027-10-04','Postseason',NULL,1,2,2);
            UPDATE game SET makeup_for=5 WHERE id=2;
        """)
        self.add_game(1, ("HomeRun", "Walk", "Foul", "BalkNoStop", "Strikeout"),
                      ("Single", "HomeRun", "Take", "HomeRun", "HitByPitch"))
        self.add_game(2, ("HomeRun", "SacrificeBunt"), ("Out", "ReachedOnError", "DoublePlay"))
        self.add_game(3, ("HomeRun",), ("FieldersChoice", "Triple"))

    def add_game(self, game_id, top, bottom):
        seq = 0
        for side, results in (("Top", top), ("Bottom", bottom)):
            for result in results:
                seq += 1
                self.db.execute("INSERT INTO count(game_id,inning_seq,inning_tb,seq,point,ball,strike,out) "
                                "VALUES (?,1,?,?,0,0,0,0)", (game_id, side, seq))
                self.db.execute("INSERT INTO player_game_batting VALUES (?,?,?)", (game_id, seq, result))

    def test_home_away_and_opponent_follow_the_actual_batting_half(self):
        report = audit.audit(self.db, selectors=("仙台", "1", "川崎"))
        self.assertEqual(report["seasons"], [dict(year=2027, games=2, pending=0)])
        sendai, kawasaki = report["teams"]
        home, away = (sendai["totals"][side] for side in ("home", "away"))
        self.assertEqual(sendai["name"], "仙台 <旧>")
        self.assertEqual((home["games"], away["games"]), (1, 1))
        self.assertEqual(home["own"], dict(pa=4, home_runs=2, home_run_rate=.5, home_runs_per_game=2.))
        self.assertEqual(home["opponent"]["home_run_rate"], 1/3)
        self.assertEqual(away["own"]["home_run_rate"], .5)
        self.assertEqual(away["opponent"]["pa"], 3)
        self.assertEqual(away["opponent"]["home_run_rate"], 0)
        self.assertEqual(home["own"], kawasaki["totals"]["away"]["opponent"])
        self.assertEqual(home["opponent"], kawasaki["totals"]["away"]["own"])
        self.assertEqual(away["own"], kawasaki["totals"]["home"]["opponent"])
        self.assertIn("仙台 &lt;旧&gt;", audit.html(report))

    def test_rates_weight_plate_appearances_and_venues_use_saved_ids(self):
        report = audit.audit(self.db, include_partial=True, selectors=("仙台", "東京"))
        sendai, tokyo = report["teams"]
        self.assertEqual([year["pending"] for year in report["seasons"]], [0, 1])
        self.assertEqual(sendai["totals"]["home"]["own"]["home_run_rate"], 2/6)
        self.assertEqual(sendai["totals"]["home"]["opponent"]["home_run_rate"], 2/4)
        self.assertIsNone(tokyo["totals"]["home"]["opponent"]["home_run_rate"])
        self.assertEqual([(row["stadium_id"], row["side"], row["games"]) for row in sendai["venues"]],
                         [(2, "home", 1), (9, "home", 1), (1, "away", 1)])
        page = audit.html(report)
        self.assertIn("2028*", page)
        self.assertIn("代替 &amp; 球場", page)
        self.assertIn("+50.00 pt", page)

    def test_explicit_range_and_ambiguous_prefixes(self):
        self.db.execute("UPDATE team SET name='仙台別球団' WHERE id=1")
        with self.assertRaisesRegex(ValueError, "複数"):
            audit.audit(self.db, selectors=("仙台",))
        report = audit.audit(self.db, selectors=("仙台 <旧>",), start=2027, end=2027)
        self.assertEqual(report["teams"][0]["team_id"], 2)
        with self.assertRaisesRegex(ValueError, "実施済み公式戦がありません"):
            audit.audit(self.db, selectors=("東京",))

    def test_incomplete_batting_and_stale_cache_are_detected(self):
        self.db.executescript((DDL / "stat_cache_table.sql").read_text(encoding="utf-8"))
        self.db.executescript("""
            UPDATE stat_cache_state SET ready=1;
            INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa)
            VALUES(1,1,5,1,0,0,3,0,7),(2,1,4,0,0,0,1,0,5);
        """)
        audit.audit(self.db)
        self.db.execute("UPDATE game_batting_stat_cache SET pa=6 WHERE game_id=1")
        with self.assertRaisesRegex(ValueError, "試合 1.*成績キャッシュ"):
            audit.audit(self.db)
        self.db.execute("DELETE FROM count WHERE game_id=1 AND seq=1")
        with self.assertRaisesRegex(ValueError, "試合 1.*イニング表裏"):
            audit.audit(self.db)

    def test_cli_writes_both_formats_and_preserves_the_save(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            path = directory / "リーグ #1.sqlite"
            with sqlite3.connect(path) as disk:
                self.db.commit()
                self.db.backup(disk)
            disk.close()
            original = path.read_bytes()
            result = subprocess.run(
                [sys.executable, "-B", audit.__file__, "--team", "仙台",
                 "--html", "home.html", "--output", "home.json"],
                env=dict(os.environ, SABERBB_DB=str(path)), cwd=directory, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr.decode("utf-8"))
            report = json.loads((directory / "home.json").read_text(encoding="utf-8"))
            self.assertEqual([team["team_id"] for team in report["teams"]], [2])
            page = (directory / "home.html").read_text(encoding="utf-8")
            self.assertIn("ホーム 相手本塁打率", page)
            self.assertIn("開催球場別", page)
            self.assertEqual(path.read_bytes(), original)
