"""Sample summarization and clock-quantum measurement for the A10 gate."""

import collections
import math


def summarize(samples):
    if not samples or any(type(value) is not int or value < 0 for value in samples):
        raise ValueError("expected nonempty, uncensored nanosecond samples")
    ordered = sorted(samples)
    return {"p99_ns": ordered[math.ceil(len(ordered) * 0.99) - 1], "max_ns": ordered[-1]}


def _validate_samples(samples):
    if not isinstance(samples, (list, tuple)) or not samples:
        raise ValueError("expected nonempty raw sample lists")
    for value in samples:
        if type(value) is not int or value < 0:
            raise ValueError("expected nonnegative integer nanosecond samples")


def _dominant_values(samples, counts):
    dom = sorted(v for v, count in counts.items() if count >= max(1, len(samples) // 100))
    if len(dom) < 2:
        dom = sorted(counts)
    return dom


def _adjacent_run_diffs(dom):
    return [later - earlier for earlier, later in zip(dom, dom[1:])]


def _collapse_adjacent(dom, counts):
    collapsed = []
    index = 0
    while index < len(dom):
        if index + 1 < len(dom) and dom[index + 1] - dom[index] == 1:
            winner = dom[index] if counts[dom[index]] > counts[dom[index + 1]] else dom[index + 1]
            collapsed.append(winner)
            index += 2
        else:
            collapsed.append(dom[index])
            index += 1
    return collapsed


def _quantum_list_diffs(samples):
    _validate_samples(samples)
    counts = collections.Counter(samples)
    dom = _dominant_values(samples, counts)
    if len(dom) < 2:
        return []
    dom_set = set(dom)
    if any(v + 1 in dom_set and v + 2 in dom_set for v in dom):
        return _adjacent_run_diffs(dom)
    return _adjacent_run_diffs(_collapse_adjacent(dom, counts))


def _mode_step(diffs):
    step_counts = collections.Counter(diffs)
    best_count = max(step_counts.values())
    mode_step = max(step for step, count in step_counts.items() if count == best_count)
    if step_counts.get(mode_step + 1, 0) * 4 >= best_count:
        return mode_step + 1
    return mode_step


def measure_clock_quantum(sample_lists):
    if not isinstance(sample_lists, (list, tuple)) or not sample_lists:
        raise ValueError("expected nonempty raw sample lists")
    diffs = []
    for samples in sample_lists:
        diffs.extend(_quantum_list_diffs(samples))
    if not diffs:
        return 1
    return _mode_step(diffs)