import csv
import io
import unittest

if __package__:
    from . import season_generations as report, test_season_abilities as fixtures
else:
    import season_generations as report
    import test_season_abilities as fixtures


class Generations(unittest.TestCase):
    def setUp(self):
        fixtures.AbilityReport.setUp(self)
        self.db.executescript("""
            ALTER TABLE season_turnover ADD COLUMN reason TEXT DEFAULT 'retirement';
            ALTER TABLE player_ability_history ADD COLUMN potential REAL DEFAULT 1.5;
            CREATE TABLE player_learning_history(player_id,season,gaps);
            INSERT INTO player_learning_history VALUES
            (2,2026,'[0,0,0,0.6,0,0,0,0,0]'),(2,2027,'[0,0,0,0.1,0,0,0,0,0,0.2]');
        """)

    def test_window_retains_entry_and_excludes_retired_next_year(self):
        self.db.execute("PRAGMA query_only=ON")
        data = report.audit(self.db, limit=1)
        rows = {(r["metric"], r["group"]): r for r in data["rows"]}
        eye = rows["batting_eye", "cohort"]
        self.assertEqual(eye["band"], 2026)
        self.assertEqual(eye["initial"], 0)
        self.assertAlmostEqual(eye["since_entry"], .4)
        self.assertAlmostEqual(eye["learned"], .5)
        self.assertAlmostEqual(eye["residual"], -.1)
        self.assertEqual(rows["control", "retirement"]["mean"], 1)
        self.assertEqual(rows["control", "incoming"]["replacement_gap"], -1)
        self.assertEqual(rows["control", "incoming"]["potential_n"], 0)
        self.assertEqual(rows["control", "all"]["n"], 1)
        self.assertEqual(rows["control", "all"]["turnover_effect"], -1)
        self.assertAlmostEqual(rows["batting_eye", "all"]["incumbent_effect"], .4)
        self.assertAlmostEqual(rows["batting_eye", "all"]["turnover_effect"], 0)
        self.assertEqual(rows["swing_timing", "core"]["split_n"], 0)
        self.assertNotIn("/*REPORT*/", report.html(data))
        stream = io.StringIO()
        report.write_csv(data, stream)
        self.assertEqual(len(list(csv.DictReader(io.StringIO(stream.getvalue())))), len(rows))

    def test_legacy_and_missing(self):
        self.db.execute("DROP TABLE player_learning_history")
        self.db.execute("DELETE FROM player_ability_history WHERE attribute='batter_info.bat_control'")
        data = report.audit(self.db)
        self.assertTrue(data["warnings"])
        eye = next(r for r in data["rows"] if r["year"] == 2027 and r["metric"] == "batting_eye" and r["group"] == "all")
        self.assertEqual(eye["weighted_change"], .4)
        self.assertEqual(eye["usage_effect"], 0)
        rows = {(r["year"], r["metric"]): r for r in data["rows"] if r["group"] == "all"}
        self.assertEqual(rows[2026, "swing_timing"]["reconstructed"], 1)
        self.assertIsNone(rows[2027, "swing_timing"]["potential"])
        self.assertEqual(rows[2027, "batting_eye"]["paired_change"], .4)
        self.assertIsNone(rows[2027, "batting_eye"]["learned"])
        self.assertEqual(rows[2027, "bat_control"]["initial_n"], 0)
