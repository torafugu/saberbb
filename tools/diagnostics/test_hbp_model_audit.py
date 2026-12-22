import math
import sqlite3
import unittest

from hbp_model_audit import MODELS, report


class AvoidanceTests(unittest.TestCase):
    def setUp(self):
        db = self.db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE game(id,season,game_type,actual_date);
            INSERT INTO game VALUES (1,2026,'Regular','2026-04-01'),
                (2,2027,'Regular','2027-04-01'), (3,2026,'Regular','1900-01-01'),
                (4,2026,'Exhibition','2026-03-01'), (5,2026,'Regular',NULL);
            CREATE TABLE player_game_pitching(game_id,count_seq,pitcher_id,pitch_type,
                speed,flight_time,aim_location_x,aim_location_y,actual_location_x,actual_location_y);
            INSERT INTO player_game_pitching VALUES
                (1,1,7,'Slider',35,0.42,-1,0,-2.3,0),
                (1,2,7,'Slider',35,0.42,1,0,2.3,0),
                (1,3,8,'Cutter',42,0.40,0,0,0,0),
                (2,1,7,'Cutter',42,0.39,0,0,2.5,0),
                (3,1,7,'Slider',35,0.42,-1,0,-2.3,0);
            CREATE TABLE player_game_batting(game_id,count_seq,batter_id,result,hbp_avoided);
            INSERT INTO player_game_batting VALUES (1,1,9,'Walk',1),(1,2,9,'HitByPitch',0),
                (1,3,10,'Take',NULL),(2,1,9,'HitByPitch',NULL),(3,1,9,'Take',1);
            CREATE TABLE player_ability_history(player_id,season,attribute,value);
            INSERT INTO player_ability_history VALUES (9,2026,'batter_info.batting_eye',0),
                (7,2026,'pitcher_info.control',1),(8,2026,'pitcher_info.control',-1);
            CREATE TABLE batter_info(player_id,batting_eye);
            INSERT INTO batter_info VALUES (9,2);
            CREATE TABLE game_pitching_stat_cache(game_id,bb,wild_pitches);
            INSERT INTO game_pitching_stat_cache VALUES (1,1,0),(1,0,1),(3,9,9);
            CREATE TABLE stat_cache_state(id,ready);
            INSERT INTO stat_cache_state VALUES (1,1);
        """)

    def test_current_model_and_alternatives(self):
        self.assertEqual(MODELS["current"], MODELS["C"])
        model = MODELS["previous"]
        self.assertEqual(model.avoidance(0.2, 1, 0.01), 0)
        self.assertAlmostEqual(model.avoidance(0.42, 0, 0.1372), 0.5)
        self.assertGreater(model.avoidance(0.42, 1, 0.1372), 0.5)
        r, legacy = report(self.db)["seasons"]
        self.assertEqual((r["games"], r["pitches"], r["candidates"]), (1, 3, 2))
        self.assertEqual((r["avoided"], r["failed"], r["walks_after_avoidance"]), (1, 1, 1))
        self.assertEqual(r["eye_sources"], {"annual": 2})
        self.assertAlmostEqual(r["candidates_per_1000_pitches"], 2000 / 3)
        self.assertAlmostEqual(r["rms_miss_zone"], math.sqrt(2 * 1.3**2 / 3))
        self.assertAlmostEqual(r["control"]["pitch_weighted_mean"], 1/3)
        self.assertEqual(r["control"]["mean"], 0)
        self.assertEqual(r["scored"]["walks"], 1)
        self.assertEqual(r["scored"]["wild_pitches"], 1)
        for key, label in [("speed_kmh", "[120,130)"), ("pitch_type", "Slider"),
                           ("penetration_cm", "[10,15)"), ("pitcher_control", ">=1")]:
            self.assertEqual(r["breakdowns"][key][label]["candidates"], 2)
        expected = [r["models"][k]["expected_hbp"] for k in ("previous", "A", "B", "C")]
        self.assertAlmostEqual(expected[0], 2 / (1 + math.exp((0.1372 - 0.108) / 0.035)))
        self.assertTrue(all(x < y for x, y in zip(expected, expected[1:])))
        self.assertEqual(legacy["untracked_hbp"], 1)
        self.assertIsNone(legacy["models"]["current"]["expected_hbp"])
        self.assertIsNone(legacy["scored"])

    def test_missing_ratings_and_incomplete_cache(self):
        self.db.executescript("""
            DROP TABLE player_ability_history;
            UPDATE stat_cache_state SET ready=0;
            UPDATE player_game_batting SET hbp_avoided=0 WHERE game_id=2;
        """)
        old = report(self.db, 2026)["seasons"][0]
        self.assertEqual(old["eye_sources"], {"neutral": 2})
        self.assertIsNone(old["scored"])
        self.assertEqual(report(self.db, 2027)["seasons"][0]["eye_sources"], {"current": 1})
        self.db.execute("UPDATE player_game_pitching SET flight_time=0 WHERE game_id=2")
        self.assertEqual(report(self.db, 2027)["seasons"][0]["modeled_candidates"], 0)

    def test_older_schema(self):
        self.db.execute("DROP TABLE player_game_batting")
        with self.assertRaisesRegex(ValueError, "hbp_avoided"):
            report(self.db)


if __name__ == "__main__":
    unittest.main()
