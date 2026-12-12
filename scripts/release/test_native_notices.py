"""Target selection, license and bundled asset guards for the native PCM archive."""

import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import native_notices as notices


class NativeNoticesTests(unittest.TestCase):
    target = "x86_64-pc-windows-msvc"

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def package(self, name, license_id, version="1.0.0", files=None):
        crate = self.root / name
        for filename, body in (files or {}).items():
            path = crate / filename
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body.encode("utf-8"))
        crate.mkdir(exist_ok=True)
        return dict(id=name, name=name, version=version, license=license_id,
                    manifest_path=str(crate / "Cargo.toml"))

    def test_only_target_normal_edges_and_no_workspace_dependencies(self):
        names = ["boardproof-native", "native-lib", "test-helper"]
        packages = [self.package(n, "Apache-2.0") for n in names]
        meta = json.dumps(dict(packages=packages, workspace_members=["boardproof-native"]))
        tree = "boardproof-native v1.0.0 (root dir) Apache-2.0\nnative-lib v1.0.0 MIT\nnative-lib v1.0.0 MIT (*)\n"
        with patch.object(notices, "_cargo", side_effect=[tree, meta]) as cargo:
            self.assertEqual(notices.dependencies(self.target), [packages[1]])
            for call in cargo.call_args_list:
                self.assertIn("--locked", call.args)
                self.assertIn(self.target, call.args)
            self.assertIn("normal", cargo.call_args_list[0].args)
        with patch.object(notices, "_cargo", side_effect=[tree + "missing v1.2.3 MIT\n", meta]):
            with self.assertRaisesRegex(ValueError, "Unresolved"):
                notices.dependencies(self.target)

    def test_nested_licenses_fonts_and_unicode_cannot_be_omitted(self):
        bindings = self.package("nng-sys", "MIT", files={
            "LICENSE": "Rust wrapper license", "nng/LICENSE.txt": "C implementation license",
        })
        fonts = self.package(
            "epaint_default_fonts", "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0",
            version="0.31.1", files={"fonts/" + f: "test " + f for f in notices.FONT_NOTICES},
        )
        unicode = self.package("unicode-ident", "(MIT OR Apache-2.0) AND Unicode-3.0",
                               files={"LICENSE-UNICODE": "UNICODE LICENSE V3", "LICENSE-MIT": "MIT"})
        dependencies = [unicode, fonts, bindings]
        rendered = notices.render(self.target, dependencies)
        self.assertEqual(rendered, notices.render(self.target, list(reversed(dependencies))))
        self.assertNotIn(str(self.root), rendered)
        for text in ("C implementation license", "Rust wrapper license", "UNICODE LICENSE V3",
                     "Google Inc.", "Canonical Ltd.", "John Slegers", *notices.FONT_NOTICES):
            self.assertIn(text, rendered)
        (self.root / "epaint_default_fonts/fonts/unknown-font.txt").write_text("new", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Review changed"):
            notices.render(self.target, [fonts])
        (self.root / "unicode-ident/LICENSE-UNICODE").write_text("MIT", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Missing Unicode"):
            notices.render(self.target, [unicode])

    def test_missing_and_unreviewed_declarations_fail_closed(self):
        for decl in (None, "MIT", "unreviewed", "Apache-2.0 AND MIT"):
            with self.subTest(declaration=decl), self.assertRaises(ValueError):
                notices.render(self.target, [self.package("new-crate", decl)])

    def test_wayland_generator_inputs_retain_separate_credits_and_license_texts(self):
        base = "plasma-wayland-protocols"
        kde = f"{base}/src/protocols/blur.xml"
        xdg = "protocols/stable/xdg-shell/xdg-shell.xml"
        kde_xml = "<protocol><copyright><![CDATA[KDE credits\nSPDX-License-Identifier: LGPL-2.1-or-later]]></copyright></protocol>"
        xdg_xml = "<protocol><copyright>Protocol author credits</copyright></protocol>"
        plasma = self.package("wayland-protocols-plasma", "MIT", files={
            "LICENSE": "Rust MIT", kde: kde_xml, f"{base}/COPYING.LIB": "KDE license",
            **{f"{base}/LICENSES/{name}.txt": f"Text for {name}"
               for name in ("LGPL-2.1-or-later", "BSD-3-Clause", "MIT-CMU", "MIT")},
        })
        wayland = self.package("wayland-protocols", "MIT", files={
            "LICENSE": "Rust MIT", xdg: xdg_xml, "protocols/COPYING": "Wayland protocol credits",
        })
        tracing = self.package("tracing-core", "MIT", files={"LICENSE": "Rust MIT",
                                                             "src/spin/LICENSE": "Spin dependency credits"})
        pins = {name: hashlib.sha256(f"{path}\0{text}\0".encode()).hexdigest()
                for name, path, text in ((plasma["name"], kde, kde_xml), (wayland["name"], xdg, xdg_xml))}
        with patch.dict(notices.WAYLAND_INPUTS, pins):
            target = "x86_64-unknown-linux-gnu"
            rendered = notices.render(target, [wayland, plasma, tracing])
            for text in (xdg, kde, "KDE credits", "Text for LGPL-2.1-or-later", "KDE license", "Spin dependency credits",
                         "Protocol author credits", "Wayland protocol credits", "wayland-protocols-plasma/1.0.0/download"):
                self.assertIn(text, rendered)
            (self.root / plasma["name"] / kde).write_bytes(b"<protocol/>")
            with self.assertRaisesRegex(ValueError, "Review changed Wayland"):
                notices.render(target, [plasma])
            (self.root / wayland["name"] / "new.xml").write_bytes(b"<protocol/>")
            with self.assertRaisesRegex(ValueError, "Review changed Wayland"):
                notices.render(target, [wayland])

    def test_windows_boost_text_and_apache_option(self):
        clipboard = self.package("clipboard-win", "BSL-1.0")
        boost = self.package("error-code", "BSL-1.0", files={"LICENSE": "Boost Software License - Version 1.0"})
        gui = self.package("egui", "MIT OR Apache-2.0")
        text = notices.render(self.target, [clipboard, boost, gui])
        self.assertIn("clipboard-win 1.0.0 / Boost Software License 1.0", text)
        self.assertIn("Apache License", text)
        with self.assertRaisesRegex(ValueError, "Cannot locate"):
            notices.render(self.target, [clipboard])
