"""Unit & integration tests for BoardProof release packaging, manifest pinning, PCM, and hygiene."""

from __future__ import annotations

import json
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

SCRIPTS_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPTS_DIR.parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import assemble_manifest
import check_public_hygiene
import package_binary


class ReleasePackagingTests(unittest.TestCase):
    def test_binary_packaging_is_deterministic_for_tar_gz_and_zip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            fake_unix = tmp / "boardproof"
            fake_unix.write_bytes(b"\x7fELF-fake-boardproof-binary-payload")
            fake_win = tmp / "boardproof.exe"
            fake_win.write_bytes(b"MZ-fake-windows-binary-payload")

            meta_linux_a = package_binary.package_release_binary(
                tag="v1.0.0",
                target_triple="x86_64-unknown-linux-musl",
                binary_path=fake_unix,
                repo_root=REPO_ROOT,
                out_dir=tmp / "out_a",
                source_date_epoch=1_750_000_000,
            )
            meta_linux_b = package_binary.package_release_binary(
                tag="v1.0.0",
                target_triple="x86_64-unknown-linux-musl",
                binary_path=fake_unix,
                repo_root=REPO_ROOT,
                out_dir=tmp / "out_b",
                source_date_epoch=1_750_000_000,
            )
            self.assertEqual(meta_linux_a["archive_sha256"], meta_linux_b["archive_sha256"])
            self.assertEqual(meta_linux_a["binary_sha256"], meta_linux_b["binary_sha256"])

            tar_path = tmp / "out_a" / str(meta_linux_a["archive"])
            with tarfile.open(tar_path, "r:gz") as tf:
                names = set(tf.getnames())
            self.assertIn("boardproof-v1.0.0-x86_64-unknown-linux-musl/boardproof", names)
            self.assertIn("boardproof-v1.0.0-x86_64-unknown-linux-musl/LICENSE", names)
            self.assertIn("boardproof-v1.0.0-x86_64-unknown-linux-musl/NOTICE", names)
            self.assertIn("boardproof-v1.0.0-x86_64-unknown-linux-musl/README.md", names)

            meta_win_a = package_binary.package_release_binary(
                tag="v1.0.0",
                target_triple="x86_64-pc-windows-msvc",
                binary_path=fake_win,
                repo_root=REPO_ROOT,
                out_dir=tmp / "out_a",
                source_date_epoch=1_750_000_000,
            )
            meta_win_b = package_binary.package_release_binary(
                tag="v1.0.0",
                target_triple="x86_64-pc-windows-msvc",
                binary_path=fake_win,
                repo_root=REPO_ROOT,
                out_dir=tmp / "out_b",
                source_date_epoch=1_750_000_000,
            )
            self.assertEqual(meta_win_a["archive_sha256"], meta_win_b["archive_sha256"])
            zip_path = tmp / "out_a" / str(meta_win_a["archive"])
            with zipfile.ZipFile(zip_path, "r") as zf:
                znames = set(zf.namelist())
            self.assertIn("boardproof-v1.0.0-x86_64-pc-windows-msvc/boardproof.exe", znames)
            self.assertIn("boardproof-v1.0.0-x86_64-pc-windows-msvc/LICENSE", znames)

    def test_binary_size_ceiling_is_enforced(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            oversized = tmp / "boardproof"
            oversized.write_bytes(b"x" * 2048)
            with self.assertRaisesRegex(ValueError, "exceeding"):
                package_binary.package_release_binary(
                    tag="v1.0.0",
                    target_triple="x86_64-unknown-linux-musl",
                    binary_path=oversized,
                    repo_root=REPO_ROOT,
                    out_dir=tmp / "out",
                    max_binary_bytes=1024,
                )

    @patch.object(package_binary, "_sign_macos")
    def test_manifest_assembly_and_consumer_sync_roundtrip(self, _sign) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            meta_paths: list[Path] = []
            for triple, target in sorted(package_binary.TARGETS.items()):
                bin_path = tmp / f"bin-{triple}" / target.exe
                bin_path.parent.mkdir(parents=True, exist_ok=True)
                bin_path.write_bytes(f"binary-payload-{triple}".encode("utf-8"))
                meta_out = tmp / "meta" / f"{triple}.json"
                package_binary.package_release_binary(
                    tag="v1.0.0",
                    target_triple=triple,
                    binary_path=bin_path,
                    repo_root=REPO_ROOT,
                    out_dir=tmp / "dist",
                    meta_out=meta_out,
                    source_date_epoch=1_750_000_000,
                )
                meta_paths.append(meta_out)

            pcm_zip = tmp / "dist" / "boardproof-kicad-1.0.0-x86_64-unknown-linux-gnu.zip"
            pcm_zip.write_bytes(b"fake-pcm-zip")

            sums_out = tmp / "dist" / "SHA256SUMS.txt"
            manifest_out = tmp / "dist" / "boardproof-v1.0.0-manifest.json"
            sums_text, manifest = assemble_manifest.build_release_artifacts(
                tag="v1.0.0",
                meta_files=meta_paths,
                archives_dir=tmp / "dist",
                extra_checksum_files=[pcm_zip],
                sums_out=sums_out,
                manifest_out=manifest_out,
            )

            self.assertEqual(manifest["aliases"], {"v1": "v1.0.0"})
            self.assertEqual(len(manifest["releases"]["v1.0.0"]), 6)
            self.assertEqual(len([ln for ln in sums_text.splitlines() if ln.strip()]), 7)
            self.assertIn("boardproof-kicad-1.0.0-x86_64-unknown-linux-gnu.zip", sums_text)

            invalid = tmp / "invalid-manifest.json"
            for change in ("missing", "extra"):
                malformed = json.loads(manifest_out.read_text(encoding="utf-8"))
                targets = malformed["releases"]["v1.0.0"]
                if change == "missing":
                    del targets["aarch64-apple-darwin"]
                else:
                    targets["unsupported"] = targets["x86_64-apple-darwin"]
                invalid.write_text(json.dumps(malformed), encoding="utf-8")
                with self.assertRaises(ValueError):
                    assemble_manifest.sync_consumer_manifest(invalid, tmp / "bad-pins.json")
                self.assertFalse((tmp / "bad-pins.json").exists())

            for path in meta_paths:
                original = path.read_text()
                wrong = dict(json.loads(original), binary_sha256="0" * 64)
                path.write_text(json.dumps(wrong))
                with self.subTest(target=path.stem), self.assertRaisesRegex(ValueError, "Executable pin"):
                    assemble_manifest.build_release_artifacts(
                        tag="v1.0.0", meta_files=meta_paths, archives_dir=tmp / "dist"
                    )
                path.write_text(original)

            action_manifest = tmp / "action-manifest.json"
            assemble_manifest.sync_consumer_manifest(manifest_out, action_manifest)

            # Verify GitHub Action JS checksum parser & version resolver accept the generated artifacts.
            import shutil
            import subprocess

            if shutil.which("node"):
                node_script = """
                import fs from 'node:fs';
                import { parseSha256Sums, verifyFileSha256, resolveTarget, archiveFileName } from './action/scripts/checksum.mjs';
                import { resolveVersion } from './action/scripts/install.mjs';
                const manifest = JSON.parse(fs.readFileSync(process.argv[1], 'utf8'));
                const sums = parseSha256Sums(fs.readFileSync(process.argv[2], 'utf8'));
                const distDir = process.argv[3];
                const ver = resolveVersion('v1', manifest);
                if (ver !== 'v1.0.0') throw new Error('bad alias resolution: ' + ver);
                for (const [osName, archName] of [['Linux','X64'],['Linux','ARM64'],['macOS','X64'],['macOS','ARM64'],['Windows','X64'],['Windows','ARM64']]) {
                  const target = resolveTarget(osName, archName);
                  const asset = archiveFileName(ver, target);
                  const pinned = manifest.releases[ver][target.triple].sha256;
                  if (sums.get(asset) !== pinned) throw new Error('checksum mismatch for ' + asset);
                  verifyFileSha256(`${distDir}/${asset}`, pinned, asset);
                }
                """
                proc = subprocess.run(
                    ["node", "--input-type=module", "-e", node_script, str(action_manifest), str(sums_out), str(tmp / "dist")],
                    cwd=REPO_ROOT,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(proc.returncode, 0, f"Action JS verification failed: {proc.stderr}")

    def test_release_archives_reject_missing_duplicate_or_extra_members(self):
        import io
        import warnings

        with tempfile.TemporaryDirectory() as tmp:
            tag = "v1.0.0"
            for triple in ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-musl"):
                target = package_binary.TARGETS[triple]
                archive = Path(tmp) / target.archive_name(tag)
                for binaries in ([], [target.exe, target.exe], [target.exe, "other"]):
                    paths = [f"boardproof-{tag}-{triple}/{name}"
                             for name in (*package_binary.RELEASE_DOCS, *binaries)]
                    if target.ext == "zip":
                        with zipfile.ZipFile(archive, "w") as zf, warnings.catch_warnings():
                            warnings.filterwarnings("ignore", message="Duplicate name")
                            for path in paths:
                                info = zipfile.ZipInfo(path)
                                info.external_attr = 0o100755 << 16
                                zf.writestr(info, b"x")
                    else:
                        with tarfile.open(archive, "w:gz") as tf:
                            directory = tarfile.TarInfo(f"boardproof-{tag}-{triple}")
                            directory.type = tarfile.DIRTYPE
                            tf.addfile(directory)
                            for path in paths:
                                member = tarfile.TarInfo(path)
                                member.mode, member.size = 0o755, 1
                                tf.addfile(member, io.BytesIO(b"x"))
                    pins = dict(sha256=package_binary.sha256_file(archive), binary_sha256="0" * 64)
                    with self.subTest(triple=triple, binaries=binaries), self.assertRaisesRegex(ValueError, "members"):
                        package_binary.verified_executable(archive, tag, triple, pins)

    def test_public_hygiene_passes_on_repo_and_rejects_leaks(self) -> None:
        errors = check_public_hygiene.check_hygiene(REPO_ROOT)
        self.assertEqual(errors, [], f"Repo hygiene errors: {errors}")

        with tempfile.TemporaryDirectory() as tmp_str:
            fake_repo = Path(tmp_str)
            (fake_repo / "LICENSE").write_text("Apache License\nVersion 2.0\n", encoding="utf-8")
            (fake_repo / "NOTICE").write_text("BoardProof\n", encoding="utf-8")
            (fake_repo / "README.md").write_text("See CONCEPT.md for details.\n", encoding="utf-8")
            bad = check_public_hygiene.check_hygiene(
                fake_repo, tracked_files=["LICENSE", "NOTICE", "README.md", "docs/secret.md"]
            )
            self.assertTrue(any("docs/secret.md" in e for e in bad))
            self.assertTrue(any("CONCEPT.md" in e for e in bad))
            for path in ("docs/plan.md", "../../docs/plan.md", r"..\docs\plan.md", "/docs/roadmap.md"):
                (fake_repo / "README.md").write_text(f"[plan]({path})", encoding="utf-8")
                errors = check_public_hygiene.check_hygiene(fake_repo, ["LICENSE", "NOTICE", "README.md"])
                self.assertTrue(any("local documentation" in error for error in errors), path)
            (fake_repo / "README.md").write_text("[help](https://example.org/docs/help)")
            self.assertEqual(check_public_hygiene.check_hygiene(fake_repo, ["LICENSE", "NOTICE", "README.md"]), [])


if __name__ == "__main__":
    unittest.main()
