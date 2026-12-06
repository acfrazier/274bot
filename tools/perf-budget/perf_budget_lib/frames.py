"""F frame-oracle scoring: delivered images, camera stimulus, and refresh bands."""

from __future__ import annotations

import re
import statistics
from typing import Any

from .constants import F_OBSERVATION_SCHEMA, NS
from .errors import InvalidEvidence, InvalidRefresh
from .fields import _array, _boolean, _fields, _integer, _mapping, _number, _string


def _image(raw: Any, presented: int, label: str) -> dict[str, Any]:
    image = _mapping(raw, label)
    _fields(image, {"account", "sequence", "produced_ns", "camera_sequence", "yaw",
                    "pitch", "player_position", "content_witness"}, label)
    _string(image["account"], f"{label}.account")
    _integer(image["sequence"], f"{label}.sequence", minimum=1)
    if _integer(image["produced_ns"], f"{label}.produced_ns") > presented:
        raise InvalidEvidence("delivered image was produced after presentation")
    _integer(image["camera_sequence"], f"{label}.camera_sequence")
    if _integer(image["yaw"], f"{label}.yaw") > 2047:
        raise InvalidEvidence("image yaw is outside 0..2047")
    _integer(image["pitch"], f"{label}.pitch")
    position = _array(image["player_position"], f"{label}.player_position")
    if len(position) != 3:
        raise InvalidEvidence("player_position must contain x, z, level")
    for coordinate in position:
        _integer(coordinate, "player position coordinate")
    if re.fullmatch(r"[0-9a-f]{64}", _string(image["content_witness"], "content witness")) is None:
        raise InvalidEvidence("rendered-content witness must be a SHA-256 digest")
    return image


def _frame_manifest(root: dict[str, Any]) -> None:
    manifest = _mapping(root["manifest"], "F.manifest")
    _fields(manifest, {"geometry", "scale", "backend", "display_id", "layout_id",
                       "render_policy", "visible", "occluded", "production_source",
                       "presentation_source", "camera_source", "witness_method",
                       "witness_region"}, "F.manifest")
    for field in ("backend", "display_id", "layout_id", "render_policy", "production_source",
                  "presentation_source", "camera_source"):
        _string(manifest[field], f"F.manifest.{field}")
    if (not _boolean(manifest["visible"], "visible")
            or _boolean(manifest["occluded"], "occluded")):
        raise InvalidEvidence("F requires a visible unoccluded window")
    if _number(manifest["scale"], "scale") <= 0:
        raise InvalidEvidence("window scale must be positive")
    geometry = _array(manifest["geometry"], "geometry")
    if len(geometry) != 2:
        raise InvalidEvidence("geometry must contain width and height")
    for dimension in geometry:
        _integer(dimension, "window dimension", minimum=1)
    region = _array(manifest["witness_region"], "witness_region")
    if manifest["witness_method"] != "rendered-pixel-sha256" or len(region) != 4:
        raise InvalidEvidence("F needs a bounded rendered-pixel SHA-256 witness")
    for coordinate in region:
        _integer(coordinate, "witness region coordinate")
    if (region[2] == 0 or region[3] == 0
            or region[0] + region[2] > geometry[0] or region[1] + region[3] > geometry[1]):
        raise InvalidEvidence("rendered witness region is empty or outside the fixed geometry")


def _frame_window(root: dict[str, Any]) -> tuple[int, int]:
    if root["schema"] != F_OBSERVATION_SCHEMA or root["lane"] not in {"F-selected", "F-rotating"}:
        raise InvalidEvidence("unsupported F schema or lane")
    if _integer(root["n"], "F.n") != 10:
        raise InvalidEvidence("F requires N=10, independent of rendered capacity")
    clock = _string(root["clock_id"], "F.clock_id")
    if any(root[field] != clock for field in
           ("production_clock_id", "camera_clock_id", "presentation_clock_id")):
        raise InvalidEvidence("F production, acceptance and presentation clocks differ")
    start = _integer(root["window_start_ns"], "F.window_start_ns")
    end = _integer(root["window_end_ns"], "F.window_end_ns")
    if end - start not in {30 * NS, 60 * NS}:
        raise InvalidEvidence("F observation must contain 30 or 60 fixed one-second bins")
    if start - _integer(root["warmup_started_ns"], "warmup_started_ns") < 10 * NS:
        raise InvalidEvidence("F lacks ten seconds of warmup")
    return start, end


def _frame_accounts(root: dict[str, Any], failures: list[str]) -> set[str]:
    accounts: set[str] = set()
    for raw_bot in _array(root["bots"], "F.bots"):
        bot = _mapping(raw_bot, "F bot")
        _fields(bot, {"account", "ready"}, "F bot")
        account = _string(bot["account"], "F bot account")
        if account in accounts:
            raise InvalidEvidence("duplicate F account")
        accounts.add(account)
        if not _boolean(bot["ready"], "F bot ready"):
            failures.append(f"{account} is not ready")
    return accounts


def _pre_window_latest(root: dict[str, Any], start: int, targets: set[str]) -> dict[str, dict[str, Any]]:
    latest: dict[str, dict[str, Any]] = {}
    for raw in _array(root["pre_window_deliveries"], "F.pre_window_deliveries"):
        row = _mapping(raw, "pre-window delivery")
        _fields(row, {"presented_ns", "image"}, "pre-window delivery")
        time = _integer(row["presented_ns"], "pre-window presented_ns")
        image = _image(row["image"], time, "pre-window image")
        if time >= start or image["account"] not in targets or image["account"] in latest:
            raise InvalidEvidence("F requires exactly the last pre-window delivery per target bot")
        latest[image["account"]] = image
    if latest.keys() != targets:
        raise InvalidEvidence("F is missing retained pre-window delivery history")
    return latest


def _camera_change(raw: Any, targets: set[str], start: int, end: int) -> tuple[str, dict[str, Any]]:
    change = _mapping(raw, "camera change")
    _fields(change, {"account", "requested_ns", "accepted_ns", "sequence", "old_yaw",
                     "new_yaw", "old_pitch", "new_pitch", "old_player_position",
                     "new_player_position"}, "camera change")
    account = _string(change["account"], "camera account")
    if account not in targets:
        raise InvalidEvidence("camera stimulus names a bot outside its lane")
    requested = _integer(change["requested_ns"], "camera.requested_ns")
    accepted = _integer(change["accepted_ns"], "camera.accepted_ns")
    if not start <= requested <= accepted < end:
        raise InvalidEvidence("camera acceptance is outside the observation or before request")
    _integer(change["sequence"], "camera.sequence", minimum=1)
    for field in ("old_yaw", "new_yaw", "old_pitch", "new_pitch"):
        _integer(change[field], f"camera.{field}")
    if max(change["old_yaw"], change["new_yaw"]) > 2047:
        raise InvalidEvidence("camera yaw is outside 0..2047")
    for field in ("old_player_position", "new_player_position"):
        position = _array(change[field], f"camera.{field}")
        if len(position) != 3:
            raise InvalidEvidence("camera position must contain x, z, level")
        for coordinate in position:
            _integer(coordinate, "camera position coordinate")
    return account, change


def _camera_changes(root: dict[str, Any], targets: set[str], start: int,
                    end: int) -> dict[str, list[dict[str, Any]]]:
    changes: dict[str, list[dict[str, Any]]] = {account: [] for account in targets}
    for raw in _array(root["camera_changes"], "F.camera_changes"):
        account, change = _camera_change(raw, targets, start, end)
        changes[account].append(change)
    return changes


def _camera_schedule(
    account: str, events: list[dict[str, Any]], initial: dict[str, Any],
    start: int, end: int, failures: list[str],
) -> None:
    expected_times = list(range(start + 5 * NS, end, 5 * NS))
    if [event["requested_ns"] for event in events] != expected_times:
        failures.append(f"{account} camera stimulus schedule is incomplete or out of order")
    previous = initial[account]
    previous_accepted = start - 1
    for index, event in enumerate(events):
        delta = 512 if index % 2 == 0 else -512
        if (event["sequence"] != previous["camera_sequence"] + 1
                or event["accepted_ns"] <= previous_accepted
                or event["old_yaw"] != previous["yaw"]
                or (event["new_yaw"] - event["old_yaw"]) % 2048 != delta % 2048
                or event["new_pitch"] != event["old_pitch"]
                or event["new_player_position"] != event["old_player_position"]):
            failures.append(f"{account} camera stimulus is not the scheduled 512-unit yaw-only turn")
        previous = {"camera_sequence": event["sequence"], "yaw": event["new_yaw"]}
        previous_accepted = event["accepted_ns"]


class _FrameDelivery:
    """Mutable state for the delivered-image presentation walk."""

    def __init__(
        self, root: dict[str, Any], start: int, end: int, selected: bool,
        targets: set[str], age_limit: int, initial: dict[str, dict[str, Any]],
        changes: dict[str, list[dict[str, Any]]], failures: list[str],
    ) -> None:
        self.root = root
        self.start = start
        self.end = end
        self.selected = selected
        self.targets = targets
        self.age_limit = age_limit
        self.initial = initial
        self.changes = changes
        self.failures = failures
        self.bin_count = (end - start) // NS
        self.fresh_bins = {account: [0] * self.bin_count for account in sorted(targets)}
        self.presentation_bins = [0] * self.bin_count
        self.latest: dict[str, dict[str, Any]] = dict(initial)
        self.pending = {account: 0 for account in targets}
        self.witnesses: dict[tuple[str, int], str] = {}
        self.witnessed: set[tuple[str, int]] = set()
        self.max_age = 0

    def check_age(self, time: int) -> None:
        self.max_age = max(self.max_age,
                           *(time - image["produced_ns"] for image in self.latest.values()))

    def _accept_camera_stimuli(self, time: int) -> None:
        for account, events in self.changes.items():
            while self.pending[account] < len(events) and events[self.pending[account]]["accepted_ns"] <= time:
                event = events[self.pending[account]]
                self.witnesses[(account, event["sequence"])] = self.latest[account]["content_witness"]
                self.pending[account] += 1

    def _deliver_image(self, raw_image: Any, time: int) -> None:
        image = _image(raw_image, time, "delivered image")
        account = image["account"]
        if account not in self.targets or account in self._seen:
            raise InvalidEvidence("presentation has duplicate or out-of-lane source provenance")
        self._seen.add(account)
        self._compare_sequence(account, image, time)
        self._check_camera_state(account, image, time)
        self.latest[account] = image

    def _compare_sequence(self, account: str, image: dict[str, Any], time: int) -> None:
        old = self.latest[account]
        if image["sequence"] < old["sequence"] or image["produced_ns"] < old["produced_ns"]:
            self.failures.append(f"{account} repeated an old texture sequence")
            return
        if image["sequence"] == old["sequence"]:
            if image != old:
                raise InvalidEvidence("one source image sequence has inconsistent provenance")
            return
        if image["produced_ns"] <= old["produced_ns"]:
            self.failures.append(f"{account} fresh sequence has no new client production")
            return
        self.fresh_bins[account][self._bin_index(time)] += 1

    def _bin_index(self, time: int) -> int:
        return (time - self.start) // NS

    def _check_camera_state(self, account: str, image: dict[str, Any], time: int) -> None:
        camera = image["camera_sequence"]
        if camera == self.initial[account]["camera_sequence"]:
            return
        event = next((event for event in self.changes[account]
                      if event["sequence"] == camera), None)
        if event is None or event["accepted_ns"] > image["produced_ns"]:
            raise InvalidEvidence("image camera sequence lacks prior client acceptance")
        if image["yaw"] != event["new_yaw"] or image["pitch"] != event["new_pitch"]:
            self.failures.append(f"{account} delivered camera state does not match acceptance")
        elif (time - event["accepted_ns"] <= self.age_limit
              and image["content_witness"] != self.witnesses.get((account, camera))):
            self.witnessed.add((account, camera))

    def _presentation(self, raw: Any) -> None:
        self._seen: set[str] = set()
        presentation = _mapping(raw, "presentation")
        _fields(presentation, {"presented_ns", "images"}, "presentation")
        time = _integer(presentation["presented_ns"], "presentation.presented_ns")
        if not self._previous_time < time < self.end or time < self.start:
            raise InvalidEvidence("presentations are unordered or outside the half-open window")
        self._previous_time = time
        self.check_age(time)  # The old delivered image ages linearly until replacement.
        self._accept_camera_stimuli(time)
        self.presentation_bins[self._bin_index(time)] += 1
        for raw_image in _array(presentation["images"], "presentation.images"):
            self._deliver_image(raw_image, time)
        self.check_age(time)

    def walk(self) -> None:
        self.check_age(self.start)
        self._previous_time = self.start - 1
        for raw in _array(self.root["presentations"], "F.presentations"):
            self._presentation(raw)
        self.check_age(self.end)

    def cadence_failures(self) -> None:
        if self.max_age > self.age_limit:
            self.failures.append(f"delivered image age {self.max_age} ns exceeds {self.age_limit} ns")
        minimum = 20 if self.selected else 2
        for account, bins in self.fresh_bins.items():
            if any(count < minimum for count in bins):
                self.failures.append(f"{account} fresh image cadence falls below {minimum} in a fixed bin")
            for event in self.changes[account]:
                if (account, event["sequence"]) not in self.witnessed:
                    self.failures.append(
                        f"{account} camera sequence {event['sequence']} lacks a timely rendered-content witness")
        if not self.selected and any(count < 20 for count in self.presentation_bins):
            self.failures.append("panel presentation cadence falls below 20 in a fixed bin")


def _validate_refresh_band(refresh: dict[str, Any], lane: dict[str, Any]) -> None:
    if refresh["clock_id"] != lane.get("clock_id"):
        raise InvalidEvidence("display presentation clock does not match F")
    for field in ("mode_query_source", "presentation_source"):
        _string(refresh[field], f"refresh.{field}")
    for field in ("median_presentation_interval_ns", "mode_query_interval_ns"):
        value = (_number(refresh[field], f"refresh.{field}") if field == "median_presentation_interval_ns"
                 else _integer(refresh[field], f"refresh.{field}"))
        if not 16_600_000 <= value <= 16_800_000:
            raise InvalidEvidence(f"refresh.{field} is outside [16600000, 16800000] ns")


def _validate_refresh_span(lane: dict[str, Any], refresh: dict[str, Any]) -> None:
    times = _array(refresh["presentation_timestamps_ns"], "refresh.presentation_timestamps_ns")
    for time in times:
        _integer(time, "display presentation timestamp")
    start = _integer(lane.get("window_start_ns"), "F.window_start_ns")
    end = _integer(lane.get("window_end_ns"), "F.window_end_ns", minimum=1)
    if (len(times) < 2 or any(b <= a for a, b in zip(times, times[1:]))
            or times[0] > start or times[-1] < end):
        raise InvalidEvidence("display presentation timestamps do not cover the observation")
    median = statistics.median(b - a for a, b in zip(times, times[1:]))
    if median != refresh["median_presentation_interval_ns"]:
        raise InvalidEvidence("declared refresh median differs from display presentation intervals")


def _validate_refresh(lane: dict[str, Any]) -> None:
    try:
        refresh = _mapping(lane.get("refresh"), "refresh")
        _fields(refresh, {"clock_id", "median_presentation_interval_ns", "mode_query_interval_ns",
                          "mode_query_source", "presentation_source", "presentation_timestamps_ns"}, "refresh")
        _validate_refresh_band(refresh, lane)
        _validate_refresh_span(lane, refresh)
    except InvalidEvidence as exc:
        raise InvalidRefresh(str(exc)) from exc


def _score_frame_root(observation: Any) -> dict[str, Any]:
    failures: list[str] = []
    root = _mapping(observation, "F")
    _fields(root, {"schema", "lane", "n", "clock_id", "production_clock_id",
                   "camera_clock_id", "presentation_clock_id", "window_start_ns",
                   "window_end_ns", "warmup_started_ns", "bots", "selected_account",
                   "manifest", "pre_window_deliveries", "presentations", "camera_changes"}, "F")
    start, end = _frame_window(root)
    _frame_manifest(root)
    accounts = _frame_accounts(root, failures)
    if len(accounts) != 10 or root["selected_account"] not in accounts:
        raise InvalidEvidence("F must identify all ten bots and the fixed selected account")
    selected = root["lane"] == "F-selected"
    targets = {root["selected_account"]} if selected else accounts
    age_limit = 100_000_000 if selected else NS
    latest = _pre_window_latest(root, start, targets)
    initial = latest.copy()
    changes = _camera_changes(root, targets, start, end)
    for account, events in changes.items():
        _camera_schedule(account, events, initial, start, end, failures)
    delivery = _FrameDelivery(root, start, end, selected, targets, age_limit,
                              initial, changes, failures)
    delivery.walk()
    delivery.cadence_failures()
    return {"lane": root["lane"], "status": "FAIL" if failures else "PASS",
            "failures": failures, "max_image_age_ns": delivery.max_age,
            "fresh_image_bins": delivery.fresh_bins,
            "presentation_bins": delivery.presentation_bins}


def score_frame_oracle(observation: Any) -> dict[str, Any]:
    """Score delivered source images, never callback or requested-frame counters."""
    try:
        return _score_frame_root(observation)
    except InvalidEvidence as exc:
        return {"lane": observation.get("lane") if isinstance(observation, dict) else None,
                "status": "INVALID", "failures": [], "invalid_reasons": [str(exc)]}


def _callback_cost(lane: dict[str, Any]) -> tuple[int, list[str]]:
    callbacks = _mapping(lane.get("callbacks"), "callbacks")
    _fields(callbacks, {"all_callback_ms", "presenting_callback_ms",
                        "nonpresenting_callback_count", "callback_gap_max_ns"}, "callbacks")
    histograms = []
    for field in ("all_callback_ms", "presenting_callback_ms"):
        histogram = _array(callbacks[field], f"callbacks.{field}")
        if len(histogram) != 251:
            raise InvalidEvidence("callback histograms require all 251 ceiling buckets")
        for count in histogram:
            _integer(count, "callback bucket count")
        histograms.append(histogram)
    all_ms, presenting = histograms
    count = sum(presenting)
    nonpresenting = _integer(callbacks["nonpresenting_callback_count"], "nonpresenting_callback_count")
    max_gap = _integer(callbacks["callback_gap_max_ns"], "callback_gap_max_ns")
    if (not count or count != len(lane["presentations"])
            or sum(all_ms) != count + nonpresenting):
        raise InvalidEvidence("missing presenting samples or inconsistent callback/presentation counts")
    cumulative = 0
    target = (95 * count + 99) // 100
    p95 = 250
    for bucket, frequency in enumerate(presenting):
        cumulative += frequency
        if cumulative >= target:
            p95 = bucket
            break
    violations = []
    if all_ms[250]:
        violations.append(f"{lane['lane']} has bucket-250 observations across all callbacks")
    if max_gap >= 5 * NS:
        violations.append(f"{lane['lane']} callback gap reached five seconds")
    return p95, violations


def _headed_lane_windows(lane: dict[str, Any], repeat: dict[str, Any], budget_id: str) -> None:
    seconds = 30 if budget_id == "B-FRAME" else 60
    if (lane["window_end_ns"] - lane["window_start_ns"] != seconds * NS
            or lane["window_start_ns"] < repeat["started_monotonic_ns"]
            or lane["window_end_ns"] > repeat["finished_monotonic_ns"]):
        raise InvalidEvidence("F window does not match the required timed phase")
    headed = repeat["identity"]["headed"]
    if any(lane["manifest"][key] != headed[key] for key in ("display_id", "backend")):
        raise InvalidEvidence("F display/backend differs from the reference")
    census = repeat["identity"]["engine"]["account_census"]["samples"][0]["accounts"]
    if {bot["account"] for bot in lane["bots"]} != set(census):
        raise InvalidEvidence("F bots differ from the measured engine accounts")


def _headed_work_alignment(lane: dict[str, Any], repeat: dict[str, Any]) -> None:
    work = _mapping(repeat.get("work"), "work")
    _fields(work, {"window_start_ns", "window_end_ns", "clock_id"}, "headed W")
    if (work["window_start_ns"] != repeat["started_monotonic_ns"]
            or work["window_end_ns"] != repeat["finished_monotonic_ns"]
            or lane["window_start_ns"] != work["window_start_ns"]
            or lane["window_end_ns"] != work["window_end_ns"]
            or work["clock_id"] != lane["clock_id"]):
        raise InvalidEvidence("W and F-selected must cover the same resource interval and clock")


def _headed_frames(repeat: dict[str, Any], budget_id: str) -> tuple[list[dict[str, Any]], int | None, list[str]]:
    lanes = _array(repeat.get("frame_lanes"), "frame_lanes")
    expected = ["F-selected", "F-rotating"] if budget_id == "B-FRAME" else ["F-selected"]
    if any(not isinstance(lane, dict) for lane in lanes) or [lane.get("lane") for lane in lanes] != expected:
        raise InvalidEvidence(f"{budget_id} requires exactly {expected}")
    for lane in lanes:
        _validate_refresh(lane)
    results, costs, guards = [], [], []
    for lane in lanes:
        result = score_frame_oracle(lane)
        results.append(result)
        if result["status"] == "INVALID":
            continue
        if budget_id == "B-FRAME":
            cost, violations = _callback_cost(lane)
            costs.append(cost)
            guards.extend(violations)
            count = sum(lane["callbacks"]["presenting_callback_ms"])
            skipped = lane["callbacks"]["nonpresenting_callback_count"]
            result["callbacks"] = {
                "presenting_callback_ms_p95": cost,
                "presenting_callback_count": count,
                "nonpresenting_callback_count": skipped,
                "nonpresenting_callbacks_per_observation_second": skipped * NS / (
                    lane["window_end_ns"] - lane["window_start_ns"]),
            }
        _headed_lane_windows(lane, repeat, budget_id)
        if budget_id == "B-CPU-HEADED":
            _headed_work_alignment(lane, repeat)
    cost = max(costs) if len(costs) == len(lanes) else None
    return results, cost, guards