use std::collections::BTreeMap;

use boardproof_ir::{CopperLayer, DesignGraph, PointNm, ProjectMetadata, Stackup, TrackSegment};
use boardproof_sexpr::{Node, ParseError, SExpr, Span, parse};
pub(super) mod copper;

use crate::syntax::*;
fn default_copper_thickness(name: &str) -> Option<i64> {
    if matches!(name, "F.Cu" | "B.Cu") {
        return Some(35_000);
    }
    let index = name.strip_prefix("In")?.strip_suffix(".Cu")?;
    if index.starts_with('0') || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    (1..=30)
        .contains(&index.parse::<u8>().ok()?)
        .then_some(17_500)
}

fn stackup(board: Node<'_, '_>) -> Result<Stackup, ParseError> {
    let mut result = Stackup::default();
    if let Some(layers) = child(board, "layers") {
        for row in layers.children().skip(1) {
            // Future non-layer attributes do not declare copper.
            let Some(id) = row.children().next().and_then(Node::text) else {
                continue;
            };
            if id.parse::<u32>().is_err() {
                continue;
            }
            let name = text_arg(row, 0)?;
            if let Some(thickness_nm) = default_copper_thickness(name) {
                if matches!(text_arg(row, 1)?, "signal" | "power" | "mixed" | "jumper") {
                    let layer = CopperLayer {
                        thickness_nm,
                        inferred: true,
                    };
                    if result.copper.insert(name.to_owned(), layer).is_some() {
                        return Err(ParseError::at(
                            row.span(),
                            format!("duplicate copper layer {name}"),
                        ));
                    }
                }
            }
        }
    }
    if let Some(stack) = child(board, "setup").and_then(|n| child(n, "stackup")) {
        let mut depth = Some(0_i64);
        let mut dielectric = false;
        for row in stack.children().filter(|n| n.is_list("layer")) {
            if let Some(layer) = result.copper.get_mut(text_arg(row, 0)?) {
                if let Some(thickness) = child(row, "thickness") {
                    layer.thickness_nm = length(thickness, 0)?;
                    if layer.thickness_nm <= 0 {
                        return Err(ParseError::at(
                            thickness.span(),
                            "copper thickness must be positive",
                        ));
                    }
                    layer.inferred = false;
                }
            }
            let name = text_arg(row, 0)?;
            let copper = result.copper.contains_key(name);
            if copper || name.starts_with("dielectric ") {
                dielectric |= !copper;
                // An omitted dielectric or an unresolved sublayer depth makes
                // blind via length an estimate from the finished board thickness.
                if let Some(thickness) = child(row, "thickness") {
                    let h = length(thickness, 0)?;
                    if let Some(z) = depth {
                        if copper {
                            result
                                .layer_depth_nm
                                .insert(name.into(), z.saturating_add(h / 2));
                        }
                    }
                    depth = depth
                        .and_then(|z| z.checked_add(h))
                        .filter(|_| h > 0 && !row.children().any(|n| n.is_list("addsublayer")));
                } else {
                    depth = None;
                }
            }
        }
        if !dielectric || depth.is_none() || result.layer_depth_nm.len() != result.copper.len() {
            result.layer_depth_nm.clear()
        }
    }
    Ok(result)
}

type NetTable<'a> = BTreeMap<u32, &'a str>;

fn net_id(node: Node<'_, '_>) -> Result<u32, ParseError> {
    text_arg(node, 0)?
        .parse()
        .map_err(|_| ParseError::at(node.span(), "expected numeric net ID"))
}

fn numeric_reference(net: Node<'_, '_>) -> Result<Option<u32>, ParseError> {
    let value = argument(net, 0)?;
    if matches!(value.kind(), SExpr::Atom(atom) if {
        let digits = atom.strip_prefix(['+', '-']).unwrap_or(atom);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    }) {
        return net_id(net).map(Some);
    }
    Ok(None)
}

fn collect_inline_net<'d>(
    object: Node<'d, '_>,
    table: &mut NetTable<'d>,
) -> Result<(), ParseError> {
    let kind = tag(object);
    if !(matches!(kind, "pad" | "segment" | "arc" | "via" | "zone")
        || kind.starts_with("gr_")
        || kind.starts_with("fp_"))
    {
        return Ok(());
    }
    let Some(net) = child(object, "net") else {
        return Ok(());
    };
    let Some(id) = numeric_reference(net)? else {
        return Ok(());
    };
    for name in [scalar(net, 1), value(object, "net_name")]
        .into_iter()
        .flatten()
    {
        if (id == 0 && !name.is_empty()) || table.get(&id).is_some_and(|old| *old != name) {
            return Err(ParseError::at(
                net.span(),
                format!("conflicting name for net ID {id}"),
            ));
        }
        table.insert(id, name);
    }
    Ok(())
}

fn net(object: Node<'_, '_>, table: &NetTable<'_>) -> Result<Option<String>, ParseError> {
    let name = if let Some(net) = child(object, "net") {
        match numeric_reference(net)? {
            Some(0) => return Ok(None),
            Some(id) => *table
                .get(&id)
                .ok_or_else(|| ParseError::at(net.span(), format!("unknown net ID {id}")))?,
            None => text_arg(net, 0)?,
        }
    } else if let Some(net) = child(object, "net_name") {
        text_arg(net, 0)?
    } else {
        return Ok(None);
    };
    Ok((!name.is_empty()).then(|| crate::syntax::net_text(name)))
}

fn track_layer(node: Node<'_, '_>) -> Result<String, ParseError> {
    if let Some(layer) = child(node, "layer") {
        return Ok(text_arg(layer, 0)?.to_owned());
    }
    if let Some(layers) = child(node, "layers") {
        let mut first = None;
        for arg in layers.children().skip(1) {
            let Some(name) = arg.text() else {
                continue;
            };
            if name.ends_with(".Cu") {
                return Ok(name.to_owned());
            }
            if first.is_none() {
                first = Some(name.to_owned());
            }
        }
        if let Some(name) = first {
            return Ok(name);
        }
        return Err(ParseError::at(layers.span(), "empty (layers ...)"));
    }
    Err(ParseError::at(node.span(), "missing (layer ...)"))
}

fn track(node: Node<'_, '_>, nets: &NetTable<'_>) -> Result<TrackSegment, ParseError> {
    let width = required(node, "width")?;
    let width_nm = length(width, 0)?;
    if width_nm <= 0 {
        return Err(ParseError::at(width.span(), "track width must be positive"));
    }
    Ok(TrackSegment {
        source_line: node.span().line.try_into().ok(),
        uuid: child(node, "uuid")
            .or_else(|| child(node, "tstamp"))
            .map(|n| text_arg(n, 0).map(str::to_owned))
            .transpose()?,
        net: net(node, nets)?,
        layer: track_layer(node)?,
        width_nm,
        start: point(required(node, "start")?)?,
        mid: if node.is_list("arc") {
            Some(point(required(node, "mid")?)?)
        } else {
            None
        },
        end: point(required(node, "end")?)?,
    })
}

pub(super) fn decode(source: &str, entry: String) -> Result<DesignGraph, ParseError> {
    let document = parse(source)?;
    let mut roots = document.roots();
    let board = roots
        .next()
        .ok_or_else(|| ParseError::at(Span::new(1, 1, 0), "expected (kicad_pcb ...)"))?;
    if !board.is_list("kicad_pcb") {
        return Err(ParseError::at(board.span(), "expected (kicad_pcb ...)"));
    }
    if let Some(extra) = roots.next() {
        return Err(ParseError::at(
            extra.span(),
            "unexpected expression after board",
        ));
    }
    let (_, major) = file_version(board)?;
    let stackup = stackup(board)?;
    let mut nets = NetTable::new();
    for net in board.children().filter(|n| n.is_list("net")) {
        let id = net_id(net)?;
        let name = text_arg(net, 1)?;
        if id == 0 && !name.is_empty() {
            return Err(ParseError::at(net.span(), "net ID 0 must be unnamed"));
        }
        if nets.insert(id, name).is_some() {
            return Err(ParseError::at(net.span(), format!("duplicate net ID {id}")));
        }
    }
    // A pad or zone may be the only place that associates a code with a name.
    // Resolve those bindings before any object consumes a numeric reference.
    for object in board.children() {
        collect_inline_net(object, &mut nets)?;
        if object.is_list("footprint") {
            for item in object.children() {
                collect_inline_net(item, &mut nets)?;
            }
        }
    }
    let tracks = board
        .children()
        .filter(|n| n.is_list("segment") || n.is_list("arc"))
        .map(|n| track(n, &nets))
        .collect::<Result<_, _>>()?;
    let mut graph = DesignGraph {
        metadata: ProjectMetadata {
            entry,
            kicad_version_detected: major.to_owned(),
            copper_layers: stackup.copper.len() as u8,
            stackup_inferred: stackup.copper.values().any(|layer| layer.inferred),
            ..ProjectMetadata::default()
        },
        board_thickness_nm: child(board, "general")
            .and_then(|n| child(n, "thickness"))
            .map(|n| length(n, 0))
            .transpose()?,
        stackup,
        tracks,
        ..DesignGraph::default()
    };
    copper::decode(board, &nets, &mut graph)?;
    Ok(graph)
}

#[cfg(test)]
mod compatibility_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trapezoid_taper_matches_signed_kicad_vertices_on_copper_and_mask() {
        for (dx, dy, angle, corner) in [
            (1, 0, 0, (-2_000_000, -1_500_000)),
            (-1, 0, 0, (2_000_000, -1_500_000)),
            (0, 1, 0, (-2_500_000, 1_000_000)),
            (0, -1, 0, (-2_500_000, -1_000_000)),
            (1, 0, 90, (-1_500_000, 2_000_000)),
        ] {
            let src = format!(
                r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
                (footprint "test" (layer "F.Cu") (at 0 0)
                  (pad "1" smd trapezoid (at 0 0 {angle}) (size 4 2) (rect_delta {dx} {dy}) (layers "F.Cu" "F.Mask"))))"#
            );
            let graph = decode(&src, String::new()).unwrap();
            let pad = &graph.pads[0];
            let point = PointNm::new(corner.0, corner.1);
            for region in [
                pad.copper_on("F.Cu").unwrap(),
                pad.mask_openings["F.Mask"].as_slice(),
            ] {
                assert!(
                    region.iter().flatten().any(|p| p == &point),
                    "delta {dx},{dy} rotation {angle}"
                );
            }
        }
    }

    #[test]
    fn plated_and_nonplated_pads_flash_only_their_effective_copper() {
        use boardproof_ir::{Feature, SpatialIndex, geometry::contains};
        let src = r#"(kicad_pcb (version 20260206)
          (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
          (footprint "test" (layer "F.Cu") (at 0 0)
            (pad "1" np_thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "F.Cu" "B.Cu") (net "NP"))
            (pad "" np_thru_hole circle (at 5 0) (size 1.000001 1.000001) (drill 1.000001) (layers "*.Cu"))
            (pad "2" thru_hole circle (at 10 0) (size 2 2) (drill 1) (layers "*.Cu") (net "NET")
              (remove_unused_layers yes) (keep_end_layers yes))
            (pad "3" thru_hole circle (at 20 0) (size 2 2) (drill 1) (layers "*.Cu") (net "NET")
              (remove_unused_layers) (zone_layer_connections "In2.Cu")))
          (segment (start 10 0) (end 12 0) (width 0.2) (layer "In1.Cu") (net "NET"))
          (segment (start 10 0) (end 12 0) (width 0.2) (layer "In2.Cu") (net "OTHER")))"#;
        let graph = decode(src, String::new()).unwrap();
        let index = SpatialIndex::build(&graph).unwrap();
        let layers = |pad| {
            index
                .surfaces
                .iter()
                .filter(|s| s.feature == Feature::Pad(pad))
                .map(|s| s.layer.as_str())
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(layers(0), ["F.Cu", "B.Cu"].into_iter().collect());
        let islands = &index.physical_nets["NP"];
        assert_eq!(islands.node_count(), 2);
        assert_eq!(islands.edge_count(), 0);
        for surface in index
            .surfaces
            .iter()
            .filter(|s| s.feature == Feature::Pad(0))
        {
            assert!(contains(&surface.region, PointNm::new(750_000, 0)));
            assert!(!contains(&surface.region, PointNm::new(0, 0)));
        }
        assert!(layers(1).is_empty());
        assert_eq!(layers(2), ["F.Cu", "B.Cu", "In1.Cu"].into_iter().collect());
        assert_eq!(layers(3), ["In2.Cu"].into_iter().collect());
        assert_eq!(
            index.drills_in_box(graph.pads[1].center, graph.pads[1].center),
            [Feature::Pad(1)]
        );
    }

    #[test]
    fn roundrect_chamfers_and_outline_defects_survive_ingestion() {
        let source = r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
            (footprint "Chamfer" (at 0 0) (layer "F.Cu")
                (pad "1" smd roundrect (at 0 0) (size 2 2) (roundrect_rratio 0.05)
                    (chamfer_ratio 0.25) (chamfer top_left) (layers "F.Cu")))
            (gr_line (start 4 4) (end 6 6) (layer "Edge.Cuts"))
            (gr_line (start 6 4) (end 4 6) (layer "Edge.Cuts"))
            (gr_line (start 6 6) (end 4 4) (layer "Edge.Cuts")))"#;
        let graph = decode(source, String::new()).unwrap();
        let contour = graph.pads[0].copper_on("F.Cu").unwrap();
        assert!(!boardproof_ir::geometry::contains(
            contour,
            PointNm::new(-900_000, -900_000)
        ));
        assert!(boardproof_ir::geometry::contains(
            contour,
            PointNm::new(900_000, -900_000)
        ));
        assert!(!graph.board_outline.open_edges.is_empty());
        assert_eq!(graph.board_outline.duplicate_edges.len(), 1);
        assert!(!graph.board_outline.intersections.is_empty());
    }

    #[test]
    fn offset_copper_rotates_once_around_the_fixed_drill() {
        let src = r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
            (footprint "offset" (layer "B.Cu") (at 9 1 180)
                (pad "1" thru_hole rect (at 1 0 210) (size 0.4 0.4)
                    (drill 0.1 (offset 1 0)) (layers "*.Cu") (net "GND"))))"#;
        let g = decode(src, String::new()).unwrap();
        let p = &g.pads[0];
        assert!(boardproof_ir::geometry::contains(
            &p.hole,
            PointNm::new(8_000_000, 1_000_000)
        ));
        assert!(boardproof_ir::geometry::contains(
            &p.copper,
            PointNm::new(7_133_975, 1_500_000)
        ));
        assert!(!boardproof_ir::geometry::contains(
            &p.copper,
            PointNm::new(8_866_025, 500_000)
        ));
    }

    #[test]
    fn equivalent_numbered_and_named_tracks_have_identical_geometry_and_nets() {
        let source = r#"(kicad_pcb (version VERSION)
            (arc (start -0.000001 0) (mid 0 1.200001) (end 1 0)
                 (width .127) (layer "B.Cu") (net NET) (uuid "arc1"))
            (future (segment invalid))
            (segment (start 1 0) (end 2 0) (width 0.25) (layer "F.Cu") (net UNCONNECTED))
            HEADERS)"#;
        let legacy = source
            .replace("VERSION", "20241229")
            .replace("NET", "42")
            .replace("UNCONNECTED", "0")
            .replace("HEADERS", r#"(net 42 "007")"#);
        let modern = source
            .replace("VERSION", "20260206")
            .replace("NET", r#""007""#)
            .replace("UNCONNECTED", r#""""#)
            .replace("HEADERS", "");
        let a = decode(&legacy, String::new()).unwrap();
        let b = decode(&modern, String::new()).unwrap();
        assert_eq!(a.metadata.kicad_version_detected, "9");
        assert_eq!(b.metadata.kicad_version_detected, "10");
        assert_eq!(a.tracks, b.tracks);
        assert_eq!(a.tracks.len(), 2);
        let arc = &a.tracks[0];
        assert_eq!(arc.net.as_deref(), Some("007"));
        assert_eq!(arc.start, PointNm::new(-1, 0));
        assert_eq!(arc.mid, Some(PointNm::new(0, 1_200_001)));
        assert_eq!(arc.width_nm, 127_000);
        assert_eq!(a.tracks[1].net, None);
        assert_eq!(a.tracks[1].mid, None);
    }

    #[test]
    fn stackup_supplies_thickness_only_for_enabled_copper() {
        let board = r#"(kicad_pcb (version 20240108)
            (layers (0 "F.Cu" signal) (1 "In1.Cu" power) (2 "In2.Cu" mixed)
                    (31 "B.Cu" jumper) (99 "In31.Cu" signal) (10 "Mask" user))
            (setup (stackup (layer "F.Cu" (thickness 0.070))
                            (layer "In2.Cu" (thickness 0.018125))
                            (layer "In3.Cu" (thickness 0.03)))))"#;
        let g = decode(board, String::new()).unwrap();
        assert_eq!(g.metadata.copper_layers, 4);
        assert!(g.metadata.stackup_inferred);
        let copper = g.stackup.copper;
        assert_eq!(copper["F.Cu"].thickness_nm, 70_000);
        assert_eq!(copper["In2.Cu"].thickness_nm, 18_125);
        assert!(!copper["F.Cu"].inferred);
        assert_eq!(copper["In1.Cu"].thickness_nm, 17_500);
        assert_eq!(copper["B.Cu"].thickness_nm, 35_000);
        assert!(copper["In1.Cu"].inferred);
    }

    #[test]
    fn coordinate_spellings_preserve_an_editor_saved_routed_board() {
        let original = include_str!(
            "../../../tests/fixtures/compat/v01_same_board_kicad9_vs_10/kicad9/board.kicad_pcb"
        );
        let converted = original
            .replace("(start 5 -0.4)", "(start 5E+0 -4e-1)")
            .replace("(width 0.3)", "(width 0.2999995)")
            .replace("(end 5 2.5)", "(end 500e-2 2.5000000000000004)");
        let read = |source| decode(source, "board.kicad_pcb".into()).unwrap();
        let graph = read(&converted);
        assert_ne!(original, converted);
        assert!(
            graph
                .tracks
                .iter()
                .any(|t| t.start.y == -400_000 && t.width_nm == 300_000 && t.end.y == 2_500_000)
        );
        assert_eq!(
            serde_json::to_value(graph).unwrap(),
            serde_json::to_value(read(original)).unwrap()
        );
    }

    #[test]
    fn segment_and_arc_with_plural_layers_decode_copper_layer() {
        let src = r#"(kicad_pcb (version 20241229)
            (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (38 "B.Mask" user))
            (net 0 "")
            (net 1 "VMOT")
            (segment (start 0 0) (end 10 0) (width 1) (layers "B.Cu" "B.Mask") (solder_mask_margin 0) (net 1))
            (arc (start 10 0) (mid 11 1) (end 10 2) (width 1) (layers "F.Mask" "F.Cu") (net 1)))"#;
        let g = decode(src, String::new()).unwrap();
        assert_eq!(g.tracks.len(), 2);
        assert_eq!(g.tracks[0].layer, "B.Cu");
        assert_eq!(g.tracks[0].net.as_deref(), Some("VMOT"));
        assert_eq!(g.tracks[1].layer, "F.Cu");
        assert!(g.tracks[1].mid.is_some());
    }

    #[test]
    fn rejects_extra_roots_unknown_net_numbers_and_invalid_coordinates() {
        let base = "(kicad_pcb (version 20241229) (segment (start 0 0) (end 1 1) (width 1) (layer F.Cu) (net 8)))";
        for (board, message) in [
            (base.to_owned(), "unknown net ID 8"),
            (
                base.replace("(start 0 0)", "(start 0.1e- 0)")
                    .replace("(net 8)", "(net 0)"),
                "decimal",
            ),
            (format!("{base} ()"), "expression after board"),
            ("(kicad_sch)".to_owned(), "expected (kicad_pcb"),
        ] {
            assert!(
                decode(&board, String::new())
                    .unwrap_err()
                    .to_string()
                    .contains(message)
            );
        }
    }
}
