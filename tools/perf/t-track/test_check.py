import unittest

from check import compare, measure_clock_quantum, summarize, CLASSES, DIAGNOSTIC_CLASSES, GATING_CLASSES


def run(p99, maximum, name="seat/owned-batch"):
    return {name: {"p99_ns": p99, "max_ns": maximum}}


def service_run(p99, maximum, name):
    return {name: {"p99_ns": p99, "max_ns": maximum}}


class PartitionTests(unittest.TestCase):
    def test_partition_covers_all_classes_disjointly(self):
        self.assertEqual(GATING_CLASSES | DIAGNOSTIC_CLASSES, CLASSES)
        self.assertTrue(GATING_CLASSES.isdisjoint(DIAGNOSTIC_CLASSES))
        self.assertEqual(DIAGNOSTIC_CLASSES, {"work-service/admit-complete-release", "work-service/contended-capacity"})
        self.assertEqual(len(GATING_CLASSES), 9)


class GateTests(unittest.TestCase):
    def test_measured_upper_edges_and_candidate_medians(self):
        baseline = [run(10, 20), run(12, 24), run(11, 22)]
        result = compare(baseline, [run(12, 24), run(11, 23), run(999, 999)], clock_quantum_ns=1)
        classes = result["classes"]["seat/owned-batch"]
        self.assertEqual(result["verdict"], "pass")
        self.assertEqual(result["gating_failures"], [])
        self.assertEqual(classes["p99_spread_ns"], 2)
        self.assertEqual(classes["p99_allowance_ns"], 2)
        self.assertEqual(classes["p99_band_ns"], 14)
        self.assertEqual(classes["max_band_ns"], 24)
        self.assertEqual(classes["gating"], True)
        self.assertEqual(classes["verdict"], "pass")

    def test_p99_medians_fail_the_gate(self):
        baseline = [run(10, 20)] * 3
        for candidate in (run(12, 20), run(1000, 1000)):
            with self.subTest(candidate=candidate):
                result = compare(baseline, [candidate] * 3, clock_quantum_ns=1)
                self.assertEqual(result["verdict"], "fail")
                self.assertEqual(result["gating_failures"], ["seat/owned-batch"])
                self.assertEqual(result["classes"]["seat/owned-batch"]["verdict"], "fail")

    def test_max_spike_alone_does_not_fail_the_gate(self):
        baseline = [run(1030, 2000)] * 3
        candidate = [run(1030, 9000)] * 3
        result = compare(baseline, candidate, clock_quantum_ns=10)
        classes = result["classes"]["seat/owned-batch"]
        self.assertEqual(classes["max_band_ns"], 2000)
        self.assertEqual(classes["max_candidate_median_ns"], 9000)
        self.assertEqual(classes["max_within_band"], False)
        self.assertEqual(classes["p99_within_band"], True)
        self.assertEqual(result["verdict"], "pass")
        self.assertEqual(result["gating_failures"], [])

    def test_incomplete_load_cannot_pass(self):
        with self.assertRaises(ValueError):
            compare([run(10, 20)] * 3, [run(10, 20), {}, run(10, 20)])
        with self.assertRaises(ValueError):
            compare([run(10, 20)] * 2, [run(10, 20)] * 3)

    def test_wrong_round_count_and_invalid_quantum_raise(self):
        baseline = [run(10, 20)] * 3
        candidate = [run(10, 20)] * 3
        with self.assertRaises(ValueError):
            compare(baseline, candidate[:2])
        with self.assertRaises(ValueError):
            compare(baseline, candidate, clock_quantum_ns=0)
        with self.assertRaises(ValueError):
            compare(baseline, candidate, clock_quantum_ns=-1)
        with self.assertRaises(ValueError):
            compare(baseline, candidate, clock_quantum_ns=2.5)
        with self.assertRaises(ValueError):
            compare(baseline, candidate, clock_quantum_ns=True)

    def test_nearest_rank_p99_and_uncensored_max(self):
        summary = summarize(list(range(1, 101)))
        self.assertEqual(summary, {"p99_ns": 99, "max_ns": 100})


class AllowanceTests(unittest.TestCase):
    def test_zero_spread_baseline_passes_one_tick_and_fails_two_ticks(self):
        # Measured timer resolution is 10 ns: one tick of candidate jitter
        # must pass, two ticks must fail.
        baseline = [run(1030, 2000)] * 3
        passing = compare(baseline, [run(1040, 2000)] * 3, clock_quantum_ns=10)
        self.assertEqual(passing["verdict"], "pass")
        self.assertEqual(passing["gating_failures"], [])
        classes = passing["classes"]["seat/owned-batch"]
        self.assertEqual(classes["p99_spread_ns"], 0)
        self.assertEqual(classes["p99_allowance_ns"], 10)
        self.assertEqual(classes["p99_band_ns"], 1040)
        failing = compare(baseline, [run(1050, 2000)] * 3, clock_quantum_ns=10)
        self.assertEqual(failing["verdict"], "fail")
        self.assertEqual(failing["gating_failures"], ["seat/owned-batch"])

    def test_nonzero_spread_baseline_uses_spread_not_quantum(self):
        baseline = [run(1000, 2000), run(1050, 2000), run(1020, 2000)]
        passing = compare(baseline, [run(1100, 2000)] * 3, clock_quantum_ns=10)
        classes = passing["classes"]["seat/owned-batch"]
        self.assertEqual(classes["p99_spread_ns"], 50)
        self.assertEqual(classes["p99_allowance_ns"], 50)
        self.assertEqual(classes["p99_band_ns"], 1100)
        self.assertEqual(passing["verdict"], "pass")
        failing = compare(baseline, [run(1101, 2000)] * 3, clock_quantum_ns=10)
        self.assertEqual(failing["verdict"], "fail")
        self.assertEqual(failing["gating_failures"], ["seat/owned-batch"])

    def test_quantized_handles_saturated_one_tick_candidate_passes(self):
        # Retained baseline-batched admission/handles-saturated: 997 of 1,000 samples on a 10 ns lattice.
        baseline = [run(1030, 2980, "admission/handles-saturated") for _ in range(3)]
        candidate = [run(1040, 2980, "admission/handles-saturated") for _ in range(3)]
        result = compare(baseline, candidate, clock_quantum_ns=10)
        self.assertEqual(result["verdict"], "pass")
        self.assertEqual(result["gating_failures"], [])
        self.assertEqual(result["classes"]["admission/handles-saturated"]["p99_band_ns"], 1040)

    def test_seeded_slot_mixed_dispatch_fails(self):
        # Retained seeded candidate: slot/mixed-dispatch at
        # 5.09 ms against the ~94.2 µs baseline band is a real regression.
        baseline = [run(v, 94230, "slot/mixed-dispatch") for v in (93710, 94230, 93130)]
        candidate = [run(5090963, 5090963, "slot/mixed-dispatch") for _ in range(3)]
        result = compare(baseline, candidate, clock_quantum_ns=10)
        self.assertEqual(result["verdict"], "fail")
        self.assertEqual(result["gating_failures"], ["slot/mixed-dispatch"])
        self.assertEqual(result["classes"]["slot/mixed-dispatch"]["p99_band_ns"], 95330)


class DiagnosticClassTests(unittest.TestCase):
    def test_diagnostic_cross_thread_classes_do_not_gate(self):
        for name in ("work-service/admit-complete-release", "work-service/contended-capacity"):
            with self.subTest(name=name):
                baseline = [service_run(1000, 2000, name)] * 3
                candidate = [service_run(5000, 2000, name)] * 3
                result = compare(baseline, candidate, clock_quantum_ns=10)
                classes = result["classes"][name]
                self.assertEqual(classes["gating"], False)
                self.assertEqual(classes["verdict"], "diagnostic")
                self.assertEqual(classes["p99_within_band"], False)
                self.assertEqual(result["verdict"], "pass")
                self.assertEqual(result["gating_failures"], [])

    def test_diagnostic_classes_do_not_hide_gating_failures(self):
        diagnosis_baseline = {"seat/owned-batch": {"p99_ns": 1030, "max_ns": 2000},
                              "work-service/contended-capacity": {"p99_ns": 1000, "max_ns": 2000}}
        diagnosis_candidate = {"seat/owned-batch": {"p99_ns": 5000, "max_ns": 2000},
                               "work-service/contended-capacity": {"p99_ns": 5000, "max_ns": 2000}}
        baseline = [dict(diagnosis_baseline) for _ in range(3)]
        candidate = [dict(diagnosis_candidate) for _ in range(3)]
        result = compare(baseline, candidate, clock_quantum_ns=10)
        self.assertEqual(result["verdict"], "fail")
        self.assertEqual(result["gating_failures"], ["seat/owned-batch"])
        self.assertEqual(result["classes"]["work-service/contended-capacity"]["gating"], False)
        self.assertEqual(result["classes"]["work-service/contended-capacity"]["verdict"], "diagnostic")


class QuantumTests(unittest.TestCase):
    def test_lattice_with_rounding_pairs_yields_tick(self):
        # 10 ns lattice with occasional 1 ns sub-tick residue (values ending
        # in 0 and 9): the quantum must be the lattice tick, not the 1 ns gap.
        samples = (
            [1030] * 700 + [1020] * 282 + [1010] * 11 + [1029] * 3
            + [1060, 1070, 1550, 2980]
        )
        self.assertEqual(measure_clock_quantum([samples]), 10)
        self.assertEqual(measure_clock_quantum([[100, 110, 120, 130]]), 10)
        self.assertEqual(measure_clock_quantum([[515, 517, 519], [0]]), 2)

    def test_fractional_ns_ticks_use_upper_tick(self):
        # 24 MHz counter: adjacent ticks alternate 41 and 42 ns, roughly 2:1,
        # so the mode step (41) becomes 42 with multiple 42 ticks present.
        self.assertEqual(measure_clock_quantum([[0, 41, 82, 123, 165]]), 42)

    def test_genuine_consecutive_samples_yield_one_ns(self):
        # Three consecutive integers mean real 1 ns resolution, not rounding.
        self.assertEqual(measure_clock_quantum([[0, 1, 2, 10, 20]]), 1)

    def test_identical_samples_fall_back_to_one(self):
        self.assertEqual(measure_clock_quantum([[1030, 1030, 1030]]), 1)
        self.assertEqual(measure_clock_quantum([[42, 42], [42, 42, 42]]), 1)

    def test_empty_or_invalid_inputs_raise(self):
        with self.assertRaises(ValueError):
            measure_clock_quantum([])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[]])
        with self.assertRaises(ValueError):
            measure_clock_quantum([1030, 1040])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[1030, "x"]])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[1030, -1]])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[1030, 41.5]])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[1030, True]])
        with self.assertRaises(ValueError):
            measure_clock_quantum([[True, 1030]])

    def test_balanced_residue_pairs_collapse_to_higher_count(self):
        # Two dominant lattice values plus an isolated sub-tick residue that
        # is outnumbered by the lattice majority: the residue collapses away.
        samples = [1000] * 90 + [1010] * 8 + [1009] * 2
        self.assertEqual(measure_clock_quantum([samples]), 10)
        # An isolated sub-tick residue outnumbered one lattice value on either
        # side is absorbed into the collapsed (higher-count) member.
        samples = [1000] * 5 + [1001] * 4 + [1010] * 90
        self.assertEqual(measure_clock_quantum([samples]), 10)


if __name__ == "__main__":
    unittest.main()
