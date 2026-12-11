"""Offline controls for corpus integrity, benchmark accounting and CI failure paths."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import accuracy
import mutations
import pins
import run_corpus as runner

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ci"))
import determinism_digests as digests
import performance


class TemporaryTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)


class Snapshots(TemporaryTest):
    def test_pins_and_labels_are_complete_across_checkouts(self):
        rows, digest = pins.load_manifest()
        labels = json.loads(pins.MANIFEST.with_name("labels.json").read_bytes())
        self.assertEqual(labels["manifest_sha256"], digest)
        clone = self.root / "pins.toml"
        clone.write_bytes(pins.MANIFEST.read_text(encoding="utf8").replace("\n", "\r\n").encode())
        self.assertEqual(pins.load_manifest(clone), (rows, digest))
        self.assertTrue(set(mutations.HOSTS + mutations.BOARDS) <= {r["repository"] for r in rows})
        self.assertEqual(set(mutations.BLOCKS) | {"DFM-001", "DFM-005", "DFM-012"},
                         accuracy.CORE - {"THM-005"})
        for path, _ in mutations.BLOCKS.values():
            self.assertTrue(any((mutations.FIXTURES / path).parent.glob("*.kicad_*")))
        first = clone.read_text(encoding="utf8").split("[[project]]")[1]
        for body in (first, first + "[[project]]" + first, first.replace('license = "', 'license = "bad')):
            clone.write_text("schema = 1\n[[project]]" + body, encoding="utf8")
            with self.assertRaises(ValueError):
                pins.load_manifest(clone, full=body == first)

    def test_production_cases_are_bound_to_board_and_readme(self):
        rows, _ = pins.load_manifest()
        path = pins.MANIFEST.with_name("labels.json")
        evidence = accuracy.load_evidence(path, rows)
        self.assertEqual(len(evidence["production"]), 25)
        self.assertTrue(all(any(case["repository"] == name for case in evidence["cases"])
                            for name in evidence["production"]))
        labels = json.loads(path.read_bytes())
        review = json.loads(path.with_name("review_cohort.json").read_bytes())
        target = self.root / "labels.json"
        cohort = self.root / "review_cohort.json"
        cohort.write_text(json.dumps(review))
        name = next(iter(labels["production"]))
        proof = labels["production"][name]
        for field in ("revision", "entry", "sha256", "readme_sha256", "readme_line"):
            original = proof[field]
            proof[field] = 0 if field == "readme_line" else "incorrect"
            target.write_text(json.dumps(labels))
            with self.assertRaisesRegex(ValueError, "stale"):
                accuracy.load_evidence(target, rows)
            proof[field] = original

        target.write_text(json.dumps(labels))
        cases = next(iter(review["boards"][name].values()))
        cases[next(iter(cases))] = "invalid"
        cohort.write_text(json.dumps(review))
        with self.assertRaisesRegex(ValueError, "invalid production case"):
            accuracy.load_evidence(target, rows)
        del review["boards"][name]
        cohort.write_text(json.dumps(review))
        with self.assertRaisesRegex(ValueError, "inventory"):
            accuracy.load_evidence(target, rows)

    def test_apache_license_matches_published_text(self):
        # https://www.apache.org/licenses/LICENSE-2.0.txt
        license_file = pins.MANIFEST.parents[2] / "LICENSE"
        expected = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
        self.assertEqual(hashlib.sha256(license_file.read_bytes().replace(b"\r\n", b"\n")).hexdigest(), expected)
        grant = pins.load_reviews()["anfroholic/wirebond.svg"]
        self.assertEqual(grant["files"]["LICENSE.Apache-2.0.txt"], expected)

    def test_reviews_bind_every_source_and_hardware_grant(self):
        rows, _ = pins.load_manifest()
        parity = pins.load_parity(rows)
        reviews = pins.load_reviews()
        self.assertEqual(set(reviews), {r["repository"] for r in rows + parity})
        self.assertGreaterEqual(len(parity) + sum(bool(r.get("parity")) for r in rows), 64)
        for key, value in [("license", "ISC"), ("entry", "other.kicad_pro"),
                           ("sha256", "f" * 64), ("revision", "a" * 40), ("repository", "other/board")]:
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "license review"):
                pins.attach_review({**rows[0], key: value}, reviews)
        for repo, label in [("anfroholic/wirebond.svg", "Apache-2.0"),
                            ("CalgaryToSpace/CTS-Ground-Station-UHF-Antenna-Switch", "CERN-OHL-P-2.0"),
                            ("gulotmg/fpga-mcu-dac-adc-conversion-pipeline", "CERN-OHL-P-2.0"),
                            ("ucandevices/UsbServoController", "CERN-OHL-P-2.0")]:
            self.assertEqual(reviews[repo]["hardware_license"], label)
            self.assertNotEqual(reviews[repo]["repository_license"], label)

    def test_review_rejects_missing_grants_duplicates_and_unsafe_notices(self):
        record = next(iter(pins.load_reviews().values()))
        path = self.root / "review.json"
        for projects in [[record, record], [dict(record, grant="absent")],
                         [dict(record, hardware_license="CC-BY-SA-4.0")],
                         [dict(record, files={**record["files"], "../LICENSE": "a" * 64})],
                         [dict(record, files={**record["files"], "README.kicad_sch": "b" * 64})]]:
            path.write_text(json.dumps(dict(schema=1, reviewed_on="2026-12-11", projects=projects)))
            with self.assertRaises(ValueError):
                pins.load_reviews(path)

    def test_vendored_designs_match_reviewed_inputs_and_notice_texts(self):
        root = pins.MANIFEST.parent / "smoke"
        reviews = pins.load_reviews()
        smoke = json.loads((root / "MANIFEST.json").read_bytes())
        self.assertEqual({p.name for p in root.iterdir() if p.is_dir()}, {r["id"] for r in smoke})
        for item in smoke:
            review = reviews[item["repository"]]
            self.assertEqual(item["license"], review["hardware_license"])
            self.assertEqual(item["revision"], review["revision"])
            self.assertEqual(Path(item["entry"]).name, Path(review["entry"]).name)
            folder = root / item["id"]
            digest = hashlib.sha256()
            # Git checkouts can use CRLF. The selected upstream files use LF.
            for path in sorted(folder.rglob("*"), key=lambda f: f.as_posix()):
                self.assertFalse(path.is_symlink())
                if path.is_dir():
                    continue
                h = hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n"))
                if path.name == "LICENSE.upstream":
                    self.assertEqual(h.hexdigest(), review["files"][review["grant"]])
                elif path.name == "COMPONENTS.upstream":
                    self.assertIn(h.hexdigest(), review["files"].values())
                else:
                    name = (Path(review["entry"]).parent / path.relative_to(folder)).as_posix()
                    digest.update(name.encode() + b"\0" + h.digest())
            self.assertEqual(digest.hexdigest(), review["sha256"], item["id"])
            self.assertTrue((folder / "LICENSE.upstream").is_file())
            if any("Component Search Engine/" in name for name in review["files"]):
                self.assertTrue((folder / "COMPONENTS.upstream").is_file())

    def test_traversal_devices_and_ambiguous_names(self):
        for name in ("../x", "x/./y", "/x", "C:/x", "x\\y", "x/a. ", "x/AUX.txt", "COM9", "x//y"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                pins.validate_path(name)

    def test_offline_cache_tampering_revision_and_extra_inputs(self):
        grant = b"test grant"
        row = dict(repository="a/b", revision="a" * 40, entry="dir/a.kicad_pro",
                   notices={"LICENSE": hashlib.sha256(grant).hexdigest()})
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as z:
            z.comment = row["revision"].encode()
            for ext in ("pro", "pcb", "sch"):
                z.writestr("repo/dir/a.kicad_" + ext, ext)
            z.writestr("repo/LICENSE", grant)
            z.writestr("repo/dir/boardproof.toml", "ignored")
        with self.assertRaisesRegex(ValueError, "revision"):
            pins.extract(archive.getvalue(), dict(row, revision="b" * 40), self.root)
        with self.assertRaises(FileNotFoundError):
            pins.ensure_cached(row, self.root, offline=True)
        pins.extract(archive.getvalue(), row, self.root)
        row["sha256"] = pins.snapshot_hash(self.root, row["entry"], row["notices"])
        with patch("pins.fetch", return_value=archive.getvalue()) as fetch:
            entry = pins.ensure_cached(row, self.root)
            self.assertEqual(entry, pins.ensure_cached(row, self.root, offline=True))
            fetch.assert_called_once()
        with self.assertRaisesRegex(ValueError, "digest"):
            pins.ensure_cached(dict(row, sha256="b" * 64), self.root, offline=True)
        notice = entry.parents[1] / "LICENSE"
        notice.write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "license evidence digest"):
            pins.ensure_cached(row, self.root, offline=True)
        notice.unlink()
        with self.assertRaisesRegex(ValueError, "missing license evidence"):
            pins.ensure_cached(row, self.root, offline=True)
        notice.write_bytes(grant)
        entry.with_name("boardproof.toml").write_text("[rules]")
        with self.assertRaisesRegex(ValueError, "unexpected"):
            pins.ensure_cached(row, self.root, offline=True)


class Runner(TemporaryTest):
    def test_ci_keeps_snapshots_private_even_on_failure(self):
        workflow = (pins.MANIFEST.parents[2] / ".github/workflows/corpus-parity.yml").read_text(encoding="utf8")
        self.assertNotIn("actions/cache", workflow)
        self.assertNotIn("boardproof-corpus-v", workflow)
        self.assertEqual(workflow.count("--aggregate-only"), 2)
        self.assertNotIn("path: fuzz/artifacts/\n", workflow)
        private = dict(status="fetch_error", repository="private/board", entry="src", error="private excerpt")
        out = self.root / "run.json"
        md = self.root / "run.md"
        args = ["run", "--bin", "cli", "--cache", str(self.root), "--aggregate-only", "--limit", "1",
                "--json-out", str(out), "--markdown-out", str(md)]
        with patch.object(sys, "argv", args), patch.object(runner, "evaluate", return_value=private), \
                contextlib.redirect_stdout(io.StringIO()) as log:
            self.assertEqual(runner.main(), 1)
        self.assertNotIn("private", log.getvalue() + out.read_text() + md.read_text())
        self.assertEqual(json.loads(out.read_bytes())["statuses"], {"fetch_error": 1})

    def test_gate_handles_unrounded_fractions_and_hard_failures(self):
        ok = dict(status="ok", runtime_ms=1, by_rule={"EE-001": 4})
        for status in ("parse_error", "timeout", "invalid_run", "fetch_error", "crash", "nondeterministic"):
            result = runner.summarize([ok] * 199 + [{"status": status}], "digest", True)
            self.assertEqual(runner.passes(result, .995), status == "parse_error")
            self.assertEqual(result["rule_distribution"]["EE-001"], {"boards": 199, "total": 796})
        self.assertFalse(runner.passes(runner.summarize([ok] * 198 + [{"status": "parse_error"}], "", True), .995))
        self.assertFalse(runner.passes(runner.summarize([], "", True), .995))
        self.assertEqual(runner.percentile(range(1, 101), 95), 95)

    def test_second_run_cannot_hide_crashes_or_byte_differences(self):
        row = dict(entry="main.kicad_pro", version=10, layers=2, sha256="b" * 64)
        data = json.dumps({"schema": "boardproof.report.v1", "diagnostics": [],
                           "project": dict(entry="main.kicad_pcb", kicad_version_detected="10", copper_layers=2)}).encode()

        def process(code=1, out=data, err=b""):
            return subprocess.CompletedProcess([], code, out, err)

        for results, status in [
                ([process(), process()], "ok"), ([process(2)], "invalid_run"), ([process(3)], "parse_error"),
                ([process(3, err=b"panicked")], "crash"), ([process(), process(-1)], "crash"),
                ([process(), process(3)], "nondeterministic"), ([process(), process(0)], "nondeterministic"),
                ([process(), process(out=data + b"\n")], "nondeterministic"),
                ([process(), subprocess.TimeoutExpired("check", 1)], "timeout")]:
            with self.subTest(status=status), patch("run_corpus.subprocess.run", side_effect=results):
                self.assertEqual(runner.run_board(Path("cli"), row, self.root, 1, True, None)["status"], status)

    def test_performance_and_digest_gates_fail_closed(self):
        self.assertTrue(performance.within((1, 2, 3), (2, 3, 4)))
        for sample in ((2, 2, 3), (1, 3, 3), (1, 2, 4)):
            self.assertFalse(performance.within(sample, (2, 3, 4)))
        files = [self.root / f"{i}.json" for i in range(2)]
        full = {f"{name}/{fmt}": "0" * 64 for name, _, _ in digests.CASES for fmt in digests.FORMATS}
        full["boardproof_schema_json"] = "0" * 64
        with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
            for obj, expected in [({}, 1), (dict(full, boardproof_schema_json="broken"), 1), (full, 0)]:
                for file in files:
                    file.write_text(json.dumps(obj))
                self.assertEqual(digests.compare(files), expected)
            files[1].write_text(json.dumps(dict(full, boardproof_schema_json="1" * 64)))
            self.assertEqual(digests.compare(files), 1)


class Audit(TemporaryTest):
    def setUp(self):
        super().setUp()
        self.catalog = [dict(id=r, confidence="high", default_severity="warning") for r in accuracy.CORE]
        self.labels = dict(schema=1, manifest_sha256="digest", production={}, cases=[])
        self.reports = {"host": {"diagnostics": [], "waived_diagnostics": []}}

    def score(self, seeds=()):
        return accuracy.score(self.catalog, self.reports, self.labels, "digest", seeds)

    def label(self, i, kind="real_issue", severity="warning"):
        fp = f"{i:016x}"
        self.labels["cases"].append(dict(repository="host", rule="DFM-001", defect=str(i), kind=kind,
                                         fingerprints=[fp], evidence="source", reviewer="review"))
        self.reports["host"]["diagnostics"].append(dict(rule_id="DFM-001", severity=severity, fingerprint=fp))

    def test_group_physical_defects_reject_reuse_and_stale_labels(self):
        self.label(1)
        self.label(2)
        self.labels["cases"][0]["fingerprints"].append(self.labels["cases"].pop()["fingerprints"][0])
        self.assertEqual(self.score()["rules"]["DFM-001"]["tp"], 1)
        self.label(2)
        with self.assertRaises(ValueError):
            self.score()
        self.labels["manifest_sha256"] = "old"
        with self.assertRaisesRegex(ValueError, "revision"):
            self.score()

    def test_seeds_do_not_hide_zero_recall_or_missing_production_review(self):
        self.label(1)
        host = self.reports["host"]
        host["waived_diagnostics"].append(host["diagnostics"].pop())
        seeds = [dict(rule="DFM-001", repository="host", feature=str(i), kind="seeded_real_board",
                      detected=True, hits=["fp"]) for i in range(2, 5)]
        result = self.score(seeds)
        self.assertEqual(result["rules"]["DFM-001"]["fn"], 1)
        self.assertIn("DFM-001 recall below threshold", result["blockers"])
        self.assertTrue(any("0/25" in p for p in result["blockers"]))
        self.assertIsNone(result["production"]["warning"]["false_fraction"])
        with self.assertRaises(ValueError):
            self.score(seeds + seeds)

    def test_production_thresholds_are_strict(self):
        self.labels["production"]["host"] = {"reviewer": "review", "evidence": "build"}
        for i in range(40):
            self.label(i, "clean" if i in (0, 20, 21, 22) else "real_issue", "error" if i < 20 else "warning")
        self.assertEqual(sum("false-positive" in b for b in self.score()["blockers"]), 2)
        self.label(40, severity="error")
        self.label(41)
        self.assertFalse(any("false-positive" in b for b in self.score()["blockers"]))
        self.labels["cases"].pop()
        self.assertIn("1 unreviewed production findings", self.score()["blockers"])

    def test_production_summary_distinguishes_findings_from_defects(self):
        self.labels["production"]["host"] = {"reviewer": "review", "evidence": "build"}
        self.label(1, severity="error")
        self.label(2)
        self.label(3, "clean")
        self.labels["cases"][0]["fingerprints"].extend(self.labels["cases"].pop(1)["fingerprints"])
        self.assertEqual(self.score()["production_summary"],
                         dict(boards=1, findings=3, unreviewed=0, tp=1, fp=1, tn=0, fn=0))
        self.assertEqual(self.score()["production"]["error"]["tp"], 1)
        for finding in self.reports["host"]["diagnostics"]:
            finding["severity"] = "info"
        result = self.score()
        self.assertEqual(result["production_summary"],
                         dict(boards=1, findings=0, unreviewed=0, tp=0, fp=0, tn=1, fn=1))
        self.assertIn("DFM-001 recall below threshold", result["blockers"])

    def test_recall_threshold_depends_on_confidence(self):
        for i in range(7):
            self.label(i)
        self.reports["host"]["diagnostics"].pop()
        self.assertIn("DFM-001 recall below threshold", self.score()["blockers"])
        for item in self.catalog:
            item["confidence"] = "medium"
        self.assertNotIn("DFM-001 recall below threshold", self.score()["blockers"])

    def test_width_and_silk_source_checks_are_independent(self):
        uid = "12345678-1234-1234-1234-123456789012"
        pcb = self.root / "fixture.txt"
        pcb.write_text(f'\t(segment\n\t\t(width 0.126999)\n\t\t(uuid "{uid}")\n\t)\n')
        report = dict(project={"fab_profiles": ["jlcpcb-2l-1oz"]}, diagnostics=[])
        self.assertEqual(accuracy.width_audit(pcb, report)["fn"], [uid])
        report["project"]["fab_profiles"] = ["jlcpcb-4l-1oz"]
        self.assertEqual(accuracy.width_audit(pcb, report)["fn"], [])
        lines = ['\t(gr_text "X"', '\t\t(layer "F.SilkS")', '\t\t(size 0.8 1)', '\t)']
        finding = dict(subtype="text_height", metrics=dict(layer="F.SilkS", measured_mm=.8, limit_mm=1))
        self.assertTrue(accuracy.silk_evidence(lines, 1, finding))
        lines[2] = '\t\t(size 1 0.8)'
        self.assertFalse(accuracy.silk_evidence(lines, 1, finding))
        lines[2] = '\t\t(size 0.8 1)'
        lines.insert(2, "\t\t(hide yes)")
        self.assertFalse(accuracy.silk_evidence(lines, 1, finding))
