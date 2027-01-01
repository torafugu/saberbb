import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from . import season_balance as audit
else:
    import season_balance as audit

DDL = Path(__file__).resolve().parents[2] / "migrations" / "ddl"


class SeasonBalance(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        for name in ("game", "team", "player_info", "stat_cache"):
            self.db.executescript((DDL / (name + "_table.sql")).read_text(encoding="utf-8"))
        self.db.executescript("""
            UPDATE stat_cache_state SET ready=1,version=15;
            INSERT INTO team(id,league_id,name) VALUES(1,1,'A'),(2,1,'B');
            INSERT INTO player_info(id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number)
            VALUES(1,'a','a','2004-04-01',180,80,'A',1),(2,'b','b','1991-04-02',180,80,'B',2);
        """)
        for y in range(2026, 2037):
            self.db.executescript(f"""
                INSERT INTO game(id,season,planned_date,actual_date,away_team_id,home_team_id,game_type,away_points,home_points)
                VALUES({y},{y},'{y}-04-10','{y}-04-10',1,2,'Regular',1,{y-2024});
                INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa,bb,so)
                VALUES({y},1,3,1,0,0,1,2,4,1,1),({y},2,1,0,0,0,0,0,1,0,0);
                INSERT INTO game_pitching_stat_cache VALUES
                ({y},1,1,24,1,0,0,0,0,1,1,1,0,0,0,0,0,2,1,0,0,0,1,0,4,5,0,0),
                ({y},2,1,3,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0);
            """)
        self.db.executescript("""
            INSERT INTO game(season,planned_date,actual_date,weather,away_team_id,home_team_id,game_type)
            VALUES(2036,'2036-05-02',NULL,'Rain',1,2,'Regular'),
                  (2036,'2036-05-03','2036-05-03',NULL,1,2,'Exhibition'),
                  (2036,'2036-05-04','1900-01-01',NULL,1,2,'Regular'),
                  (2037,'2037-05-04',NULL,NULL,1,2,'Regular');
        """)

    def test_window_and_rates(self):
        result = audit.audit(self.db)
        self.assertEqual(result["trend"]["first"], [2026, 2027, 2028])
        self.assertEqual(result["trend"]["last"], [2033, 2034, 2035])
        self.assertEqual(result["trend"]["rates"]["rpg"]["change"], 3.5)
        first = result["seasons"][0]
        self.assertEqual(first["games_behind_by_league"], {"1": 1})
        self.assertEqual(first["rates"]["avg"], .5)
        self.assertEqual(first["rates"]["ops"], .6 + 1.25)
        self.assertEqual(first["rates"]["era"], 1)
        self.assertEqual(first["rates"]["whip"], 1 / 3)
        self.assertEqual(first["rates"]["rpg"], 1.5)
        self.assertEqual(first["core"]["batters"]["coverage"], .8)
        self.assertEqual(first["core"]["batters"]["bands"]["～22"]["n"], 1)
        self.assertEqual(first["core"]["starters"]["mean"], 22)
        self.assertEqual(first["core"]["relievers"]["median"], 34)
        self.assertEqual(result["seasons"][-1]["core"]["starters"]["mean"], 31)

    def test_partial_and_missing(self):
        self.db.execute("UPDATE player_info SET birth_date='?' WHERE id=2")
        self.db.execute("UPDATE game_pitching_stat_cache SET unclassified_runs=1")
        result = audit.audit(self.db, start=2035, include_partial=True)
        self.assertIsNone(result["trend"])
        r = result["seasons"][-1]
        self.assertEqual(r["pending"], 1)
        self.assertIsNone(r["rates"]["era"])
        self.assertEqual(r["core"]["relievers"]["bands"]["不明"]["n"], 1)
        self.assertIn("2036*", audit.html(result))
        with self.assertRaises(ValueError):
            audit.audit(self.db, start=2036)

    def test_incomplete_cache(self):
        self.db.execute("DELETE FROM game_batting_stat_cache WHERE game_id=2030")
        with self.assertRaisesRegex(ValueError, "2030 batting"):
            audit.audit(self.db)

    def test_offseason_events_are_distinct_from_unprocessed_years(self):
        for script in ("player_development", "season_turnover"):
            self.db.executescript((DDL.parent / "upgrades" / (script + ".sql")).read_text(encoding="utf-8"))
        self.db.executescript("""
            INSERT INTO season_turnover_review VALUES(2026),(2027);
            INSERT INTO player_development_event VALUES(2,2027,'pitch_adjustment');
            INSERT INTO player_development VALUES(2,2027,'{}','University',NULL);
            INSERT INTO season_turnover VALUES(2026,1,1,2,'release',26,0,-1,0,0,0);
        """)
        result = audit.audit(self.db)
        a, b, c = result["seasons"][:3]
        self.assertEqual(a["turnover"]["entrants"], {"University": 1})
        self.assertEqual(a["turnover"]["exits"], {"release": 1})
        self.assertEqual(b["turnover"]["total"], 0)
        self.assertNotIn("development_events", a)
        self.assertEqual(b["development_events"], {"pitch_adjustment": 1})
        self.assertIn("新球種による制球難", audit.html(result))
        self.assertNotIn("turnover", c)
        self.assertIn("シーズン終了後", audit.html(result))

    def test_workload_and_age_rates(self):
        row = audit.audit(self.db)["seasons"][0]
        self.assertEqual(row["under26_pa_share"], 4/5)
        self.assertEqual(row["under26_outs_share"], 24/27)
        self.assertEqual(row["age_stats"]["batting"]["～22"]["k_rate"], .25)
        self.assertEqual(row["age_stats"]["pitching"]["～22"]["k9"], 27/24)
        self.assertEqual(row["core"]["starters"]["entry_year_counts"], {"initial_or_unknown": 1})

    def test_team_targets_use_historical_rosters_and_each_clubs_played_games(self):
        self.db.executescript((DDL / "game_roster_table.sql").read_text(encoding="utf-8"))
        self.db.executescript((DDL.parent / "upgrades" / "add_player_history.sql").read_text(encoding="utf-8"))
        self.db.executescript("""
            INSERT INTO team(id,league_id,name) VALUES(3,1,'C');
            INSERT INTO season_team_names VALUES(2026,1,'A <旧>');
            UPDATE player_info SET team_id=2 WHERE id=1;
            INSERT INTO player_info(id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number,team_id)
            VALUES(3,'c','c','2005-04-01',180,80,'C',3,3);
            INSERT INTO game_roster VALUES(2026,1,1,'P'),(2026,2,2,'P'),(3000,1,1,'P');
            UPDATE game SET home_points=3 WHERE id=2026;
            INSERT INTO game(id,season,planned_date,actual_date,away_team_id,home_team_id,game_type,away_points,home_points)
            VALUES(3000,2026,'2026-04-11','2026-04-11',1,3,'Regular',5,6),
                  (3001,2026,'2026-04-12','2026-04-12',1,3,'Exhibition',3,0),
                  (3002,2026,'2026-04-13',NULL,1,3,'Regular',NULL,NULL);
            UPDATE game SET weather='Rain' WHERE id=3002;
            UPDATE game_batting_stat_cache SET ab=4,pa=4,single=0 WHERE game_id=2026 AND player_id=1;
            UPDATE game_batting_stat_cache SET ab=10,pa=10,single=2 WHERE game_id=2026 AND player_id=2;
            INSERT INTO game_batting_stat_cache(game_id,player_id,ab,pa,single,double,triple,homerun,rbi)
            VALUES(3000,1,16,16,3,0,0,2,2),(3000,3,10,10,3,0,0,1,1),
                  (3001,1,6,6,0,0,0,3,3),(3002,1,6,6,0,0,0,3,3);
            UPDATE game_pitching_stat_cache SET runs=3,earned_runs=3 WHERE game_id=2026 AND player_id=1;
            UPDATE game_pitching_stat_cache SET outs=27,runs=1,earned_runs=1 WHERE game_id=2026 AND player_id=2;
            INSERT INTO game_pitching_stat_cache
            VALUES(3000,1,1,30,6,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,6,0,10,10,0,0),
                  (3000,3,1,27,5,0,0,0,0,0,0,1,0,0,0,0,0,0,0,0,0,0,5,0,16,16,0,0);
        """)
        result = audit.audit(self.db, start=2026, end=2026)
        targets = result["seasons"][0]["team_targets"]
        self.assertEqual(targets["out_of_range_teams"], 3)
        a, b, c = targets["teams"]
        self.assertEqual((a["name"], a["games"], b["games"], c["games"]), ("A <旧>", 2, 1, 1))
        self.assertEqual(a["metrics"]["avg"], audit.target_result(.300, .210, .300))
        self.assertEqual(a["metrics"]["era"]["status"], "within")
        self.assertEqual(a["metrics"]["era"]["value"], 4.5)
        self.assertEqual(a["metrics"]["hr"], dict(value=3, lower=1, upper=2, status="above", deviation=1))
        self.assertEqual(b["metrics"]["hr"]["deviation"], -1)
        self.assertEqual(b["metrics"]["era"]["status"], "below")
        self.assertEqual(c["metrics"]["hr"]["status"], "within")
        self.assertEqual(c["metrics"]["era"]["deviation"], .5)
        self.assertEqual(targets["summary"]["hr"],
                         dict(below=1, within=1, above=1, unavailable=0, max_shortfall=1, max_excess=1))
        self.assertAlmostEqual(targets["summary"]["avg"]["max_shortfall"], .01)
        self.assertAlmostEqual(targets["summary"]["avg"]["max_excess"], .10)
        html = audit.html(result)
        self.assertIn("A &lt;旧&gt;", html)
        self.assertIn("目標 1〜2本", html)
        self.assertIn("最大下振れ -1本 / 最大上振れ +1本", html)

    def test_team_targets_keep_missing_and_unclassified_data_out_of_exceedance_counts(self):
        self.db.executescript("""
            UPDATE player_info SET team_id=id;
            UPDATE game_pitching_stat_cache SET runs=2,unclassified_runs=1 WHERE game_id=2026 AND player_id=1;
            UPDATE game_pitching_stat_cache SET runs=1,earned_runs=1 WHERE game_id=2026 AND player_id=2;
            DELETE FROM game_batting_stat_cache WHERE game_id=2026 AND player_id=2;
            UPDATE game_pitching_stat_cache SET runs=0 WHERE game_id=2027 AND player_id=1;
            UPDATE player_info SET team_id=NULL WHERE id=2;
            DELETE FROM game_batting_stat_cache WHERE game_id=2027 AND player_id=2;
        """)
        targets = audit.audit(self.db, start=2026, end=2027)["seasons"]
        a, b = targets[0]["team_targets"]["teams"]
        self.assertEqual(a["metrics"]["era"]["reason"], "unattributed")
        self.assertEqual(b["metrics"]["avg"]["reason"], "missing_stats")
        self.assertEqual(b["metrics"]["hr"]["deviation"], None)
        self.assertEqual(targets[0]["team_targets"]["out_of_range_teams"], 1)
        self.db.execute("UPDATE player_info SET team_id=2 WHERE id=2")
        targets = audit.audit(self.db, start=2026, end=2027)["seasons"]
        self.assertEqual(targets[0]["team_targets"]["teams"][0]["metrics"]["era"]["reason"], "unclassified_runs")
        self.assertEqual(targets[1]["team_targets"]["teams"][0]["metrics"]["era"]["reason"], "runs_mismatch")
        self.assertEqual(targets[0]["team_targets"]["summary"]["era"]["unavailable"], 1)

    def test_team_target_rate_boundaries_are_inclusive_before_rounding(self):
        for value, low, high, status in ((.210, .210, .300, "within"), (.300, .210, .300, "within"),
                                         (.20999, .210, .300, "below"), (.30001, .210, .300, "above"),
                                         (2.0, 2.0, 4.5, "within"), (4.5, 2.0, 4.5, "within")):
            with self.subTest(value=value):
                self.assertEqual(audit.target_result(value, low, high)["status"], status)

    def test_checks(self):
        trend = audit.audit(self.db)["trend"]
        checks = audit.check_changes(trend, ["rpg=3.5", "batters=1", "ops=0"])
        self.assertEqual([c["status"] for c in checks], ["ok", "exceeded", "ok"])
        self.assertEqual(audit.check_changes(None, ["rpg=0"])[0]["status"], "unavailable")
        for item in ["bogus=1", "ops=-1", "ops=nan"]:
            with self.assertRaises(ValueError):
                audit.check_changes(trend, [item])

    def test_cli_read_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "リーグ #1.db"
            disk = sqlite3.connect(path)
            self.db.backup(disk)
            disk.close()
            original = path.read_bytes()
            for options, expected in [([], 1), (["--last", "1"], 2)]:
                result = subprocess.run([sys.executable, "-B", audit.__file__, "--check", "rpg=0.3",
                                         *options], env=dict(os.environ, SABERBB_DB=str(path)),
                                        cwd=tmp, capture_output=True)
                self.assertEqual(result.returncode, expected)
                self.assertTrue(json.loads(result.stdout)["checks"])
            cmd = [sys.executable, "-B", audit.__file__, "--from-season", "2027", "--to-season", "2032",
                   "--html", "test.html", "--output", "test.json"]
            env = dict(os.environ, SABERBB_DB=str(path))
            subprocess.run(cmd, check=True, cwd=tmp, env=env)
            data = json.loads((path.parent / "test.json").read_text(encoding="utf-8"))
            self.assertEqual(len(data["seasons"]), 6)
            self.assertEqual(data["seasons"][0]["team_targets"]["summary"]["hr"]["unavailable"], 2)
            html = (path.parent / "test.html").read_text(encoding="utf-8")
            self.assertIn("投打バランス", html)
            self.assertIn("球団別の目標判定", html)
            self.assertEqual(path.read_bytes(), original)
            self.assertNotEqual(subprocess.run(cmd, cwd=tmp, env=env, capture_output=True).returncode, 0)
