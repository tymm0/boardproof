"""Exercise the policy used by tag pushes, manual releases and branch rehearsals."""

import json
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import assemble_manifest
import release_policy as policy

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")


class ReleasePolicyTests(unittest.TestCase):
    def setUp(self):
        self.env = dict(
            GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/tags/v1.0.0",
            GITHUB_SHA="abc", INPUT_VERSION="v1.0.0", INPUT_PUBLISH="true",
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
                self.assertEqual(plan["should_publish"], "true")
        self.assertIn("gh release create", WORKFLOW)
        self.assertIn("--verify-tag", WORKFLOW)

    def test_rehearsals_require_cargo_and_pcm_alignment(self):
        manual = dict(self.env, INPUT_PUBLISH="false", GITHUB_REF="refs/heads/main")
        branch = dict(manual, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/codex/release-dry-run/test")
        for env, pcm in ((dict(manual, INPUT_VERSION="v1.2.3"), "1.0.0"),
                         (manual, "1.2.3"), (branch, "1.2.3")):
            with self.assertRaisesRegex(ValueError, "Cargo version"):
                policy.resolve(env, "1.0.0", pcm)

    def test_dry_runs_cannot_reach_write_permissions_or_attestations(self):
        manual = dict(self.env, INPUT_PUBLISH="false", GITHUB_REF="refs/heads/main")
        branch = dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/codex/release-dry-run/check")
        for env in (manual, branch):
            plan = policy.resolve(env, "1.0.0", "1.0.0")
            self.assertEqual(plan["should_publish"], "false")
        build, publish = WORKFLOW.split("\n  publish:\n")
        for op in (": write", "actions/attest-build-provenance", "gh release create"):
            self.assertNotIn(op, build)
            self.assertIn(op, publish)
        condition = publish.split("    steps:")[0]
        for guard in ("github.ref_type == 'tag'", "should_publish == 'true'", "needs: [preflight, assemble, macos-validation]"):
            self.assertIn(guard, condition)

    def test_native_matrix_gates_publication_without_credentials(self):
        for label in ("macos-15-intel", "macos-15"):
            self.assertIn(f"os: {label}\n", WORKFLOW)
        self.assertIn("host: [macos-15, macos-15-intel]", WORKFLOW)
        self.assertIn("kicad: ['9.0.9', '10.0.8']", WORKFLOW)
        for name in ("require_signing", "notarytool", "trusted-signing-action", "MACOS_CERTIFICATE"):
            self.assertNotIn(name, WORKFLOW)
        self.assertIn("macos/stage.sh", WORKFLOW)
        self.assertIn("ad hoc", policy.release_notes("v1.0.0", "1.0.0", "owner/repo"))

    def test_final_bundle_rejects_incorrect_targets_and_signature_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            files = []
            for triple in assemble_manifest.CANONICAL_TARGETS:
                path = Path(tmp) / f"{triple}.json"
                files.append(path)
                ext = "zip" if "windows" in triple else "tar.gz"
                path.write_text(json.dumps(dict(
                    version="v1.0.0", target=triple, archive=f"boardproof-v1.0.0-{triple}.{ext}",
                    archive_sha256="a"*64, binary_sha256="b"*64,
                    signature="adhoc" if "darwin" in triple else "none",
                )))

            def build(paths):
                return assemble_manifest.build_release_artifacts(tag="v1.0.0", meta_files=paths, archives_dir=Path(tmp))

            with patch.object(assemble_manifest, "verified_executable"):
                build(files)
            for invalid in (files[:-1], files + [files[0]]):
                with self.assertRaises(ValueError):
                    build(invalid)
            for path in files:
                original = path.read_text()
                for field in ("signature", "target", "archive"):
                    path.write_text(json.dumps({**json.loads(original), field: "invalid"}))
                    with self.assertRaises(ValueError):
                        build(files)
                path.write_text(original)

    def test_prerelease_excludes_pcm_and_notes_render_literal_markdown(self):
        tag = "v1.0.0-rc.1"
        with patch.object(policy, "git", return_value="abc"):
            plan = policy.resolve(dict(self.env, INPUT_VERSION=tag, GITHUB_REF=f"refs/tags/{tag}"),
                                  "1.0.0-rc.1", "1.0.0")
        self.assertEqual(plan["pcm_version"], "")
        self.assertGreaterEqual(WORKFLOW.count("if: needs.preflight.outputs.pcm_version != ''"), 3)
        self.assertNotIn("boardproof-kicad-", policy.release_notes(tag, plan["pcm_version"], "owner/repo"))
        notes = policy.release_notes("v1.0.0", "1.0.0", "owner/repo")
        self.assertIn("`< 12 MiB`", notes)
        self.assertIn("boardproof-kicad-1.0.0-<target>.zip", notes)

    def test_release_requires_native_builds_and_live_editor_checks(self):
        native = (ROOT / ".github/workflows/native-ipc.yml").read_text()
        self.assertIn("workflow_call:", native)
        self.assertIn("uses: ./.github/workflows/native-ipc.yml", WORKFLOW)
        self.assertIn("needs: [preflight, build, reproducibility-check, native-ipc]", WORKFLOW)
        self.assertIn("package_native_pcm.py", native)
        self.assertIn("cargo test --locked -p boardproof-native --features native", native)
        self.assertIn("ipc::live::packaged_editor", WORKFLOW)
        self.assertIn("assemble_native.py", WORKFLOW)
        self.assertNotIn("pip install -r", WORKFLOW + native)

    def test_documented_python_and_all_rule_anchors(self):
        guide = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        self.assertIn("Python `3.11+`", guide)
        self.assertIn("cargo test --locked -p boardproof-native --features native", guide)
        doc = (ROOT / "guides/rules-reference.md").read_text(encoding="utf-8")
        links = re.findall(r"\]\(#([^)]+)\)", doc)
        self.assertEqual(len(set(links)), 36)
        anchors = re.findall(r'<a id="([^"]+)"></a>\n### `([^`]+)`', doc)
        self.assertCountEqual(links, [anchor for anchor, _ in anchors])
        self.assertTrue(all(anchor == rule.lower() for anchor, rule in anchors))
        self.assertIn("BoardProof adds a project note only", doc)
