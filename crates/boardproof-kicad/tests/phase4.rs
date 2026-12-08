use boardproof_ir::{
    CopperEdge, Feature, PointNm as P, SpatialIndex, SyncIssue, geometry::contains,
};
use boardproof_kicad::{LoadMode, load_design, load_target};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn fixture(case: &str, file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/compat")
        .join(case)
        .join(file)
}

#[test]
fn sheet_instances_power_domains_and_shared_labels() {
    for (case, names) in [
        ("kicad8_hierarchical_multi_instance", ["RAIL1", "RAIL2"]),
        ("kicad10_local_pwr_precedence", ["SUPPLY", "/Peer/VLOCAL"]),
        ("kicad10_multi_root_sheets", ["SUPPLY", "SUPPLY"]),
    ] {
        let g = load_target(&fixture(case, "main.kicad_sch")).unwrap();
        let pins: BTreeMap<_, _> = g
            .components
            .iter()
            .filter(|c| c.on_board)
            .map(|c| (c.reference.as_str(), c.pins[0].net.as_str()))
            .collect();
        assert_eq!(
            pins,
            BTreeMap::from([("R1", names[0]), ("R2", names[1])]),
            "{case}"
        );
        assert_eq!(g.schematic_files.len(), 2);
    }
}

#[test]
fn harness_bus_members_match_kicad_pin_maps() {
    let g = load_target(&fixture("kicad9_harness_buses", "main.kicad_sch")).unwrap();
    // Pin memberships independently exported by KiCad 10.0.8.
    assert_eq!(g.components.len(), 2);
    for component in &g.components {
        let scope = if component.reference == "J1" {
            "/"
        } else {
            "/Breakout/"
        };
        let expected = [
            "DATA0",
            "DATA4",
            "ADDR0",
            "DP",
            "DM",
            "USB",
            "V[min..max]",
            "USB_VBUS",
        ];
        assert_eq!(component.pins.len(), expected.len());
        for pin in &component.pins {
            let index = pin.number.parse::<usize>().unwrap() - 1;
            assert_eq!(
                pin.net,
                format!("{}{}", if index < 5 { "/" } else { scope }, expected[index])
            );
        }
    }
}

#[test]
fn shared_trunk_never_cross_connects_vector_names_or_slice_offsets() {
    let project = tempfile::tempdir().unwrap();
    let entry = project.path().join("main.kicad_sch");
    for name in ["main", "breakout"] {
        let file = format!("{name}.kicad_sch");
        let original = std::fs::read_to_string(fixture("kicad9_harness_buses", &file)).unwrap();
        std::fs::write(
            project.path().join(file),
            original.replace("{DATA[0..7] ADDR[0..3]}", "DATA[7..0]"),
        )
        .unwrap();
    }
    let source = std::fs::read_to_string(&entry).unwrap();
    let unlabelled = source
        .lines()
        .filter(|line| !line.contains("(label \"DATA4\""))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&entry, unlabelled).unwrap();
    let g = load_target(&entry).unwrap();
    let j1 = g.components.iter().find(|c| c.reference == "J1").unwrap();
    assert!(
        j1.pins
            .iter()
            .find(|p| p.number == "2")
            .unwrap()
            .net
            .starts_with("unconnected-")
    );
    for labels in [["DATA[4..7]", "ADDR[0..3]"], ["ADDR[0..3]", "DATA[4..7]"]] {
        let labels = labels
            .map(|name| format!(r#"(label "{name}" (at 50 15 0) (effects (font (size 1 1))))"#))
            .join("\n");
        std::fs::write(
            &entry,
            source.replace("(sheet_instances", &format!("{labels}\n(sheet_instances")),
        )
        .unwrap();
        let g = load_target(&entry).unwrap();
        let j1 = g.components.iter().find(|c| c.reference == "J1").unwrap();
        for (pin, name) in [("1", "/DATA0"), ("2", "/DATA4"), ("3", "/ADDR0")] {
            assert_eq!(j1.pins.iter().find(|p| p.number == pin).unwrap().net, name);
        }
    }
}

#[test]
fn bom_preserves_a_linked_board_and_schematic() {
    let temp = tempfile::tempdir().unwrap();
    let source = |ext| {
        std::fs::read_to_string(fixture(
            "kicad9_tiny_tapeout_root_path",
            &format!("main.{ext}"),
        ))
        .unwrap()
    };
    let project = temp.path().join("main.kicad_sch");
    let load = |prefix: &str| {
        for ext in ["kicad_sch", "kicad_pcb"] {
            std::fs::write(
                project.with_extension(ext),
                format!("{prefix}{}", source(ext)),
            )
            .unwrap();
        }
        serde_json::to_value(load_target(&project).unwrap()).unwrap()
    };
    assert_eq!(load(""), load("\u{feff}"));
}

#[test]
fn pcb_and_schematic_detect_later_kicad_10_saves_consistently() {
    let d = tempfile::tempdir().unwrap();
    for (name, original, old_stamp) in [
        (
            "board.kicad_pcb",
            include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb"),
            "20260206",
        ),
        (
            "main.kicad_sch",
            include_str!(
                "../../../tests/fixtures/compat/kicad10_stm32_pin_functions/main.kicad_sch"
            ),
            "20260101",
        ),
    ] {
        let path = d.path().join(name);
        for (generator, expected) in [("10.1", "10"), ("11.0", "unknown"), ("", "unknown")] {
            let header = if generator.is_empty() {
                String::new()
            } else {
                format!("(generator_version \"{generator}\")")
            };
            let version = original
                .replace("(generator_version \"10.0\")", "")
                .replace(
                    &format!("(version {old_stamp})"),
                    &format!("(version 20260401) {header}"),
                );
            std::fs::write(&path, version).unwrap();
            assert_eq!(
                load_target(&path).unwrap().metadata.kicad_version_detected,
                expected
            );
        }
    }
}

#[test]
fn variants_resolve_before_classification_and_linking() {
    let path = fixture("kicad10_variants_dnp_board", "main.kicad_pro");
    let base = load_target(&path).unwrap();
    let altered = load_design(&path, LoadMode::All, Some("Prototype")).unwrap();
    assert_eq!(altered.components[0].footprint, Some(0));
    assert!(altered.sync_issues.is_empty());
    let r = &altered.components[0];
    assert!(base.components[0].fitted);
    assert!(r.on_board && !r.fitted);
    assert_eq!(r.value.resistance_ohm, Some(10000.));
    assert_eq!(r.source_line, Some(7));
    assert_eq!(altered.settings.variants, ["Prototype"]);
}

#[test]
fn active_project_instance_wins_in_either_record_order() {
    let temp = tempfile::tempdir().unwrap();
    let fixture_file = |f| fixture("kicad8_hierarchical_multi_instance", f);
    let root = temp.path().join("main.kicad_sch");
    std::fs::copy(fixture_file("main.kicad_sch"), &root).unwrap();
    let channel = std::fs::read_to_string(fixture_file("channel.kicad_sch")).unwrap();
    let doc = boardproof_sexpr::parse(&channel).unwrap();
    let symbol = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .find(|n| n.is_list("symbol"))
        .unwrap();
    let record = symbol
        .children()
        .find(|n| n.is_list("instances"))
        .unwrap()
        .children()
        .nth(1)
        .unwrap()
        .raw();
    let old = record
        .replace("\"main\"", "\"old\"")
        .replace("(reference \"R", "(reference \"R9");
    let active = record.replace("\"main\"", "\"\"");
    let named = record.replace("(reference \"R", "(reference \"R2");
    for (records, expected) in [
        (vec![&old, &active], ["R1", "R2"]),
        (vec![&active, &old], ["R1", "R2"]),
        (vec![&old, &active, &named], ["R21", "R22"]),
        (vec![&named, &active, &old], ["R21", "R22"]),
    ] {
        let records = records
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(
            temp.path().join("channel.kicad_sch"),
            channel.replace(record, &records),
        )
        .unwrap();
        let g = load_target(&root).unwrap();
        let mut refs = g
            .components
            .iter()
            .map(|c| c.reference.as_str())
            .collect::<Vec<_>>();
        refs.sort_unstable();
        assert_eq!(refs, expected);
    }
}

#[test]
fn population_flags_resolve_per_path_and_variant_and_propagate_through_sheets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("main.kicad_sch");
    let main = std::fs::read_to_string(fixture(
        "kicad8_hierarchical_multi_instance",
        "main.kicad_sch",
    ))
    .unwrap();
    let channel = std::fs::read_to_string(fixture(
        "kicad8_hierarchical_multi_instance",
        "channel.kicad_sch",
    ))
    .unwrap();
    std::fs::write(
        root.with_extension("kicad_pro"),
        r#"{"schematic":{"variants":[{"name":"Prototype"}]}}"#,
    )
    .unwrap();
    let path_flags = "(dnp yes) (on_board no) (in_bom no) (variant (name \"Prototype\") (dnp no) (on_board yes) (in_bom yes))";
    for (root_text, child_text) in [
        (
            main.replace("(page \"2\")", &format!("(page \"2\") {path_flags}")),
            channel.clone(),
        ),
        (
            main.clone(),
            channel.replace(
                "(reference \"R1\")",
                &format!("(reference \"R1\") {path_flags}"),
            ),
        ),
    ] {
        std::fs::write(&root, root_text).unwrap();
        std::fs::write(temp.path().join("channel.kicad_sch"), child_text).unwrap();
        for (variant, included) in [(None, false), (Some("Prototype"), true)] {
            let graph = load_design(&root, LoadMode::Schematic, variant).unwrap();
            for c in &graph.components {
                let present = c.reference == "R2" || included;
                assert_eq!(
                    (c.fitted, c.on_board, c.exclude_from_bom),
                    (present, present, !present)
                );
            }
        }
    }
}

#[test]
fn normalized_links_and_net_equivalence_detect_splits() {
    let target = fixture("kicad9_tiny_tapeout_root_path", "main.kicad_pcb");
    let mut graph = load_target(&target).unwrap();
    assert!(graph.sync_issues.is_empty());
    assert_eq!(graph.components[0].footprint, Some(0));
    graph.pads[0].net = Some("another".into());
    boardproof_ir::link_domains(&mut graph, true);
    assert_eq!(
        graph.sync_issues,
        ["R1", "R2"].map(|r| SyncIssue::PinMismatch {
            reference: r.into(),
            number: "1".into()
        })
    );
    let pcb = load_design(&target, LoadMode::Board, None).unwrap();
    assert!(pcb.schematic_files.is_empty() && pcb.sync_issues.is_empty());
    let sch = load_design(&target, LoadMode::Schematic, None).unwrap();
    assert!(sch.pads.is_empty() && sch.sync_issues.is_empty());
}

#[test]
fn layer_contours_drills_masks_and_physical_graph() {
    let graph = load_target(&fixture("kicad9_zones_and_teardrops", "board.kicad_pcb")).unwrap();
    let p = &graph.pads[0];
    assert_eq!(p.geometry_on("In2.Cu").unwrap().shape, "oval");
    assert_eq!(p.geometry_on("B.Cu").unwrap().offset_nm.x, -100_000);
    assert_eq!(p.geometry_on("F.Cu").unwrap().offset_nm.x, 200_000);
    let test = P::new(10_800_000, 10_000_000);
    assert!(contains(p.copper_on("F.Cu").unwrap(), test));
    assert!(!contains(p.copper_on("B.Cu").unwrap(), test));
    assert!(contains(&p.hole, p.center));
    assert!(contains(
        &p.mask_openings["F.Mask"],
        P::new(11_225_000, 10_000_000)
    ));
    assert_eq!(p.source_line, Some(6));
    assert_eq!(graph.zones[0].teardrop_type.as_deref(), Some("padvia"));
    assert_eq!(
        graph.zones[0].state,
        boardproof_ir::FillState::UncachedTeardrop
    );
    assert!(graph.zones[0].polygons.is_empty());
    assert!(!graph.zones[0].outline.is_empty());
    assert_eq!(graph.board_outline.regions[0].len(), 2);
    assert_eq!(graph.silkscreen.len(), 1);
    let spatial = SpatialIndex::build(&graph).unwrap();
    assert_eq!(spatial.drills_in_box(p.center, p.center), [Feature::Pad(0)]);
    let via = &graph.vias[0];
    assert!(
        !spatial
            .query("In1.Cu", [via.center].into_iter())
            .iter()
            .any(|&id| spatial.surfaces[id].feature == Feature::Via(0))
    );
    assert!(
        spatial.physical_nets["GND"]
            .edge_weights()
            .any(|w| matches!(
                w,
                CopperEdge::Track {
                    width_nm: 300000,
                    thickness_nm: 35000,
                    ..
                }
            ))
    );
}

#[test]
fn extended_pin_mapping_and_waiver_properties() {
    let path = fixture("kicad10_extended_tokens", "main.kicad_sch");
    let graph = load_target(&path).unwrap();
    let component = graph
        .components
        .iter()
        .find(|c| c.reference == "R1")
        .unwrap();
    assert_eq!(
        component
            .pins
            .iter()
            .map(|p| p.number.as_str())
            .collect::<Vec<_>>(),
        ["1", "2", "3", "4"]
    );
    assert!(component.pins.iter().all(|p| p.net == "BUS_PWR"));
    let waiver = component.inline_waiver.as_ref().unwrap();
    assert_eq!(waiver.rule_ids, ["EE-001", "EE-003"]);
    assert_eq!(waiver.reason.as_deref(), Some("Fixture waiver"));
}

#[test]
fn stm32_pin_functions_are_local_to_each_placed_symbol() {
    let file = fixture("kicad10_stm32_pin_functions", "main.kicad_sch");
    let original = std::fs::read_to_string(file).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let entry = temp.path().join("main.kicad_sch");
    for (selection, expected) in [("USB_DM", "USB_DM"), ("OLD_PIN_NAME", "PA11")] {
        // KiCad falls back to the library pin for a stale selection.
        let source = original
            .replace(
                "(alternate \"USB_DM\"))",
                &format!("(alternate \"{selection}\"))"),
            )
            .replace(
                "(alternate \"I2C2_SDA\" bidirectional line)",
                "(alternate \"I2C2_SDA\" open_collector line)",
            );
        std::fs::write(&entry, source).unwrap();
        let g = load_target(&entry).unwrap();
        let pin = |reference, number| {
            g.components
                .iter()
                .find(|c| c.reference == reference)
                .unwrap()
                .pins
                .iter()
                .find(|p| p.number == number)
                .unwrap()
        };
        let dm = pin("U1", "33");
        assert_eq!(
            (
                dm.name.as_str(),
                dm.electrical_type.as_str(),
                dm.net.as_str()
            ),
            (expected, "bidirectional", "MCU_DM")
        );
        assert_eq!(pin("U1", "34").name, "USB_DP");
        assert_eq!(pin("U2", "33").name, "PA11");
        assert_eq!(pin("U2", "34").name, "I2C2_SDA");
        assert_eq!(pin("U2", "34").electrical_type, "open_collector");
        assert_eq!(pin("R1", "1").net, dm.net);
        assert_eq!(pin("R1", "2").net, pin("D1", "1").net);
        assert_eq!(pin("D1", "1").net, pin("J1", "A7").net);
        assert_ne!(dm.net, pin("J1", "A7").net);
    }
}

#[test]
fn equivalent_orthogonal_symbol_angles_preserve_wiring_and_pin_coordinates() {
    let board =
        include_str!("../../../tests/fixtures/compat/kicad10_stm32_pin_functions/main.kicad_sch");
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("main.kicad_sch");
    let load = |angle| {
        std::fs::write(
            &file,
            board.replace("(at 30 50 0)", &format!("(at 30 50 {angle})")),
        )
        .unwrap();
        load_target(&file)
    };
    for (a, b) in [
        ("0", "0.0"),
        ("90.0", "450"),
        ("-90", "270.000"),
        ("-180.0", "180"),
    ] {
        assert_eq!(
            serde_json::to_value(load(a).unwrap()).unwrap(),
            serde_json::to_value(load(b).unwrap()).unwrap()
        );
    }
    for angle in ["45", "90.0000001", "90.x"] {
        assert!(
            load(angle)
                .unwrap_err()
                .to_string()
                .contains("orthogonal symbol angle")
        );
    }
}

#[test]
fn circular_track_edge_weights_preserve_analytic_length() {
    let mut graph = load_target(&fixture("kicad9_zones_and_teardrops", "board.kicad_pcb")).unwrap();
    let track = &mut graph.tracks[0];
    track.start = P::new(8_000_000, 10_000_000);
    track.mid = Some(P::new(10_000_000, 8_000_000));
    track.end = P::new(12_000_000, 10_000_000);
    let spatial = SpatialIndex::build(&graph).unwrap();
    let total: i64 = spatial.physical_nets["GND"]
        .edge_weights()
        .map(|edge| match edge {
            CopperEdge::Track { length_nm, .. } => *length_nm,
            _ => 0,
        })
        .sum();
    assert_eq!(total, 6_283_185);
}

#[test]
fn project_variable_labels_and_wire_interior_pins() {
    let graph = load_target(&fixture(
        "kicad10_wire_taps_and_variables",
        "main.kicad_pro",
    ))
    .unwrap();
    let pins: BTreeMap<_, _> = graph
        .components
        .iter()
        .map(|c| (c.reference.as_str(), c.pins[0].net.as_str()))
        .collect();
    assert_eq!(pins["R1"], "unconnected-(R1-~-Pad1)");
    assert_eq!(pins["R2"], "SENSOR");
    assert_eq!(pins["R3"], "SENSOR");
}

#[test]
fn generated_names_include_unit_and_share_the_board_net_key() {
    let target = fixture("kicad10_multi_unit_generated", "main.kicad_sch");
    let g = load_design(&target, LoadMode::Schematic, None).unwrap();
    assert!(
        g.components
            .iter()
            .all(|c| c.pins[0].net == "Net-(U1A-OUT)")
    );
    let linked = load_target(&target).unwrap();
    assert!(linked.sync_issues.is_empty());
    assert!(
        linked
            .components
            .iter()
            .all(|c| c.pins[0].net == "Net-(U1-OUT)")
    );
    assert_eq!(
        linked.nets.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Net-(U1-OUT)"]
    );
}
