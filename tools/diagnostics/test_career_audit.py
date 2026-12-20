import unittest
from collections import Counter, defaultdict

from career_audit import correlation, movement, ranks, rates


class CareerAuditTests(unittest.TestCase):
    def test_rate_denominators(self):
        line = rates(Counter(ab=10, single=1, double=1, homerun=1, bb=2,
                             hbp=1, sf=1, outs=6, earned_runs=1))
        self.assertEqual(line["avg"], 0.3)
        self.assertEqual(line["obp"], 6/14)
        self.assertEqual(line["slg"], 0.7)
        self.assertEqual(line["era"], 4.5)
        self.assertIsNone(rates(Counter())["ops"])

    def test_ties_and_missing_results(self):
        self.assertEqual(ranks({1:0.7, 2:0.5, 3:0.5, 4:None}), {1:1, 2:2.5, 3:2.5})
        self.assertIsNone(correlation([1,1], [2,3]))
        self.assertAlmostEqual(correlation([1,2,3], [3,2,1]), -1)

    def test_growth_includes_unused_players_only_with_paired_ratings(self):
        counts = defaultdict(Counter)
        counts[2]["pa"] = 100
        key = "batter_info.batting_eye"
        current = {1:{key:1}, 2:{key:2}, 3:{key:3}}
        following = {1:{key:1}, 2:{key:3}}
        line = movement([1,2,3], counts, current, following)[key]
        self.assertEqual(line["n"],2)
        self.assertEqual(line["mean_change"],0.5)
        self.assertAlmostEqual(line["correlation"],1)

    def test_plate_appearance_rates(self):
        line = rates(Counter(ab=10, single=3, homerun=1, so=2, sf=1, sh=1,
                             bb=2, hbp=1, pa=15))
        self.assertEqual(line["bip"], 9)
        self.assertEqual(line["babip"], 3/8)
        self.assertEqual(line["bb_rate"], 2/15)
        self.assertEqual(line["k_rate"], 2/15)
        self.assertEqual(line["hbp_rate"], 1/15)

    def test_defense_reconciles_without_multiplying_game_rows(self):
        import sqlite3

        from career_defense import defense
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
        CREATE TABLE game(id,season,home_team_id,away_team_id,home_points,away_points,
                          game_type,planned_date,actual_date);
        INSERT INTO game VALUES(1,2027,1,2,0,6,'Regular','2026-04-01','2026-04-01'),
            (2,2027,1,2,0,5,'Exhibition','2027-04-02','2027-04-02');
        CREATE TABLE game_roster(game_id,player_id,team_id);
        INSERT INTO game_roster VALUES(1,10,1),(1,11,1),(1,12,2);
        CREATE TABLE player_info(id,team_id);
        CREATE TABLE player_ability_history(season,player_id,attribute,value);
        CREATE TABLE game_fielding_stat_cache(game_id,player_id,position,putouts,assists,errors);
        INSERT INTO game_fielding_stat_cache VALUES(1,10,'SS',3,1,1),(2,10,'SS',1,0,8);
        CREATE TABLE player_game_fielding(game_id,catch_fielder_id,catch_fielder_position,catch_type,error_type);
        INSERT INTO player_game_fielding VALUES(1,10,'SS','DirectFly',NULL),
            (1,10,'SS','FinalPickup','Fumble'),(1,10,'SS',NULL,NULL);
        CREATE TABLE game_pitching_stat_cache(game_id,player_id,starts,outs,runs,earned_runs,
                                               unclassified_runs,so,bb,hbp,faced,games);
        INSERT INTO game_pitching_stat_cache VALUES(1,11,1,27,5,2,1,5,6,2,40,1),
            (1,12,1,27,0,0,0,1,1,0,30,1);
        """)
        warnings = []
        rollup, calendar = defense(db,{2027:{1:{"g":1},2:{"g":1}}},warnings)
        d = rollup(2027,[1],{})
        self.assertEqual(calendar[2027]["actual_year_mismatch"],1)
        self.assertEqual(d["unearned"],2)
        self.assertEqual(d["unclassified"],1)
        self.assertEqual(d["attribution_gap"],1)
        self.assertEqual(d["fielding_pct"],0.8)
        self.assertEqual(d["clean_handling_rate"],0.5)
        self.assertEqual(d["missing_pitch_counts"],1)
        self.assertEqual(d["flagged_team_games"],1)
        self.assertIsNone(d["ordinary_allowed_per_game"])
        self.assertTrue(warnings)
