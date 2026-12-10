use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use boardproof_sexpr::{Node, parse, parse_mm_to_nm};
use serde_json::Value;

const BOARD: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_usb_breakout/board.kicad_pcb");
const SCHEMATIC: &str =
    include_str!("../../../tests/fixtures/compat/kicad10_stm32_pin_functions/main.kicad_sch");
const SPLIT_PLANE: &str = include_str!(
    "../../../tests/fixtures/compat/v01_same_board_kicad9_vs_10/kicad10/board.kicad_pcb"
);

type Reports = BTreeMap<&'static str, Vec<u8>>;

fn run(dir: &Path, entry: &str, source: &str, threads: &str) -> Reports {
    fs::write(dir.join(entry), source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_boardproof"));
    command
        .current_dir(dir)
        .env("RAYON_NUM_THREADS", threads)
        .args([
            "check",
            entry,
            "--fab-profile",
            "jlcpcb-2l-1oz",
            "--color",
            "never",
            "--format",
            "terminal",
        ]);
    let outputs = [
        ("--json-out", "report.json"),
        ("--sarif-out", "report.sarif"),
        ("--html-out", "report.html"),
        ("--markdown-out", "report.md"),
    ];
    for (option, name) in outputs {
        command.args([option, name]);
    }
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut reports = BTreeMap::from([("terminal", output.stdout)]);
    for (_, name) in outputs {
        let path = dir.join(name);
        reports.insert(name, fs::read(&path).unwrap());
        fs::remove_file(path).unwrap();
    }
    reports
}

fn diagnostics(reports: &Reports) -> Vec<Value> {
    let report: Value = serde_json::from_slice(&reports["report.json"]).unwrap();
    report["diagnostics"].as_array().unwrap().clone()
}

fn assert_same_reports(before: &Reports, after: &Reports) {
    for (name, bytes) in before {
        assert!(!bytes.is_empty());
        assert!(after[name] == *bytes, "{name} changed");
    }
}

#[test]
fn emitted_board_and_schematic_diagnostics_round_trip_exactly() {
    use boardproof_rules::{
        AnalysisContext, DfmEngine, ReturnPathEngine, SemanticEngine, SpatialIndex, ThermalEngine,
        run_engines_with_config,
    };
    for file in [
        "kicad10_usb_breakout/board.kicad_pcb",
        "kicad10_power_stage/main.kicad_sch",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/compat")
            .join(file);
        let mut graph = boardproof_kicad::load_target(&path).unwrap();
        let spatial = SpatialIndex::build(&graph).unwrap();
        spatial.update_zone_metadata(&mut graph);
        let ctx = AnalysisContext {
            graph: &graph,
            spatial: &spatial,
            config: &Default::default(),
            run: &Default::default(),
        };
        let diagnostics = run_engines_with_config(
            &[
                &DfmEngine,
                &ReturnPathEngine,
                &SemanticEngine,
                &ThermalEngine,
            ],
            &ctx,
        );
        assert!(!diagnostics.is_empty(), "{file}");
        for diagnostic in diagnostics {
            let bytes = serde_json::to_vec(&diagnostic).unwrap();
            let restored: boardproof_rules::Diagnostic = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(diagnostic, restored);
            assert_eq!(bytes, serde_json::to_vec(&restored).unwrap());
        }
    }
}

#[test]
fn rich_board_and_schematic_reports_are_byte_identical_across_thread_counts() {
    // Two unpulled buses on PB6/PB7 provide independent, verifiable errors.
    let mut sch = SCHEMATIC.trim_end().strip_suffix(')').unwrap().to_owned();
    for (i, (net, y)) in [
        ("SCL0", 67.78),
        ("SDA0", 70.32),
        ("SCL1", 132.78),
        ("SDA1", 135.32),
    ]
    .into_iter()
    .enumerate()
    {
        sch.push_str(&format!(r#"(global_label "{net}" (shape bidirectional) (at 42.7 {y} 0) (effects (font (size 1.27 1.27))) (uuid 62c54fba-bdc1-42b2-9bd4-74c1cc88300{i}))"#));
    }
    sch.push(')');
    for (entry, source) in [("board.kicad_pcb", BOARD), ("main.kicad_sch", sch.as_str())] {
        let dir = tempfile::tempdir().unwrap();
        let serial = run(dir.path(), entry, source, "1");
        let findings = diagnostics(&serial);
        let rules: BTreeSet<_> = findings
            .iter()
            .map(|d| d["rule_id"].as_str().unwrap())
            .collect();
        assert!(findings.len() >= 5 && rules.len() >= 2, "{entry}");
        assert_same_reports(&serial, &run(dir.path(), entry, source, "8"));
    }
}

// This fixture's routing declarations contain no multiline strings. Preserve each
// token, including quoted names, while holding diagnostic source lines fixed.
fn one_line(source: &str) -> String {
    source.lines().map(str::trim).collect::<Vec<_>>().join(" ")
}

fn routing_nodes<'d, 'a>(root: Node<'d, 'a>) -> Vec<Node<'d, 'a>> {
    root.children()
        .filter(|n| ["segment", "via", "zone"].iter().any(|tag| n.is_list(tag)))
        .collect()
}

#[test]
fn permuting_tracks_vias_and_zones_at_fixed_source_lines_preserves_every_report_byte() {
    let doc = parse(BOARD).unwrap();
    let root = doc.roots().next().unwrap();
    let routed = routing_nodes(root);
    for tag in ["segment", "via", "zone"] {
        assert!(routed.iter().any(|n| n.is_list(tag)));
    }
    for pair in routed.windows(2) {
        let end = pair[0].span().offset + pair[0].raw().len();
        assert!(BOARD[end..pair[1].span().offset].trim().is_empty());
    }
    let last = routed.last().unwrap();
    let range = routed[0].span().offset..last.span().offset + last.raw().len();
    let mut declarations: Vec<_> = routed.iter().map(|n| one_line(n.raw())).collect();
    let dir = tempfile::tempdir().unwrap();
    let check = |items: &[String]| {
        let mut source = BOARD.to_owned();
        source.replace_range(range.clone(), &items.join(" "));
        run(dir.path(), "board.kicad_pcb", &source, "1")
    };
    let expected = check(&declarations);
    declarations.reverse();
    for _ in 0..declarations.len() {
        assert_same_reports(&expected, &check(&declarations));
        declarations.rotate_left(1);
    }
}

#[test]
fn reversing_native_multiline_routing_changes_only_verified_source_line_bytes() {
    let original = parse(BOARD).unwrap();
    let routed = routing_nodes(original.roots().next().unwrap());
    let mut reversed = BOARD.to_owned();
    for (old, new) in routed.iter().zip(routed.iter().rev()).rev() {
        let offset = old.span().offset;
        reversed.replace_range(offset..offset + old.raw().len(), new.raw());
    }
    assert_ne!(BOARD, reversed);
    let dir = tempfile::tempdir().unwrap();
    let before = run(dir.path(), "board.kicad_pcb", BOARD, "1");
    let after = run(dir.path(), "board.kicad_pcb", &reversed, "1");
    let old_line = verify_zone_location(BOARD, &before);
    let new_line = verify_zone_location(&reversed, &after);
    assert_ne!(old_line, new_line);

    // The zone is the only moved diagnostic anchor on this board. Replace its
    // one rendered location, preserving all other bytes, including whitespace.
    for (name, bytes) in &before {
        let (prefix, suffix) = match *name {
            "report.json" => ("\"line\": ", ","),
            "report.sarif" => ("\"startLine\": ", "\n"),
            "terminal" => ("  --> board.kicad_pcb:", "  ("),
            "report.html" => ("<div class=\"card-loc\"><code>board.kicad_pcb:", "</code>"),
            "report.md" => ("| `board.kicad_pcb:", "` ("),
            _ => panic!("missing location format for {name}"),
        };
        let old_token = format!("{prefix}{old_line}{suffix}");
        let new_token = format!("{prefix}{new_line}{suffix}");
        let text = std::str::from_utf8(bytes).unwrap();
        assert_eq!(text.matches(&old_token).count(), 1, "{name}");
        let expected = text.replacen(&old_token, &new_token, 1);
        assert!(
            expected.as_bytes() == after[name],
            "{name} changed outside the source line"
        );
    }
}

fn verify_zone_location(source: &str, reports: &Reports) -> usize {
    let doc = parse(source).unwrap();
    let zone = child(doc.roots().next().unwrap(), "zone");
    let uuid = child(zone, "uuid").children().nth(1).unwrap();
    let line = 1 + source[..zone.span().offset]
        .bytes()
        .filter(|b| *b == b'\n')
        .count();
    let findings = diagnostics(reports);
    let diagnostic = findings.iter().find(|d| d["rule_id"] == "RP-003").unwrap();
    assert_eq!(
        diagnostic["kicad_uuids"],
        serde_json::json!([uuid.text().unwrap()])
    );
    assert_eq!(diagnostic["location"]["file"], "board.kicad_pcb");
    assert_eq!(diagnostic["location"]["line"], line);

    let sarif: Value = serde_json::from_slice(&reports["report.sarif"]).unwrap();
    let result = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleId"] == "RP-003")
        .unwrap();
    let location = &result["locations"][0]["physicalLocation"];
    assert_eq!(location["artifactLocation"]["uri"], "board.kicad_pcb");
    assert_eq!(location["region"]["startLine"], line);
    line
}

#[test]
fn splitting_each_track_before_the_first_zone_fill_preserves_complete_diagnostics() {
    let doc = parse(BOARD).unwrap();
    let caches: Vec<_> = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .filter(|n| n.is_list("zone"))
        .flat_map(|n| n.children().filter(|c| c.is_list("filled_polygon")))
        .collect();
    assert!(!caches.is_empty());
    let mut unfilled = BOARD.to_owned();
    for cache in caches.iter().rev() {
        let offset = cache.span().offset;
        unfilled.replace_range(offset..offset + cache.raw().len(), "");
    }
    assert_segmentation_invariance(&unfilled, diagnostics);
}

fn child<'d, 'a>(parent: Node<'d, 'a>, tag: &str) -> Node<'d, 'a> {
    parent.children().find(|n| n.is_list(tag)).unwrap()
}

fn point(node: Node<'_, '_>) -> [i64; 2] {
    let mut coords = node
        .children()
        .skip(1)
        .map(|n| parse_mm_to_nm(n.text().unwrap()).unwrap());
    [coords.next().unwrap(), coords.next().unwrap()]
}

#[test]
fn splitting_each_track_on_a_split_plane_preserves_complete_diagnostics() {
    assert_segmentation_invariance(SPLIT_PLANE, diagnostics);
    let flat = one_line(SPLIT_PLANE);
    let doc = parse(&flat).unwrap();
    let nodes = routing_nodes(doc.roots().next().unwrap());
    let last = nodes.last().unwrap();
    let range = nodes[0].span().offset..last.span().offset + last.raw().len();
    let mut declarations: Vec<_> = nodes.iter().map(|n| n.raw()).collect();
    let dir = tempfile::tempdir().unwrap();
    let expected = run(dir.path(), "board.kicad_pcb", &flat, "1");
    declarations.reverse();
    let mut source = flat.clone();
    source.replace_range(range, &declarations.join(" "));
    assert_same_reports(&expected, &run(dir.path(), "board.kicad_pcb", &source, "8"));
    assert_segmentation_invariance(&source, diagnostics);
}

#[test]
fn splitting_each_track_on_a_usb_breakout_preserves_complete_diagnostics() {
    assert_segmentation_invariance(BOARD, diagnostics);
}

#[test]
fn splitting_each_track_on_filled_boards_preserves_all_measured_violations() {
    for board in [BOARD, SPLIT_PLANE] {
        assert_segmentation_invariance(board, |reports| {
            diagnostics(reports)
                .iter()
                .map(|d| {
                    serde_json::json!([
                        d["rule_id"],
                        d["subtype"],
                        d["severity"],
                        d["nets"],
                        d["location"],
                        d["metrics"],
                        d["message"]
                    ])
                })
                .collect()
        });
    }
}

fn assert_segmentation_invariance(board: &str, findings: fn(&Reports) -> Vec<Value>) {
    let doc = parse(board).unwrap();
    let segments: Vec<_> = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .filter(|n| n.is_list("segment"))
        .collect();
    assert!(!segments.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let expected = findings(&run(dir.path(), "board.kicad_pcb", board, "1"));
    assert!(!expected.is_empty());
    for segment in segments {
        let start = child(segment, "start");
        let end = child(segment, "end");
        let [sx, sy] = point(start);
        let [ex, ey] = point(end);
        assert_eq!(((sx + ex) % 2, (sy + ey) % 2), (0, 0));
        let midpoint = format!("{}e-6 {}e-6", (sx + ex) / 2, (sy + ey) / 2);
        let uuid = child(segment, "uuid");
        let first = segment
            .raw()
            .replace(end.raw(), &format!("(end {midpoint})"));
        let second = segment
            .raw()
            .replace(start.raw(), &format!("(start {midpoint})"))
            .replace(
                uuid.raw(),
                r#"(uuid "f142a852-d454-496a-a64b-cd4373f5bcfa")"#,
            );
        // Preserve subsequent source locations as well as net, layer, width and direction.
        let split = format!("{first} {}", one_line(&second));
        let mut source = board.to_owned();
        let offset = segment.span().offset;
        source.replace_range(offset..offset + segment.raw().len(), &split);
        let actual = findings(&run(dir.path(), "board.kicad_pcb", &source, "1"));
        assert_eq!(actual, expected, "split {}", uuid.raw());
    }
}

#[test]
fn splitting_before_inside_or_after_a_gap_changes_only_the_parsed_track_count() {
    let flat = one_line(SPLIT_PLANE);
    let doc = parse(&flat).unwrap();
    let track = doc
        .roots()
        .next()
        .unwrap()
        .children()
        .find(|n| n.is_list("segment"))
        .unwrap();
    let (start, end, uuid) = (
        child(track, "start"),
        child(track, "end"),
        child(track, "uuid"),
    );
    let dir = tempfile::tempdir().unwrap();
    let expected = run(dir.path(), "board.kicad_pcb", &flat, "1");
    let mut split_expected = expected.clone();
    let terminal = std::str::from_utf8(&expected["terminal"]).unwrap();
    assert_eq!(terminal.matches("2 tracks,").count(), 1);
    split_expected.insert(
        "terminal",
        terminal.replace("2 tracks,", "3 tracks,").into_bytes(),
    );
    let html = std::str::from_utf8(&expected["report.html"]).unwrap();
    assert_eq!(html.matches("· 2 tracks ·").count(), 1);
    split_expected.insert(
        "report.html",
        html.replace("· 2 tracks ·", "· 3 tracks ·").into_bytes(),
    );
    for x in [2, 5, 8] {
        let left = track.raw().replace(end.raw(), &format!("(end {x} 0)"));
        let right = track
            .raw()
            .replace(start.raw(), &format!("(start {x} 0)"))
            .replace(
                uuid.raw(),
                r#"(uuid "f142a852-d454-496a-a64b-cd4373f5bcfa")"#,
            );
        let reversed = right
            .replace(&format!("(start {x} 0)"), "(start 9 0)")
            .replace("(end 9 0)", &format!("(end {x} 0)"));
        for halves in [format!("{left} {right}"), format!("{reversed} {left}")] {
            let source = flat.replace(track.raw(), &halves);
            assert_same_reports(
                &split_expected,
                &run(dir.path(), "board.kicad_pcb", &source, "8"),
            );
        }
    }
    let finding = diagnostics(&expected)
        .into_iter()
        .find(|d| d["rule_id"] == "RP-001")
        .unwrap();
    let zone = child(doc.roots().next().unwrap(), "zone");
    assert_eq!(
        finding["kicad_uuids"],
        serde_json::json!([child(zone, "uuid")
            .children()
            .nth(1)
            .unwrap()
            .text()
            .unwrap()])
    );
}
