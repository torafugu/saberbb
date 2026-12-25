import io
import csv
import sqlite3
import unittest
from pathlib import Path

if __package__:
    from . import season_abilities as abilities
else:
    import season_abilities as abilities


class AbilityReport(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        ddl = Path(__file__).resolve().parents[2] / "migrations" / "ddl"
        for name in ("game", "team", "player_info", "stat_cache", "pitch_skill"):
            self.db.executescript((ddl / (name + "_table.sql")).read_text(encoding="utf-8"))
        self.db.executescript("""
            UPDATE stat_cache_state SET ready=1,version=15;
            CREATE TABLE game_season(current_season INTEGER);
            INSERT INTO game_season VALUES(2027);
            INSERT INTO team(id,league_id,name) VALUES(1,1,'A'),(2,1,'B');
            INSERT INTO player_info(id,team_id,first_name,last_name,birth_date,height_cm,weight_kg,birthplace,uniform_number)
            VALUES (1,NULL,'a','a','1990-04-01',180,80,'A',1),
                   (2,2,'b','b','2004-04-02',180,80,'B',2),
                   (3,1,'c','c','2008-04-02',180,80,'C',1);
            CREATE TABLE defense_skills(player_id,position);
            INSERT INTO defense_skills VALUES(1,'P'),(2,'C'),(3,'P');
            CREATE TABLE season_turnover(season,outgoing,incoming);
            INSERT INTO season_turnover VALUES(2026,1,3);
            CREATE TABLE player_ability_history(player_id,season,attribute,value);
            INSERT INTO player_ability_history VALUES
            (1,2026,'pitcher_info.velocity',40),(1,2026,'pitcher_info.control',1),
            (1,2026,'pitcher_info.stamina',2),(1,2027,'pitcher_info.velocity',99),
            (2,2026,'batter_info.batting_eye',0),(2,2026,'batter_info.bat_control',1),
            (2,2026,'batter_info.swing_speed',32);
            CREATE TABLE pitcher_info(player_id,velocity,control,stamina);
            INSERT INTO pitcher_info VALUES(1,99,0,0),(3,42,0,2);
            CREATE TABLE batter_info(player_id,batting_eye,bat_control,swing_speed,swing_timing);
            INSERT INTO batter_info VALUES(2,0.4,1,33,.8);
            CREATE TABLE pitch_development_history(player_id,season,mastery_before,mastery_after);
            INSERT INTO pitch_development_history VALUES(1,2026,40,55),(1,2026,39,44);
            CREATE TABLE pitch_development(player_id,pitch_type,mastery);
            INSERT INTO pitch_skill VALUES(3,'Slider',1,.9,1,1,1,1,1,1);
        """)
        for year, pid in [(2026, 1), (2027, 3)]:
            self.db.executescript(f"""
                INSERT INTO game(id,season,planned_date,actual_date,away_team_id,home_team_id,game_type,away_points,home_points)
                VALUES({year},{year},'{year}-04-10','{year}-04-10',1,2,'Regular',1,0);
                INSERT INTO game_batting_stat_cache(game_id,player_id,ab,single,double,triple,homerun,rbi,pa,bb,so)
                VALUES({year},2,3,1,0,0,0,1,4,1,1);
                INSERT INTO game_pitching_stat_cache VALUES
                ({year},{pid},1,24,1,0,0,0,0,1,1,1,0,0,0,0,0,2,1,0,0,0,1,0,4,5,0,0);
            """)

    def test_turnover_and_mastery_timing(self):
        self.db.execute("PRAGMA query_only=ON")
        report = abilities.audit(self.db)
        self.assertEqual(report["warnings"], [])
        a, b = (row["metrics"] for row in report["seasons"])
        self.assertEqual(a["velocity"]["all"]["mean"], 144)
        self.assertEqual(a["mastery"]["all"]["mean"], 40)
        self.assertEqual(a["arsenal"]["all"]["mean"], 1)
        self.assertEqual(b["velocity"]["all"]["n"], 1)
        self.assertEqual(b["velocity"]["all"]["paired_n"], 0)
        self.assertAlmostEqual(b["velocity"]["rookies"]["mean"], 151.2)
        self.assertEqual(b["mastery"]["starters"]["mean"], 60)
        self.assertEqual(b["batting_eye"]["～22"]["paired_change"], .4)
        self.assertNotIn("/*REPORT*/", abilities.html(report))
        stream = io.StringIO()
        abilities.write_csv(report, stream)
        self.assertEqual(next(csv.DictReader(io.StringIO(stream.getvalue())))["year"], "2026")

    def test_timing_only_reconstructs_before_first_snapshot(self):
        def timing():
            return abilities.audit(self.db)["seasons"][0]["metrics"]["swing_timing"]["all"]
        self.assertEqual(timing()["reconstructed"], 1)
        self.assertEqual(timing()["mean"], .8)
        self.db.execute("INSERT INTO player_ability_history VALUES(2,2027,'batter_info.swing_timing',.5)")
        self.assertEqual(timing()["mean"], .5)
        self.db.execute("INSERT INTO player_ability_history VALUES(2,2025,'batter_info.swing_timing',.3)")
        self.assertEqual(timing()["missing"], 1)
        self.db.execute("INSERT INTO player_ability_history VALUES(2,2026,'batter_info.swing_timing',.4)")
        self.assertEqual(timing()["reconstructed"], 0)
        self.assertEqual(timing()["mean"], .4)

    def test_missing_is_not_backfilled_from_current(self):
        self.db.execute("DELETE FROM player_ability_history WHERE attribute='batter_info.batting_eye'")
        result = abilities.audit(self.db, end=2026)
        self.assertTrue(result["warnings"])
        self.assertEqual(result["seasons"][0]["metrics"]["batting_eye"]["all"], {"n": 0, "missing": 1})

    def test_percentiles_weighting_and_matched_players(self):
        row = abilities.distribution({1: 1, 2: 3}, {1, 2, 3}, {1: 3, 2: 1}, {1: .5, 4: 9})
        self.assertEqual(row["p10"], 1.2)
        self.assertEqual(row["p50"], 2)
        self.assertEqual(row["weighted_mean"], 1.5)
        self.assertEqual(row["paired_change"], .5)
        self.assertEqual(row["missing"], 1)
