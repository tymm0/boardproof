//! Assemble notices for the target's locked normal dependency graph only.
use crate::util::*;
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type Documents = IndexMap<String, String>;
const REVIEWED: &[&str] = &[
    "Apache-2.0",
    "MIT",
    "Unicode-3.0",
    "Zlib",
    "ISC",
    "BSL-1.0",
    "MIT OR Apache-2.0",
    "Apache-2.0 OR MIT",
    "MIT/Apache-2.0",
    "MIT / Apache-2.0",
    "Unlicense OR MIT",
    "Unlicense/MIT",
    "0BSD OR MIT OR Apache-2.0",
    "Zlib OR Apache-2.0 OR MIT",
    "MIT OR Apache-2.0 OR Zlib",
    "MIT OR Zlib OR Apache-2.0",
    "BSD-2-Clause OR Apache-2.0 OR MIT",
    "BSD-3-Clause OR Apache-2.0",
    "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
    "Apache-2.0 AND MIT",
    "(MIT OR Apache-2.0) AND Unicode-3.0",
    "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0",
];
// Published MIT crates missing the monorepo's top-level grant.
// https://github.com/madsmtm/objc2/blob/4fc083f1c6d6784577e38b0ee8dbd344481e2fd2/LICENSE.txt
const APPLE: &[(&str, &str)] = &[
    ("block2", "0.5.1"),
    ("dispatch", "0.2.0"),
    ("objc-sys", "0.3.5"),
    ("objc2", "0.5.3"),
    ("objc2", "0.6.5"),
    ("objc2-app-kit", "0.2.2"),
    ("objc2-encode", "4.1.0"),
    ("objc2-foundation", "0.2.2"),
    ("objc2-foundation", "0.3.2"),
];
const FONTS: &[(&str, &str)] = &[
    (
        "Hack-Regular.txt",
        "Hack Regular (Source Foundry Authors and Bitstream)",
    ),
    (
        "OFL.txt",
        "Noto Emoji Regular\nCopyright 2013 Google Inc. All Rights Reserved.",
    ),
    (
        "UFL.txt",
        "Ubuntu Light\nCopyright 2011 Canonical Ltd.  Licensed under the Ubuntu Font Licence 1.0",
    ),
    (
        "emoji-icon-font-mit-license.txt",
        "Emoji Icon Font (John Slegers)",
    ),
];
// Review source XML separately from the generated Rust bindings.
const WAYLAND: &[(&str, &str)] = &[
    (
        "wayland-client",
        "4de9d810f3eff3fb3b0bbf92a5da1dce2e00b94995ac2ed7d8a429e186b73128",
    ),
    (
        "wayland-protocols",
        "fa742690eea78708dc1cd3e6d5ae85baadf7f732f5a7c0dc9852b255e0bfc7ec",
    ),
    (
        "wayland-protocols-experimental",
        "e17cc2303a8af3bb80fcda6bc10ea39a8cdd9a9587b0335c1416d38ccd1186b0",
    ),
    (
        "wayland-protocols-misc",
        "991129b8c8102450908d3be5d767d6b7ed0cd9e2c0b15775f865abbf7d908410",
    ),
    (
        "wayland-protocols-plasma",
        "a5f010a0bc82b80c2dde82d3f6325bb41f218720b6a76d694742121596426e70",
    ),
    (
        "wayland-protocols-wlr",
        "52af8902331c0f8158418d6002508e0cb45a6a78d1b771774b0c0e89e7c8a878",
    ),
];

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    manifest_path: PathBuf,
    #[serde(default)]
    authors: Vec<String>,
    repository: Option<String>,
}

#[derive(Deserialize)]
struct Metadata {
    workspace_members: BTreeSet<String>,
    packages: Vec<Package>,
}

fn select(tree: &str, meta: Metadata) -> Result<Vec<Package>> {
    let mut wanted = BTreeSet::new();
    for line in tree.lines().filter(|s| !s.is_empty()) {
        let mut fields = line.split_whitespace();
        wanted.insert((
            fields.next().context("crate name")?.to_owned(),
            fields.next().context("version")?.to_owned(),
        ));
    }
    let mut packages = BTreeMap::new();
    for p in meta.packages {
        let key = (p.name.clone(), format!("v{}", p.version));
        if wanted.contains(&key) {
            ensure!(
                packages.insert(key, p).is_none(),
                "ambiguous package source"
            );
        }
    }
    ensure!(
        !packages.is_empty() && packages.len() == wanted.len(),
        "missing dependency metadata"
    );
    Ok(packages
        .into_values()
        .filter(|p| !meta.workspace_members.contains(&p.id))
        .collect())
}

fn document(path: impl AsRef<Path>) -> Result<String> {
    let text = String::from_utf8(read(path)?)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let text = text.trim_start_matches('\u{feff}').trim();
    ensure!(!text.is_empty(), "empty notice");
    Ok(text.to_owned())
}

fn companion(packages: &[Package], name: &str, license: &str) -> Result<String> {
    let mut matches = packages
        .iter()
        .filter(|p| p.name == name && p.license.as_deref() == Some(license));
    let pkg = matches.next().context("missing companion license")?;
    ensure!(matches.next().is_none(), "ambiguous companion license");
    document(pkg.manifest_path.with_file_name("LICENSE"))
}

fn protocols(
    root: &Path,
    name: &str,
    version: &str,
    docs: &mut Documents,
    pins: &[(&str, &str)],
) -> Result<()> {
    let mut files = BTreeMap::new();
    for e in walkdir::WalkDir::new(root) {
        let e = e?;
        if e.path().extension().is_some_and(|e| e == "xml") {
            files.insert(
                e.path()
                    .strip_prefix(root)?
                    .to_str()
                    .context("protocol filename")?
                    .replace('\\', "/"),
                e.into_path(),
            );
        }
    }
    let mut hash = Sha256::new();
    for (path, file) in files {
        let bytes = read(file)?;
        hash.update(&path);
        hash.update([0]);
        hash.update(&bytes);
        hash.update([0]);
        let xml = roxmltree::Document::parse(std::str::from_utf8(&bytes)?)?;
        if let Some(text) = xml
            .root_element()
            .children()
            .find(|c| c.has_tag_name("copyright"))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            docs.insert(path, text.into());
        }
    }
    let digest = format!("{:x}", hash.finalize());
    ensure!(
        pins.contains(&(name, &digest)),
        "review changed XML inputs for {name} {version}"
    );
    if name == "wayland-protocols" {
        docs.insert(
            "protocols/COPYING".into(),
            document(root.join("protocols/COPYING"))?,
        );
    }
    if name == "wayland-protocols-plasma" {
        for file in [
            "COPYING.LIB",
            "LICENSES/BSD-3-Clause.txt",
            "LICENSES/MIT.txt",
            "LICENSES/MIT-CMU.txt",
            "LICENSES/LGPL-2.1-or-later.txt",
        ] {
            let path = format!("plasma-wayland-protocols/{file}");
            docs.insert(path.clone(), document(root.join(path))?);
        }
    }
    docs.insert("Wayland protocol sources".into(),format!("Source XML used to generate the Rust bindings is available in the unmodified crate at https://crates.io/api/v1/crates/{name}/{version}/download\nThe following protocol notices are independent of the Rust crate license."));
    Ok(())
}

fn collect(p: &Package, all: &[Package]) -> Result<Documents> {
    let name = p.name.as_str();
    let version = p.version.as_str();
    let license = p.license.as_deref().context("missing declaration")?;
    ensure!(
        REVIEWED.contains(&license),
        "unreviewed license {license} for {name}"
    );
    let root = p.manifest_path.parent().context("manifest root")?;
    let mut files = fs::read_dir(root)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    let mut docs = Documents::new();
    for path in files {
        let file = path.file_name().unwrap().to_string_lossy();
        let upper = file.to_uppercase();
        if path.is_file()
            && [
                "LICENSE",
                "LICENCE",
                "COPYING",
                "NOTICE",
                "COPYRIGHT",
                "UNLICENSE",
            ]
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        {
            docs.insert(file.into_owned(), document(path)?);
        }
    }
    if docs.is_empty() {
        let (label, text) = if name == "clipboard-win" && license == "BSL-1.0" {
            let boost = companion(all, "error-code", "BSL-1.0")?;
            ensure!(
                boost.contains("Boost Software License - Version 1.0"),
                "invalid Boost license"
            );
            ("Boost Software License 1.0", boost)
        } else if license.contains("Apache-2.0")
            && (!license.contains(" AND ") || name == "epaint_default_fonts")
        {
            (
                "Apache-2.0",
                document(concat!(env!("CARGO_MANIFEST_DIR"), "/../LICENSE"))?,
            )
        } else if name == "zbus_xml" && version == "4.0.0" {
            ("MIT (zbus project)", companion(all, "zbus", "MIT")?)
        } else if APPLE.contains(&(name, version)) {
            let grant = companion(all, "nng", "MIT")?;
            let start = grant
                .find("Permission is hereby granted")
                .context("invalid MIT license")?;
            (
                "MIT",
                format!(
                    "MIT License\n\nCopyright (c) Steven Sheldon\n\n{}",
                    &grant[start..]
                ),
            )
        } else {
            bail!("no license text for {name} {version}")
        };
        docs.insert(label.into(), text);
    }
    for (pkg, path) in [
        ("nng-sys", "nng/LICENSE.txt"),
        ("tracing-core", "src/spin/LICENSE"),
    ] {
        if name == pkg {
            docs.insert(path.into(), document(root.join(path))?);
        }
    }
    if name == "wayland-client" || name.starts_with("wayland-protocols") {
        ensure!(
            name != "wayland-protocols-misc"
                || all.iter().any(|p| p.name == "wayland-protocols-plasma"),
            "missing KDE license"
        );
        protocols(root, name, version, &mut docs, WAYLAND)?;
    }
    if name == "epaint_default_fonts" {
        let fonts = fs::read_dir(root.join("fonts"))?
            .map(|f| f.map(|f| f.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        ensure!(
            version == "0.31.1"
                && fonts
                    .iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "txt"))
                    .count()
                    == FONTS.len(),
            "review changed fonts"
        );
        for (file, credit) in FONTS {
            let path = format!("fonts/{file}");
            docs.insert(
                path.clone(),
                format!("{credit}\n\n{}", document(root.join(path))?),
            );
        }
    }
    ensure!(
        !license.contains("Unicode-3.0") || docs.values().any(|s| s.contains("UNICODE LICENSE V3")),
        "missing Unicode notice for {name}"
    );
    Ok(docs)
}

pub fn generate(target: &str) -> Result<String> {
    super::native::platform(target)?;
    let tree = output(Command::new("cargo").args([
        "tree",
        "-p",
        "boardproof-native",
        "--features",
        "native",
        "--locked",
        "--edges",
        "normal",
        "--target",
        target,
        "--prefix",
        "none",
        "--format",
        "{p} {l}",
    ]))?;
    let metadata = output(Command::new("cargo").args([
        "metadata",
        "--filter-platform",
        target,
        "--locked",
        "--format-version",
        "1",
        "--features",
        "boardproof-native/native",
    ]))?;
    let packages = select(&tree, serde_json::from_str(&metadata)?)?;
    let mut out =
        format!("BoardProof native PCB Editor plugin\nThird-party notices for {target}\n\n");
    let mut references = IndexMap::<String, Vec<String>>::new();
    for p in &packages {
        let label = format!("{} {}", p.name, p.version);
        writeln!(
            out,
            "{label}  |  {}",
            p.license.as_deref().context("missing license")?
        )?;
        if !p.authors.is_empty() {
            writeln!(out, "    {}", p.authors.join(", "))?;
        }
        if let Some(repo) = &p.repository {
            writeln!(out, "    {repo}")?;
        }
        for (file, text) in collect(p, &packages)? {
            references
                .entry(text)
                .or_default()
                .push(format!("{label} / {file}"));
        }
    }
    for (text, uses) in references {
        writeln!(out, "\n{}\n{}\n\n{text}", "=".repeat(72), uses.join("\n"))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn make(root: &Path, name: &str, license: &str) -> Package {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        Package {
            id: name.into(),
            name: name.into(),
            license: Some(license.into()),
            manifest_path: dir.join("Cargo.toml"),
            version: "0.31.1".into(),
            authors: vec![],
            repository: None,
        }
    }

    #[test]
    fn select_only_normal_external_edges() -> Result<()> {
        let tmp = tempdir()?;
        let mk = |name| make(tmp.path(), name, "MIT");
        let tree = "workspace v0.31.1\nprod v0.31.1\nprod v0.31.1 (*)";
        let meta = |packages| Metadata {
            workspace_members: BTreeSet::from(["workspace".into()]),
            packages,
        };
        let selected = select(tree, meta(vec![mk("workspace"), mk("prod"), mk("dev")]))?;
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].name, "prod");
        assert!(select(tree, meta(vec![mk("workspace")])).is_err());
        assert!(select(tree, meta(vec![mk("workspace"), mk("prod"), mk("prod")])).is_err());
        Ok(())
    }

    #[test]
    fn missing_license_or_unreviewed_declaration_blocks_packaging() -> Result<()> {
        let dir = tempdir()?;
        for license in ["MIT", "unknown", "Apache-2.0 AND MIT"] {
            let mut pkg = make(dir.path(), "new-crate", license);
            assert!(collect(&pkg, &[]).is_err());
            pkg.license = None;
            assert!(collect(&pkg, &[]).is_err());
        }
        let optional = make(dir.path(), "optional", "Apache-2.0 OR MIT");
        assert!(collect(&optional, &[])?["Apache-2.0"].contains("Apache License"));
        Ok(())
    }

    #[test]
    fn windows_companion_must_supply_boost() -> Result<()> {
        let tmp = tempdir()?;
        let clip = make(tmp.path(), "clipboard-win", "BSL-1.0");
        let companion = make(tmp.path(), "error-code", "BSL-1.0");
        assert!(collect(&clip, &[]).is_err());
        write(
            companion.manifest_path.with_file_name("LICENSE"),
            "Boost Software License - Version 1.0",
        )?;
        assert!(collect(&clip, &[companion])?.contains_key("Boost Software License 1.0"));
        Ok(())
    }

    #[test]
    fn packaged_fonts_and_unicode_are_reviewed() -> Result<()> {
        let tmp = tempdir()?;
        let fonts = make(
            tmp.path(),
            "epaint_default_fonts",
            "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0",
        );
        let dir = fonts.manifest_path.with_file_name("fonts");
        for (file, _) in FONTS {
            write(dir.join(file), "text")?;
        }
        let docs = collect(&fonts, &[])?;
        for (file, credit) in FONTS {
            assert!(docs[&format!("fonts/{file}")].contains(credit));
        }
        write(dir.join("extra.txt"), "other")?;
        assert!(collect(&fonts, &[]).is_err());
        let unicode = make(
            tmp.path(),
            "unicode-ident",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
        );
        write(unicode.manifest_path.with_file_name("LICENSE"), "MIT")?;
        assert!(collect(&unicode, &[]).is_err());
        write(
            unicode.manifest_path.with_file_name("LICENSE-UNICODE"),
            "UNICODE LICENSE V3",
        )?;
        collect(&unicode, &[])?;
        Ok(())
    }

    #[test]
    fn retain_nested_attributions() -> Result<()> {
        let tmp = tempdir()?;
        for (name, path) in [
            ("tracing-core", "src/spin/LICENSE"),
            ("nng-sys", "nng/LICENSE.txt"),
        ] {
            let pkg = make(tmp.path(), name, "MIT");
            write(pkg.manifest_path.with_file_name("LICENSE"), "MIT")?;
            assert!(collect(&pkg, &[]).is_err());
            write(tmp.path().join(name).join(path), "credits")?;
            assert_eq!(collect(&pkg, &[])?[path], "credits");
        }
        Ok(())
    }

    #[test]
    fn protocols_preserve_independent_notices_and_reject_changed_xml() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        let name = "wayland-protocols-plasma";
        let xml = "<protocol><copyright><![CDATA[KDE credits]]></copyright></protocol>";
        write(root.join("protocol.xml"), xml)?;
        for f in [
            "COPYING.LIB",
            "LICENSES/BSD-3-Clause.txt",
            "LICENSES/MIT.txt",
            "LICENSES/MIT-CMU.txt",
            "LICENSES/LGPL-2.1-or-later.txt",
        ] {
            write(root.join("plasma-wayland-protocols").join(f), f)?;
        }
        let hash = sha(format!("protocol.xml\0{xml}\0"));
        let pins = [(name, hash.as_str())];
        let mut docs = Documents::new();
        protocols(root, name, "1.0", &mut docs, &pins)?;
        assert_eq!(docs["protocol.xml"], "KDE credits");
        assert!(docs.contains_key("plasma-wayland-protocols/LICENSES/LGPL-2.1-or-later.txt"));
        assert!(docs["Wayland protocol sources"].contains("wayland-protocols-plasma/1.0/download"));
        write(root.join("protocol.xml"), "<protocol/>")?;
        assert!(protocols(root, name, "1.0", &mut docs, &pins).is_err());
        Ok(())
    }
}
