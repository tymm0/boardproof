use crate::{KicadLoadError as Error, normalize_posix_path, pcb, schematic, syntax::*};
use boardproof_ir::{CustomRule, DesignGraph, Net, ProjectSettings, Properties, link_domains};
use boardproof_sexpr::{ParseError, Span, parse, parse_mm_to_nm};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadMode {
    All,
    Board,
    Schematic,
}

pub(super) fn read(path: &Path) -> Result<String, Error> {
    fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.into(),
        source,
    })
}
pub(super) fn syntax_error(path: &Path, source: ParseError) -> Error {
    Error::SExpr {
        path: path.into(),
        source,
    }
}

pub(super) struct SheetDirectory<'a> {
    directory: &'a Path,
    canonical: PathBuf,
}

fn canonicalize(path: &Path) -> Result<PathBuf, Error> {
    fs::canonicalize(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })
}

impl<'a> SheetDirectory<'a> {
    pub(super) fn new(directory: &'a Path) -> Result<Self, Error> {
        let canonical = canonicalize(if directory.as_os_str().is_empty() {
            Path::new(".")
        } else {
            directory
        })?;
        Ok(Self {
            directory,
            canonical,
        })
    }

    /// Resolve the identity used for reads and the spelling used in diagnostics.
    pub(super) fn resolve(&self, file: &Path) -> Result<(PathBuf, PathBuf), Error> {
        let canonical = canonicalize(file)?;
        let local = canonical
            .strip_prefix(&self.canonical)
            .map_err(|_| Error::SheetOutsideProject { path: file.into() })?;
        let display = self.directory.join(local);
        Ok((canonical, display))
    }
}
fn entry(target: &Path) -> Result<PathBuf, Error> {
    if !target.try_exists().map_err(|source| Error::Io {
        path: target.into(),
        source,
    })? {
        return Err(Error::TargetNotFound {
            path: target.into(),
        });
    }
    if target.is_file() {
        return Ok(target.into());
    }
    let io = |source| Error::Io {
        path: target.into(),
        source,
    };
    let mut files = Vec::new();
    for item in fs::read_dir(target).map_err(io)? {
        let p = item.map_err(io)?.path();
        if p.is_file() {
            files.push(p);
        }
    }
    files.sort();
    for ext in ["kicad_pro", "kicad_pcb", "kicad_sch", "sch", "brd", "pro"] {
        let matches: Vec<_> = files
            .iter()
            .filter(|p| {
                p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            })
            .collect();
        match matches.as_slice() {
            [] => {}
            [p] => return Ok((*p).clone()),
            _ => {
                return Err(Error::Ambiguous {
                    path: target.into(),
                    candidates: matches
                        .iter()
                        .map(|p| normalize_posix_path(p))
                        .collect::<Vec<_>>()
                        .join(", "),
                });
            }
        }
    }
    Err(Error::UnsupportedTarget {
        path: target.into(),
    })
}
fn items(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}
fn string(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}
fn fields(v: Option<&Value>) -> Properties {
    v.and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), string(v)))
        .collect()
}
fn settings(v: &Value) -> ProjectSettings {
    ProjectSettings {
        text_variables: fields(v.get("text_variables")),
        bus_aliases: v
            .pointer("/schematic/bus_aliases")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    items(Some(v))
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                )
            })
            .collect(),
        net_classes: items(v.pointer("/net_settings/classes"))
            .filter_map(|c| Some((c.get("name")?.as_str()?.into(), fields(Some(c)))))
            .collect(),
        net_class_assignments: v
            .pointer("/net_settings/netclass_assignments")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, value)| {
                (
                    name.clone(),
                    value
                        .as_str()
                        .into_iter()
                        .chain(items(Some(value)).filter_map(Value::as_str))
                        .map(str::to_owned)
                        .collect(),
                )
            })
            .collect(),
        net_class_patterns: items(v.pointer("/net_settings/netclass_patterns"))
            .filter_map(|p| {
                Some((
                    p.get("pattern")?.as_str()?.into(),
                    p.get("netclass")?.as_str()?.into(),
                ))
            })
            .collect(),
        board_design_settings: fields(v.pointer("/board/design_settings")),
        variants: items(v.pointer("/schematic/variants"))
            .filter_map(|v| v.as_str().or_else(|| v.get("name")?.as_str()))
            .map(str::to_owned)
            .collect(),
        erc_exclusions: items(v.pointer("/erc/erc_exclusions"))
            .map(string)
            .collect(),
        drc_exclusions: items(v.pointer("/board/design_settings/drc_exclusions"))
            .map(string)
            .collect(),
        custom_rules: vec![],
    }
}
fn rules(source: &str) -> Result<Vec<CustomRule>, ParseError> {
    let doc = parse(source)?;
    let mut roots = doc.roots();
    if !roots
        .next()
        .is_some_and(|n| n.is_list("version") && scalar(n, 0) == Some("1"))
    {
        return Err(ParseError::at(
            Span::new(1, 1, 0),
            "expected custom rule file (version 1)",
        ));
    }
    roots
        .filter(|r| r.is_list("rule"))
        .map(|r| {
            Ok(CustomRule {
                name: text_arg(r, 0)?.into(),
                condition: value(r, "condition").map(str::to_owned),
                constraints: r
                    .children()
                    .filter(|n| n.is_list("constraint"))
                    .map(|n| n.raw().into())
                    .collect(),
            })
        })
        .collect()
}

pub fn load_design(
    target: &Path,
    mode: LoadMode,
    variant: Option<&str>,
) -> Result<DesignGraph, Error> {
    let file = entry(target)?;
    let ext = file
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "sch" | "brd" | "pro") {
        return Err(syntax_error(
            &file,
            ParseError::at(Span::new(1, 1, 0), "unsupported legacy KiCad design format"),
        ));
    }
    if !matches!(ext.as_str(), "kicad_pcb" | "kicad_pro" | "kicad_sch") {
        return Err(Error::UnsupportedTarget { path: file });
    }
    let sibling = |e: &str| {
        if e == ext {
            file.clone()
        } else {
            file.with_extension(e)
        }
    };
    let pro = sibling("kicad_pro");
    let dir = file.parent().unwrap_or(Path::new("."));
    let project = if pro.is_file() {
        serde_json::from_str::<serde_json::Map<String, Value>>(&read(&pro)?)
            .map(Value::Object)
            .map_err(|source| Error::Project {
                path: pro.clone(),
                source,
            })?
    } else {
        Value::Null
    };
    let board = sibling("kicad_pcb");
    let has_board = mode != LoadMode::Schematic && board.is_file();
    let mut g = if has_board {
        pcb::decode(&read(&board)?, normalize_posix_path(&board))
            .map_err(|e| syntax_error(&board, e))?
    } else {
        let mut g = DesignGraph::default();
        g.metadata.entry = normalize_posix_path(&file);
        g
    };
    g.settings = settings(&project);
    g.external_fillets = project
        .pointer("/board/design_settings/zones_allow_external_fillets")
        .and_then(Value::as_bool);
    g.zone_arc_error_nm = project
        .pointer("/board/design_settings/rules/max_error")
        .and_then(|v| parse_mm_to_nm(&v.to_string()).ok())
        .filter(|&v| v >= 0);
    let dru = sibling("kicad_dru");
    if dru.is_file() {
        g.settings.custom_rules = rules(&read(&dru)?).map_err(|e| syntax_error(&dru, e))?;
    }
    let requested = variant.unwrap_or("default");
    g.metadata.variant = if requested.eq_ignore_ascii_case("default") {
        "default".to_owned()
    } else {
        g.settings
            .variants
            .iter()
            .find(|v| v.eq_ignore_ascii_case(requested))
            .cloned()
            .ok_or_else(|| Error::UnknownVariant {
                requested: requested.into(),
                available: std::iter::once("default")
                    .chain(g.settings.variants.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(", "),
            })?
    };
    if mode != LoadMode::Board {
        let directory = SheetDirectory::new(dir)?;
        let mut roots = BTreeMap::new();
        for row in items(project.pointer("/schematic/top_level_sheets")) {
            if let Some(f) = row.get("filename").and_then(Value::as_str) {
                roots.insert(
                    directory.resolve(&dir.join(f))?.1,
                    row.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                );
            }
        }
        let main = sibling("kicad_sch");
        if main.is_file() {
            roots.insert(directory.resolve(&main)?.1, String::new());
        }
        schematic::load(
            &directory,
            roots,
            file.file_stem().and_then(|s| s.to_str()).unwrap_or(""),
            has_board,
            &mut g,
        )?;
    }
    if has_board && g.metadata.kicad_version_detected == "7" {
        g.warnings.push(format!(
            "{} uses the KiCad 7 file format (best effort)",
            g.metadata.entry
        ));
    }
    link_domains(&mut g, has_board);
    for name in g
        .components
        .iter()
        .flat_map(|c| c.pins.iter().map(|p| &p.net))
        .chain(g.pads.iter().filter_map(|p| p.net.as_ref()))
        .chain(g.tracks.iter().filter_map(|t| t.net.as_ref()))
        .chain(g.zones.iter().filter_map(|z| z.net.as_ref()))
        .chain(g.copper_graphics.iter().filter_map(|v| v.net.as_ref()))
        .chain(g.vias.iter().filter_map(|v| v.net.as_ref()))
    {
        g.nets
            .entry(name.clone())
            .or_insert_with(|| Net::classify(name));
    }
    Ok(g)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captures_rule_context_and_project_assignments() {
        let project = serde_json::json!({
            "net_settings": {"classes":[{"name":"HV","clearance":0.5}],
                "netclass_patterns":[{"pattern":"HV*","netclass":"HV"}],
                "netclass_assignments":{"VPP":["HV","Unswitched"]}},
            "erc":{"erc_exclusions":["approved"]},
            "board":{"design_settings":{"drc_exclusions":["accepted"]}}
        });
        let settings = settings(&project);
        assert_eq!(settings.net_classes["HV"]["clearance"], "0.5");
        assert_eq!(settings.net_class_assignments["VPP"], ["HV", "Unswitched"]);
        assert_eq!(settings.net_class_patterns, [("HV*".into(), "HV".into())]);
        assert_eq!(settings.erc_exclusions, ["approved"]);
        assert_eq!(settings.drc_exclusions, ["accepted"]);
        let rules = rules(r#"(version 1) (rule "guard" (condition "A.NetClass == 'HV'") (constraint clearance (min 0.5mm)))"#).unwrap();
        assert_eq!(rules[0].name, "guard");
        assert_eq!(rules[0].constraints, ["(constraint clearance (min 0.5mm))"]);
    }
}
