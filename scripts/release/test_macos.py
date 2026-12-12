"""Exercise macOS release decisions without requiring an Apple host."""

import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import homebrew
import package_binary
import validate_macos

ROOT = Path(__file__).resolve().parents[2]
TAG = "v1.0.0"
MACS = {"aarch64-apple-darwin": "arm64", "x86_64-apple-darwin": "x86_64"}


class MacReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.binary = self.directory / "original"
        self.binary.write_bytes(b"original")
        self.pins = {}
        self.manifest = {"releases": {TAG: self.pins}}

    def package(self, triple):
        return package_binary.package_release_binary(
            tag=TAG, target_triple=triple, binary_path=self.binary,
            repo_root=ROOT, out_dir=self.directory,
        )

    def test_sign_verify_and_pin_final_bytes_on_both_architectures(self):
        for triple, arch in MACS.items():
            signed = f"signed-{arch}".encode()

            def sign(args, check):
                self.assertTrue(check)
                if "--sign" in args:
                    self.assertEqual(args[:-1], ["codesign", "--force", "--sign", "-", "--timestamp=none"])
                    args[-1].write_bytes(signed)
                else:
                    self.assertEqual(args[:3], ["codesign", "--verify", "--strict"])
                    self.assertEqual(args[-1].read_bytes(), signed)

            with patch("subprocess.run", side_effect=sign) as run, patch(
                "subprocess.check_output", side_effect=[arch, "Signature=adhoc\n"]
            ):
                metadata = self.package(triple)
                self.assertEqual(run.call_count, 2)
            self.assertEqual(self.binary.read_bytes(), b"original")
            self.assertEqual(metadata["signature"], "adhoc")
            self.assertEqual(metadata["binary_sha256"], hashlib.sha256(signed).hexdigest())
            pins = dict(sha256=metadata["archive_sha256"], binary_sha256=metadata["binary_sha256"])
            self.pins[triple] = pins
            manifest = self.directory / f"boardproof-{TAG}-manifest.json"
            dest = self.directory / "unpacked"

            def verify():
                manifest.write_text(json.dumps(self.manifest))
                validate_macos.verify_archive(self.directory, TAG, triple, dest)

            with patch("validate_macos.verify_macos") as signature, patch("subprocess.run"), \
                    patch("subprocess.check_output", return_value="boardproof 1.0.0 (abc)"):
                verify()
                signature.assert_called_once_with(dest, triple)
                self.assertEqual(dest.read_bytes(), signed)
            for field in pins:
                original = pins[field]
                pins[field] = "0" * 64
                with self.assertRaisesRegex(ValueError, "pin mismatch"):
                    verify()
                pins[field] = original

        public = homebrew.formula(self.manifest, TAG)
        local = homebrew.formula(self.manifest, TAG, self.directory)
        for triple, cpu in zip(MACS, ("arm", "intel")):
            name = package_binary.TARGETS[triple].archive_name(TAG)
            pin = self.pins[triple]["sha256"]
            block = public.split(f"on_{cpu} do")[1].split("  end")[0]
            self.assertIn(f'https://github.com/tymm0/boardproof/releases/download/{TAG}/{name}"', block)
            self.assertIn(f'sha256 "{pin}"', block)
            self.assertIn((self.directory / name).resolve().as_uri(), local)
            self.assertIn(pin, local)
        (self.directory / name).write_bytes(b"tampered")
        with self.assertRaisesRegex(ValueError, "mismatch"):
            homebrew.formula(self.manifest, TAG, self.directory)
        self.pins[triple]["sha256"] = "bad"
        with self.assertRaisesRegex(ValueError, "Invalid archive"):
            homebrew.formula(self.manifest, TAG)
        with self.assertRaisesRegex(ValueError, "stable"):
            homebrew.formula(self.manifest, TAG + "-rc.1")

    def test_installed_version_must_match_tag_exactly(self):
        for output in ("boardproof 1.0.01", "boardproof 1.0.0-rc.1", "other 1.0.0", ""):
            with patch("subprocess.check_output", return_value=output), self.assertRaises(ValueError):
                package_binary.verify_version(self.binary, TAG)

    def test_invalid_or_wrong_architecture_signature_prevents_archiving(self):
        for triple, arch in MACS.items():
            for output in (["wrong-cpu"], [arch, "Signature=invalid"]):
                with patch("subprocess.run"), patch("subprocess.check_output", side_effect=output):
                    with self.assertRaises(ValueError):
                        self.package(triple)
            with patch("subprocess.run", side_effect=[None, OSError("verification failed")]), \
                    patch("subprocess.check_output", return_value=arch):
                with self.assertRaisesRegex(OSError, "verification failed"):
                    self.package(triple)
        self.assertFalse(list(self.directory.glob("*.tar.gz")))
