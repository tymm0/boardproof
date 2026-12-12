"""Exercise the boundary between independent native jobs and release assembly."""

import hashlib
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

import assemble_native as bundle


class NativeAssemblyTests(unittest.TestCase):
    def test_requires_complete_matrix_and_verified_archive_and_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "in"
            output = Path(tmp) / "out"
            version = "1.0.0"

            def assemble():
                bundle.assemble(source, output, version, "owner/repo")

            source.mkdir()
            with self.assertRaisesRegex(ValueError, "exactly one"):
                assemble()
            for target in bundle.TARGETS:
                folder = source / f"native-pcm-{target}"
                folder.mkdir()
                meta, plugin = bundle.manifests(target, version)
                entry = plugin["actions"][0]["entrypoint"]
                archive = folder / f"boardproof-kicad-{version}-{target}.zip"
                with zipfile.ZipFile(archive, "w") as zf:
                    zf.writestr("metadata.json", json.dumps(meta))
                    zf.writestr("plugins/plugin.json", json.dumps(plugin))
                    exe = zipfile.ZipInfo("plugins/" + entry)
                    exe.external_attr = 0o100755 << 16
                    zf.writestr(exe, target)
                pins = dict(version=version, target=target, identifier=meta["identifier"], entrypoint=entry,
                            size=archive.stat().st_size, sha256=bundle.sha256_file(archive),
                            binary_sha256=hashlib.sha256(target.encode()).hexdigest())
                path = folder / "checksums.json"
                path.write_text(json.dumps(pins))
            assemble()
            self.assertEqual(len(list(output.glob("*.zip"))), 6)
            self.assertEqual(len(list(output.glob("*-metadata.json"))), 6)
            for asset in output.glob("*.zip"):
                meta = json.loads((output / f"{asset.stem}-metadata.json").read_bytes())
                row = meta["versions"][0]
                self.assertEqual(row["download_sha256"], bundle.sha256_file(asset))
                self.assertEqual(row["download_size"], asset.stat().st_size)
                self.assertTrue(row["download_url"].endswith(f"/v{version}/{asset.name}"))
            for field in ("version", "sha256", "binary_sha256", "target", "identifier", "entrypoint", "size"):
                path.write_text(json.dumps({**pins, field: "wrong"}))
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, "mismatch"):
                    assemble()
