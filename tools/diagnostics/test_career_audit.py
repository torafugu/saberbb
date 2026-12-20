import unittest
from collections import Counter, defaultdict
from career_audit import rates, ranks, movement, correlation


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
