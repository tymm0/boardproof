"""Exercise the policy used by tag pushes, manual releases and branch rehearsals."""

import json
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import assemble_manifest
import package_pcm
import release_policy as policy

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")


class ReleasePolicyTests(unittest.TestCase):
    def setUp(self):
        self.env = dict(
            GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/tags/v1.0.0",
            GITHUB_SHA="abc", INPUT_VERSION="v1.0.0", INPUT_PUBLISH="true",
            INPUT_REQUIRE_SIGNING="false",
        )

    def test_publication_rejects_mismatched_ref_commit_and_versions(self):
        for ref in ("refs/heads/main", "refs/tags/v1.0.1"):
            with self.assertRaisesRegex(ValueError, "matching existing tag"):
                policy.resolve(dict(self.env, GITHUB_REF=ref), "1.0.0", "1.0.0")
        for event in ("push", "workflow_dispatch"):
            env = dict(self.env, GITHUB_EVENT_NAME=event)
            with patch.object(policy, "git", side_effect=["abc", "def"]):
                with self.assertRaisesRegex(ValueError, "same commit"):
                    policy.resolve(env, "1.0.0", "1.0.0")
            with patch.object(policy, "git", return_value="abc"):
                for cargo, pcm in (("1.2.0", "1.0.0"), ("1.0.0", "1.2.0")):
                    with self.assertRaisesRegex(ValueError, "Cargo version"):
                        policy.resolve(env, cargo, pcm)
                plan = policy.resolve(env, "1.0.0", "1.0.0")
                self.assertEqual(plan["require_signing"], "true")
                self.assertEqual(plan["should_publish"], "true")
        self.assertIn("gh release create", WORKFLOW)
        self.assertIn("--verify-tag", WORKFLOW)

    def test_dry_runs_cannot_reach_write_permissions_or_attestations(self):
        manual = dict(self.env, INPUT_PUBLISH="false", GITHUB_REF="refs/heads/main")
        branch = dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/codex/release-dry-run/check")
        for env in (manual, branch):
            plan = policy.resolve(env, "1.0.0", "1.0.0")
            self.assertEqual(plan["should_publish"], "false")
            self.assertEqual(plan["require_signing"], "false")
        build, publish = WORKFLOW.split("\n  publish:\n")
        for op in (": write", "actions/attest-build-provenance", "gh release create"):
            self.assertNotIn(op, build)
            self.assertIn(op, publish)
        condition = publish.split("    steps:")[0]
        for guard in ("github.ref_type == 'tag'", "should_publish == 'true'", "require_signing == 'true'"):
            self.assertIn(guard, condition)

    def test_unsigned_macos_packaging_has_nonempty_arguments_under_nounset(self):
        step = WORKFLOW.split("      - name: Package final release archive")[1].split("      - name:")[0]
        # Bash 3 on macOS fails on an empty array expansion with set -u.
        self.assertNotIn("FLAGS=()", step)
        self.assertIn('FLAGS=(--source-date-epoch "${SOURCE_DATE_EPOCH}")', step)
        self.assertIn('"${FLAGS[@]}"', step)

    def test_apple_acceptance_is_required(self):
        for result in ({"status": "Invalid", "id": "a"}, {"id": "b"}, {"status": "Accepted"}):
            with self.assertRaises(ValueError):
                policy.check_notarization(result)
        policy.check_notarization({"status": "Accepted", "id": "c"})
        self.assertIn("--wait --output-format json | python3 scripts/release/release_policy.py notarization", WORKFLOW)

    def test_final_bundle_rejects_unsigned_or_unnotarized_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            files = []
            for triple in assemble_manifest.CANONICAL_TARGETS:
                path = Path(tmp) / f"{triple}.json"
                files.append(path)
                path.write_text(json.dumps(dict(
                    version="v1.0.0", target=triple, archive=f"{triple}.zip",
                    archive_sha256="a"*64, binary_sha256="b"*64, signed=True, notarized=True,
                )))
            assemble_manifest.build_release_artifacts(tag="v1.0.0", meta_files=files, require_signing=True)
            for path in files:
                for flag in ("signed", "notarized"):
                    if "linux" in path.name or ("windows" in path.name and flag == "notarized"):
                        continue
                    original = path.read_text()
                    path.write_text(json.dumps({**json.loads(original), flag: False}))
                    with self.assertRaises(ValueError):
                        assemble_manifest.build_release_artifacts(tag="v1.0.0", meta_files=files, require_signing=True)
                    path.write_text(original)
        self.assertIn("--require-signing", WORKFLOW)
        self.assertIn("Get-AuthenticodeSignature", WORKFLOW)

    def test_prerelease_excludes_pcm_and_notes_render_literal_markdown(self):
        tag = "v1.0.0-rc.1"
        with patch.object(policy, "git", return_value="abc"):
            plan = policy.resolve(dict(self.env, INPUT_VERSION=tag, GITHUB_REF=f"refs/tags/{tag}"),
                                  "1.0.0-rc.1", "1.0.0")
        self.assertEqual(plan["pcm_version"], "")
        self.assertGreaterEqual(WORKFLOW.count("if: needs.preflight.outputs.pcm_version != ''"), 3)
        self.assertNotIn("pcm-", policy.release_notes(tag, plan["pcm_version"], "owner/repo"))
        notes = policy.release_notes("v1.0.0", "1.0.0", "owner/repo")
        self.assertIn("`< 12 MiB`", notes)
        self.assertIn("org.boardproof.kicad-ipc-1.0.0.zip", notes)
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp) / "manifest.json"
            manifest.write_text(json.dumps({"aliases": {}, "releases": {tag: {}}}))
            with self.assertRaisesRegex(ValueError, "stable CLI"):
                package_pcm.package_pcm_zip(repo_root=ROOT, version="1.0.0",
                    release_manifest_path=manifest, out_zip=Path(tmp)/"bad.zip")

    def test_documented_python_and_all_rule_anchors(self):
        guide = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        self.assertIn("Python `3.11+`", guide)
        self.assertIn("runtime minimum remains Python 3.9", guide)
        doc = (ROOT / "guides/rules-reference.md").read_text(encoding="utf-8")
        links = re.findall(r"\]\(#([^)]+)\)", doc)
        self.assertEqual(len(set(links)), 36)
        anchors = re.findall(r'<a id="([^"]+)"></a>\n### `([^`]+)`', doc)
        self.assertCountEqual(links, [anchor for anchor, _ in anchors])
        self.assertTrue(all(anchor == rule.lower() for anchor, rule in anchors))
        self.assertIn("BoardProof adds a project note only", doc)
