"""Verdict-sink reader tests for the live-cell runner."""
from __future__ import annotations

import hashlib
import json
import tempfile
import unittest
from pathlib import Path

import live_map
import run_cells


class UpstreamVerdictTests(unittest.TestCase):
    def upstream_sink_fixture(self):
        case = live_map.UpstreamCase(
            id="gather-one",
            path="e2e/gather-one-live.ts",
            family="gather",
            capabilities=("inventory",),
            deadline_seconds=60,
            gate_class="gating",
            eligibility="adopted",
            reason="",
            family_paths=("crates/script-js/src/compat/gather/**",),
        )
        manifest = live_map.UpstreamManifest(
            pin="a" * 40,
            abi_pin="b" * 40,
            cases=(case,),
        )
        host_commit = "c" * 40
        payload = {
            "pin": manifest.pin,
            "abi_pin": manifest.abi_pin,
            "host_commit": host_commit,
            "results": [
                {
                    "id": case.id,
                    "path": case.path,
                    "family": case.family,
                    "capabilities": list(case.capabilities),
                    "deadline_seconds": case.deadline_seconds,
                    "gate_class": case.gate_class,
                    "family_paths": list(case.family_paths),
                    "eligibility": case.eligibility,
                    "eligibility_reason": case.reason,
                    "verdict": "PASS",
                    "reason": "",
                    "seconds": 1.25,
                    "sha256": hashlib.sha256(b"source").hexdigest(),
                }
            ],
        }
        return manifest, (case,), host_commit, payload

    def write_upstream_archive(self, parent: Path) -> Path:
        archive = parent / "upstream"
        source = archive / "e2e" / "gather-one-live.ts"
        source.parent.mkdir(parents=True)
        source.write_bytes(b"source")
        return archive

    def _read_verdict(self, sink, manifest, cases, host_commit, archive):
        return run_cells.read_upstream_verdict(
            sink,
            manifest=manifest,
            cases=cases,
            host_commit=host_commit,
            upstream_archive=archive,
        )

    def _assert_payload_rejected(self, sink, manifest, cases, host_commit, archive, payload, pattern):
        sink.write_text(json.dumps(payload), encoding="utf-8")
        with self.assertRaisesRegex(live_map.MapError, pattern):
            self._read_verdict(sink, manifest, cases, host_commit, archive)

    def test_upstream_verdict_reads_and_checks_sink_fields(self) -> None:
        manifest, cases, host_commit, payload = self.upstream_sink_fixture()
        with tempfile.TemporaryDirectory(prefix="run-cells-verdict-") as temp:
            archive = self.write_upstream_archive(Path(temp))
            sink = Path(temp) / "verdict.json"
            sink.write_text(json.dumps(payload), encoding="utf-8")
            results = self._read_verdict(sink, manifest, cases, host_commit, archive)
        self.assertEqual(
            results,
            (run_cells.UpstreamCaseResult("gather-one", "PASS", "gating", "", 1.25, None),),
        )

    def test_upstream_verdict_preserves_runtime_reason(self) -> None:
        manifest, cases, host_commit, payload = self.upstream_sink_fixture()
        result = payload["results"][0]
        result["verdict"] = "FAIL"
        result["reason"] = "the observed value did not match"
        result["classification"] = "compat defect"
        with tempfile.TemporaryDirectory(prefix="run-cells-verdict-") as temp:
            archive = self.write_upstream_archive(Path(temp))
            sink = Path(temp) / "verdict.json"
            sink.write_text(json.dumps(payload), encoding="utf-8")
            results = self._read_verdict(sink, manifest, cases, host_commit, archive)
        self.assertEqual(results[0].reason, "the observed value did not match")
        self.assertEqual(results[0].classification, "compat defect")

    def test_upstream_verdict_fails_closed_on_sink_errors(self) -> None:
        manifest, cases, host_commit, payload = self.upstream_sink_fixture()
        with tempfile.TemporaryDirectory(prefix="run-cells-verdict-") as temp:
            archive = self.write_upstream_archive(Path(temp))
            sink = Path(temp) / "verdict.json"
            with self.assertRaisesRegex(live_map.MapError, "invalid upstream verdict sink"):
                self._read_verdict(sink, manifest, cases, host_commit, archive)
            sink.write_text("{", encoding="utf-8")
            with self.assertRaisesRegex(live_map.MapError, "invalid upstream verdict sink"):
                self._read_verdict(sink, manifest, cases, host_commit, archive)
            malformed = json.loads(json.dumps(payload))
            malformed["host_commit"] = "e" * 40
            self._assert_payload_rejected(
                sink, manifest, cases, host_commit, archive, malformed, "host_commit"
            )
            malformed = json.loads(json.dumps(payload))
            malformed["results"][0]["unexpected"] = True
            self._assert_payload_rejected(
                sink, manifest, cases, host_commit, archive, malformed, "unexpected result fields"
            )
            malformed = json.loads(json.dumps(payload))
            malformed["results"][0]["verdict"] = "FAIL"
            malformed["results"][0]["reason"] = "host returned the wrong value"
            self._assert_payload_rejected(
                sink, manifest, cases, host_commit, archive, malformed, "classification"
            )
            malformed = json.loads(json.dumps(payload))
            malformed["results"][0]["sha256"] = "e" * 64
            self._assert_payload_rejected(
                sink, manifest, cases, host_commit, archive, malformed, "source hash"
            )