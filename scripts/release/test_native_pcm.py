"""Verify native package selection and archive contents without launching a binary."""

import hashlib
import io
import json
from pathlib import Path
import stat
import struct
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

import package_native_pcm as native


def executable_header(target: str) -> bytes:
    """Synthetic file headers for structural tests, never executed."""
    platform, _, cpu = native.TARGETS[target]
    data = bytearray(512)
    if platform == "windows":
        data[:2] = b"MZ"
        struct.pack_into("<I", data, 60, 128)
        struct.pack_into("<4sH14xHHH", data, 128, b"PE\0\0", cpu, 240, 2, 0x20B)
    elif platform == "linux":
        data[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HH4xQ", data, 16, 3, cpu, 0x401000)
    else:
        struct.pack_into("<II4xI", data, 0, 0xFEEDFACF, cpu, 2)
    return bytes(data)


class NativePcmTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="KiCad plugin package ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.binary = self.root / "BoardProof build"
        self.output = self.root / "out/BoardProof native.zip"
        # Exercise the full notice comparison using a deterministic local graph.
        crate = self.root / "crate"
        crate.mkdir()
        (crate / "LICENSE").write_text("Example attribution", encoding="utf-8")
        self.packages = [dict(name="example", version="0.1.0", license="MIT",
                              manifest_path=str(crate / "Cargo.toml"))]
        graph = patch.object(native.native_notices, "dependencies", return_value=self.packages)
        graph.start()
        self.addCleanup(graph.stop)

    def notices(self, target):
        path = self.root / "third-party notices.txt"
        path.write_bytes(native.native_notices.render(target, self.packages).encode("utf-8"))
        return path

    def package(self, target, version="1.0.0", **kwargs):
        return native.package_native_pcm(
            target=target, version=version, binary=self.binary, out_zip=self.output,
            source_date_epoch=1_750_000_000, **kwargs,
        )

    @patch("package_native_pcm._verify_identity")
    @patch("package_native_pcm.package_binary.verify_macos")
    def test_native_packages_have_distinct_ids_stable_across_upgrade_and_rollback(self, verify, identity):
        identifiers = set()
        for target, (platform, _, _) in native.TARGETS.items():
            with self.subTest(target=target):
                notices = self.notices(target)
                verify.reset_mock()
                payload = executable_header(target)
                self.binary.write_bytes(payload)
                first = self.package(target, notices=notices)
                identity.assert_called_with(self.binary, "1.0.0")
                if platform == "macos":
                    verify.assert_called_once_with(self.binary, target)
                else:
                    verify.assert_not_called()
                identifiers.add(first["identifier"])
                self.assertEqual(first["binary_sha256"], hashlib.sha256(payload).hexdigest())
                self.assertEqual(first["sha256"], hashlib.sha256(self.output.read_bytes()).hexdigest())
                with zipfile.ZipFile(self.output) as zf:
                    meta = json.loads(zf.read("metadata.json"))
                    plugin = json.loads(zf.read("plugins/plugin.json"))
                    self.assertEqual(meta["identifier"], plugin["identifier"])
                    self.assertEqual(meta["identifier"], first["identifier"])
                    self.assertTrue(meta["identifier"].startswith("org.boardproof.native-"))
                    version, = meta["versions"]
                    self.assertEqual(version["platforms"], [platform])
                    self.assertEqual(version["runtime"], "ipc")
                    self.assertEqual(version["kicad_version"], "9.0" if platform == "windows" else "10.0.1")
                    self.assertEqual(version["version"], "1.0.0")
                    self.assertEqual(version["status"], "stable")
                    self.assertEqual(plugin["runtime"], {"type": "exec"})
                    self.assertTrue(plugin["description"])
                    action, = plugin["actions"]
                    self.assertEqual(action["scopes"], ["pcb"])
                    self.assertTrue(action["show-button"])
                    launcher = "boardproof-kicad.exe" if platform == "windows" else "boardproof-kicad"
                    self.assertEqual(action["entrypoint"], launcher)
                    exe = f"plugins/{launcher}"
                    self.assertEqual(zf.read(exe), payload)
                    self.assertEqual(zf.read("plugins/THIRD-PARTY-NOTICES.txt"), notices.read_bytes())
                    for name in ("LICENSE", "NOTICE"):
                        self.assertEqual(zf.read(f"plugins/{name}"), (native.ROOT / name).read_bytes())
                    for entry in zf.infolist():
                        self.assertEqual(entry.create_system, 3)
                        mode = 0o755 if entry.filename == exe else 0o644
                        self.assertEqual(entry.external_attr >> 16, stat.S_IFREG | mode)
                        self.assertFalse(entry.filename.endswith((".py", "requirements.txt", "release_manifest.json")))
                self.binary.write_bytes(payload + b"updated")
                updated = self.package(target, "v1.0.1", notices=notices)
                identity.assert_called_with(self.binary, "1.0.1")
                self.assertEqual(first["identifier"], updated["identifier"])
                self.assertNotEqual(first["sha256"], updated["sha256"])
                self.assertNotEqual(first["binary_sha256"], updated["binary_sha256"])
                self.binary.write_bytes(payload)
                self.assertEqual(first, self.package(target, notices=notices))
        self.assertEqual(len(identifiers), 6)

    @patch("package_native_pcm.subprocess.run")
    def test_notices_must_match_every_byte_of_the_locked_target_graph(self, run):
        target = "x86_64-pc-windows-msvc"
        self.binary.write_bytes(executable_header(target))
        with self.assertRaisesRegex(ValueError, "third-party notices"):
            self.package(target)
        other = self.notices("aarch64-pc-windows-msvc")
        with self.assertRaisesRegex(ValueError, "third-party notices"):
            self.package(target, notices=other)
        other.write_bytes(f"BoardProof native PCB Editor plugin\nThird-party notices for {target}\nTest\n".encode())
        with self.assertRaisesRegex(ValueError, "third-party notices"):
            self.package(target, notices=other)
        stale = self.notices(target)
        self.packages[0]["version"] = "0.2.0"
        with self.assertRaisesRegex(ValueError, "third-party notices"):
            self.package(target, notices=stale)
        run.assert_not_called()
        self.assertFalse(self.output.exists())

    @patch("package_native_pcm.subprocess.run")
    def test_same_target_stale_binary_and_permissive_impostor_are_rejected(self, run):
        target = "x86_64-pc-windows-msvc"
        self.binary.write_bytes(executable_header(target))
        notices = self.notices(target)
        for codes in ([2], [0, 0], [0, 1]):
            run.reset_mock()
            run.side_effect = [Mock(returncode=code) for code in codes]
            with self.subTest(codes=codes), self.assertRaisesRegex(ValueError, "editor version 1.0.1"):
                self.package(target, "1.0.1", notices=notices)
            self.assertFalse(self.output.exists())
        run.reset_mock()
        run.side_effect = [Mock(returncode=0), Mock(returncode=2)]
        self.package(target, "1.0.0", notices=notices)
        self.assertEqual([call.args[0] for call in run.call_args_list],
                         [[self.binary.resolve(), "--verify-plugin-version", v] for v in ("1.0.0", "0.0.0")])

    def test_executable_mutation_during_identity_check_is_rejected(self):
        target = "x86_64-pc-windows-msvc"
        self.binary.write_bytes(executable_header(target))
        with patch.object(native, "_verify_identity", side_effect=lambda p, _: p.write_bytes(b"changed")):
            with self.assertRaisesRegex(ValueError, "changed during identity"):
                self.package(target, notices=self.notices(target))
        self.assertFalse(self.output.exists())

    def test_manifest_and_icon_validation(self):
        target = "x86_64-pc-windows-msvc"
        for version in ("1.0", "latest", "1.0.0-rc1", "vv1.0.0"):
            with self.subTest(version=version), self.assertRaisesRegex(ValueError, "PCM version"):
                native.manifests(target, version)
        plugin = json.loads((native.ASSETS / "plugin.json").read_bytes())
        plugin["runtime"] = {"type": "other"}
        (self.root / "plugin.json").write_text(json.dumps(plugin))
        (self.root / "metadata.json").write_bytes((native.ASSETS / "metadata.json").read_bytes())
        (self.root / "resources").mkdir()
        (self.root / "resources/icon.png").write_bytes(b"\x89PNG\r\n\x1a\n")
        with patch.object(native, "ASSETS", self.root):
            with self.assertRaisesRegex(ValueError, "native editor action"):
                native.manifests(target, "1.0.0")
            with self.assertRaisesRegex(ValueError, "64x64 PNG"):
                native._icon("icon.png")

    def test_target_mismatch_and_bad_headers_are_rejected_before_packaging(self):
        for target in native.TARGETS:
            self.binary.write_bytes(executable_header(target))
            for wrong in native.TARGETS:
                if target != wrong:
                    with self.subTest(target=target, wrong=wrong), self.assertRaisesRegex(ValueError, "does not match"):
                        self.package(wrong)
        for data in (b"", b"MZ", b"\x7fELF", b"MZ" + b"\xff" * 100):
            self.binary.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "64-bit"):
                self.package("x86_64-pc-windows-msvc")
        with self.assertRaisesRegex(ValueError, "Unsupported"):
            self.package("x86_64-unknown-linux-musl")
        self.assertFalse(self.output.exists())

    @patch("package_native_pcm.package_binary.verify_macos", side_effect=ValueError("unsigned"))
    def test_mac_signature_failure_blocks_zip(self, verify):
        target = "aarch64-apple-darwin"
        self.binary.write_bytes(executable_header(target))
        with self.assertRaisesRegex(ValueError, "unsigned"):
            self.package(target)
        verify.assert_called_once_with(self.binary, target)
        self.assertFalse(self.output.exists())

    @patch("package_native_pcm.time.sleep")
    @patch("package_native_pcm.urllib.request.urlopen")
    def test_standalone_schema_retry_and_checksum(self, fetch, sleep):
        self.addCleanup(native._schema.cache_clear)
        schema = b'{"title":"Schema"}'
        with patch.dict(native.SCHEMAS, {"test": hashlib.sha256(schema).hexdigest()}):
            fetch.side_effect = [OSError(), io.BytesIO(b"changed"), io.BytesIO(schema)]
            with self.assertRaisesRegex(ValueError, "checksum"):
                native._schema("test")
            sleep.assert_called_once()
            self.assertEqual(native._schema("test"), {"title": "Schema"})
            self.assertTrue(fetch.call_args.args[0].startswith("https://"))
