import unittest

from check import compare, summarize


def run(p99, maximum):
    return {"seat/owned-batch": {"p99_ns": p99, "max_ns": maximum}}


class GateTests(unittest.TestCase):
    def test_measured_upper_edges_and_candidate_medians(self):
        baseline = [run(10, 20), run(12, 24), run(11, 22)]
        result = compare(baseline, [run(12, 24), run(11, 23), run(999, 999)])
        self.assertEqual(result["verdict"], "pass")
        self.assertEqual(result["classes"]["seat/owned-batch"]["p99_band_ns"], 12)
        self.assertEqual(result["classes"]["seat/owned-batch"]["max_band_ns"], 24)

    def test_recurring_slow_path_fails_each_metric_independently(self):
        baseline = [run(10, 20)] * 3
        for candidate in (run(11, 20), run(10, 21), run(1000, 1000)):
            with self.subTest(candidate=candidate):
                result = compare(baseline, [candidate] * 3)
                self.assertEqual(result["verdict"], "fail")
                self.assertEqual(result["gating_failures"], ["seat/owned-batch"])

    def test_incomplete_load_cannot_pass(self):
        with self.assertRaises(ValueError):
            compare([run(10, 20)] * 3, [run(10, 20), {}, run(10, 20)])
        with self.assertRaises(ValueError):
            compare([run(10, 20)] * 2, [run(10, 20)] * 3)

    def test_nearest_rank_p99_and_uncensored_max(self):
        summary = summarize(list(range(1, 101)))
        self.assertEqual(summary, {"p99_ns": 99, "max_ns": 100})


if __name__ == "__main__":
    unittest.main()
