//! Typed, deterministic 2D SVG board and diagnostic overlay writer.
//!
//! All coordinates are formatted via exact integer arithmetic (micrometer
//! precision = 3 decimal places in millimeters) so SVG output is bit-for-bit
//! identical across Windows, macOS, and Linux.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use boardproof_ir::geometry::{Region, Ring, arc};
use boardproof_ir::{CoordNm, DesignGraph, Feature, PointNm, SpatialIndex};
use boardproof_rules::{Diagnostic, OverlayPrimitive, OverlayStyle, Severity};

use crate::ReportV1;

/// Metadata describing one toggleable SVG layer group in the viewer toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerToggle {
    /// DOM/SVG `<g id="...">` identifier.
    pub id: String,
    /// Human-readable layer label.
    pub label: String,
    /// CSS hex color swatch matching the rendered layer.
    pub color: String,
    /// Whether the layer starts visible by default.
    pub default_visible: bool,
}

/// Deterministic camera focus target in board millimeters for one diagnostic.
#[derive(Debug, Clone, PartialEq)]
pub struct DiagFocus {
    /// Index across `[report.diagnostics .. report.waived_diagnostics]`.
    pub index: usize,
    /// True if this diagnostic has a physical board coordinate or overlay.
    pub has_location: bool,
    /// Center X in millimeters.
    pub cx_mm: f64,
    /// Center Y in millimeters.
    pub cy_mm: f64,
    /// Suggested viewport width in millimeters when focusing this finding.
    pub span_mm: f64,
}

/// Complete rendered SVG board payload returned to the HTML viewer.
#[derive(Debug, Clone)]
pub struct SvgBoard {
    /// Complete `<svg ...>...</svg>` markup.
    pub markup: String,
    /// `[min_x_mm, min_y_mm, width_mm, height_mm]` of the root viewBox.
    pub view_box: [f64; 4],
    /// Whether the design contained physical PCB geometry.
    pub has_pcb: bool,
    /// Toggleable layers rendered inside the SVG.
    pub layers: Vec<LayerToggle>,
    /// Per-diagnostic focus targets aligned with active then waived findings.
    pub diag_focus: Vec<DiagFocus>,
}

#[derive(Debug, Clone, Copy)]
struct BBoxNm {
    min_x: CoordNm,
    min_y: CoordNm,
    max_x: CoordNm,
    max_y: CoordNm,
    empty: bool,
}

impl Default for BBoxNm {
    fn default() -> Self {
        Self {
            min_x: i64::MAX,
            min_y: i64::MAX,
            max_x: i64::MIN,
            max_y: i64::MIN,
            empty: true,
        }
    }
}

impl BBoxNm {
    fn include(&mut self, p: PointNm) {
        self.min_x = self.min_x.min(p.x);
        self.min_y = self.min_y.min(p.y);
        self.max_x = self.max_x.max(p.x);
        self.max_y = self.max_y.max(p.y);
        self.empty = false;
    }

    fn include_xy(&mut self, x: CoordNm, y: CoordNm) {
        self.include(PointNm::new(x, y));
    }

    fn include_mm(&mut self, x_mm: f64, y_mm: f64) {
        if x_mm.is_finite() && y_mm.is_finite() {
            self.include_xy(mm_to_nm_clamped(x_mm), mm_to_nm_clamped(y_mm));
        }
    }

    fn include_ring(&mut self, ring: &Ring) {
        for &p in ring {
            self.include(p);
        }
    }

    fn include_region(&mut self, region: &Region) {
        for ring in region {
            self.include_ring(ring);
        }
    }
}

fn mm_to_nm_clamped(mm: f64) -> CoordNm {
    let scaled = (mm * 1_000_000.0).round();
    if scaled >= i64::MAX as f64 {
        i64::MAX
    } else if scaled <= i64::MIN as f64 {
        i64::MIN
    } else {
        scaled as i64
    }
}

/// Format an exact nanometer coordinate/dimension in millimeters to 3 decimal
/// places (1 µm resolution) with trailing fractional zeros trimmed, using pure
/// integer arithmetic for cross-OS determinism.
pub(crate) fn format_nm_mm(nm: CoordNm) -> String {
    let neg = nm < 0;
    let abs = nm.unsigned_abs();
    // Round half away from zero to nearest 1_000 nm (0.001 mm).
    let um = (abs.saturating_add(500)) / 1_000;
    let whole = um / 1_000;
    let frac = (um % 1_000) as u32;
    let mut out = String::with_capacity(16);
    if neg && um > 0 {
        out.push('-');
    }
    let _ = write!(out, "{whole}");
    if frac != 0 {
        out.push('.');
        if frac % 100 == 0 {
            let _ = write!(out, "{}", frac / 100);
        } else if frac % 10 == 0 {
            let _ = write!(out, "{:02}", frac / 10);
        } else {
            let _ = write!(out, "{frac:03}");
        }
    }
    out
}

/// Format an `f64` millimeter coordinate deterministically at 1 µm resolution.
pub(crate) fn format_f64_mm(mm: f64) -> String {
    if !mm.is_finite() {
        return "0".to_owned();
    }
    format_nm_mm(mm_to_nm_clamped(mm))
}

/// Visual polygon simplification tolerance for copper/zones/pads/holes (15 µm).
const COPPER_SIMPLIFY_TOL_NM: CoordNm = 15_000;
/// Visual polygon simplification tolerance for silkscreen ink strokes (25 µm).
const SILK_SIMPLIFY_TOL_NM: CoordNm = 25_000;

/// Quantize a nanometer coordinate to 10 µm (0.01 mm) visual SVG units.
fn quantize_nm_10um(nm: CoordNm) -> i64 {
    let neg = nm < 0;
    let abs = nm.unsigned_abs();
    let units = (abs.saturating_add(5_000)) / 10_000;
    let val = units.min(i64::MAX as u64) as i64;
    if neg && val > 0 { -val } else { val }
}

/// Push a 10 µm (`0.01 mm`) integer coordinate to an SVG path buffer with trimmed zeros.
fn push_centimm(buf: &mut String, v: i64) {
    if v < 0 {
        buf.push('-');
    }
    let abs = v.unsigned_abs();
    let whole = abs / 100;
    let frac = (abs % 100) as u32;
    let _ = write!(buf, "{whole}");
    if frac != 0 {
        buf.push('.');
        if frac % 10 == 0 {
            let _ = write!(buf, "{}", frac / 10);
        } else {
            let _ = write!(buf, "{frac:02}");
        }
    }
}

/// Exact integer iterative Ramer–Douglas–Peucker simplification for high-vertex
/// visual polygons. Preserves small rings (`<= 12` vertices) verbatim.
fn simplify_closed_ring(ring: &[PointNm], tol_nm: CoordNm) -> Vec<PointNm> {
    if tol_nm <= 0 || ring.len() <= 12 {
        return ring.to_vec();
    }
    let n = ring.len();
    // Split closed ring into two open chains at vertex 0 and the farthest vertex
    // so closed-loop simplification stays deterministic and symmetric.
    let p0 = ring[0];
    let mut far_idx = 1usize;
    let mut far_d2: i128 = -1;
    for (i, p) in ring.iter().enumerate().skip(1) {
        let dx = i128::from(p.x) - i128::from(p0.x);
        let dy = i128::from(p.y) - i128::from(p0.y);
        let d2 = dx * dx + dy * dy;
        if d2 > far_d2 {
            far_d2 = d2;
            far_idx = i;
        }
    }

    let mut keep = vec![false; n];
    keep[0] = true;
    keep[far_idx] = true;
    let tol_sq = i128::from(tol_nm) * i128::from(tol_nm);

    // Explicit stack of `(start_idx, end_idx)` where `end_idx == n` wraps to vertex 0.
    let mut stack = vec![(0usize, far_idx), (far_idx, n)];
    while let Some((lo, hi)) = stack.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let a = ring[lo];
        let b = ring[hi % n];
        let abx = i128::from(b.x) - i128::from(a.x);
        let aby = i128::from(b.y) - i128::from(a.y);
        let seg_len_sq = abx * abx + aby * aby;

        let mut best_idx = 0usize;
        let mut best_metric: i128 = -1;
        let mut exceeds = false;
        for (i, p) in ring.iter().enumerate().take(hi).skip(lo + 1) {
            let apx = i128::from(p.x) - i128::from(a.x);
            let apy = i128::from(p.y) - i128::from(a.y);
            if seg_len_sq == 0 {
                let d2 = apx * apx + apy * apy;
                if d2 > best_metric {
                    best_metric = d2;
                    best_idx = i;
                    exceeds = d2 > tol_sq;
                }
            } else {
                let cross = apx * aby - apy * abx;
                let cross_sq = cross.saturating_mul(cross);
                if cross_sq > best_metric {
                    best_metric = cross_sq;
                    best_idx = i;
                    exceeds = cross_sq > tol_sq.saturating_mul(seg_len_sq);
                }
            }
        }
        if exceeds && best_idx > lo && best_idx < hi {
            keep[best_idx] = true;
            stack.push((lo, best_idx));
            stack.push((best_idx, hi));
        }
    }

    let simplified: Vec<PointNm> = ring
        .iter()
        .enumerate()
        .filter_map(|(i, p)| keep[i].then_some(*p))
        .collect();
    if simplified.len() >= 3 {
        simplified
    } else {
        ring.to_vec()
    }
}

fn append_compact_ring_path(buf: &mut String, pts: &[PointNm], close: bool) {
    if pts.len() < 2 {
        return;
    }
    let mut qpts: Vec<(i64, i64)> = Vec::with_capacity(pts.len());
    for p in pts {
        let q = (quantize_nm_10um(p.x), quantize_nm_10um(p.y));
        if qpts.last().copied() != Some(q) {
            qpts.push(q);
        }
    }
    if close && qpts.len() >= 2 && qpts.first() == qpts.last() {
        qpts.pop();
    }
    if (close && qpts.len() < 3) || (!close && qpts.len() < 2) {
        return;
    }

    let (mut cx, mut cy) = qpts[0];
    buf.push('M');
    push_centimm(buf, cx);
    if cy >= 0 {
        buf.push(' ');
    }
    push_centimm(buf, cy);

    for &(nx, ny) in &qpts[1..] {
        let dx = nx - cx;
        let dy = ny - cy;
        if dx == 0 && dy == 0 {
            continue;
        }
        if dy == 0 {
            buf.push('h');
            push_centimm(buf, dx);
        } else if dx == 0 {
            buf.push('v');
            push_centimm(buf, dy);
        } else {
            buf.push('l');
            push_centimm(buf, dx);
            if dy >= 0 {
                buf.push(' ');
            }
            push_centimm(buf, dy);
        }
        cx = nx;
        cy = ny;
    }
    if close {
        buf.push('Z');
    }
}

fn ring_path_string(ring: &Ring, close: bool, simplify_tol_nm: CoordNm) -> Option<String> {
    if ring.len() < 2 {
        return None;
    }
    let mut buf = String::with_capacity(ring.len() * 8);
    if !close {
        let first = ring[0];
        let last = *ring.last()?;
        if (first.x, first.y) <= (last.x, last.y) {
            append_compact_ring_path(&mut buf, ring, false);
        } else {
            let rev: Vec<PointNm> = ring.iter().copied().rev().collect();
            append_compact_ring_path(&mut buf, &rev, false);
        }
        return (!buf.is_empty()).then_some(buf);
    }
    let min_idx = ring
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| (p.x, p.y))
        .map_or(0, |(i, _)| i);
    let mut rotated = Vec::with_capacity(ring.len());
    rotated.extend_from_slice(&ring[min_idx..]);
    rotated.extend_from_slice(&ring[..min_idx]);
    let simplified = simplify_closed_ring(&rotated, simplify_tol_nm);
    append_compact_ring_path(&mut buf, &simplified, true);
    (!buf.is_empty()).then_some(buf)
}

fn push_region_paths(out: &mut Vec<String>, region: &Region, simplify_tol_nm: CoordNm) {
    for ring in region {
        if ring.len() >= 3 {
            if let Some(s) = ring_path_string(ring, true, simplify_tol_nm) {
                out.push(s);
            }
        }
    }
}

fn join_sorted_paths(mut paths: Vec<String>) -> String {
    paths.sort();
    let cap: usize = paths.iter().map(String::len).sum();
    let mut out = String::with_capacity(cap);
    for p in paths {
        out.push_str(&p);
    }
    out
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Merge touching or overlapping collinear straight segments on the same
/// `(layer, width)` so rendering is invariant to trace splits and input order.
fn merge_collinear_segments(segs: Vec<(PointNm, PointNm)>) -> Vec<(PointNm, PointNm)> {
    let mut zero_len: Vec<(PointNm, PointNm)> = Vec::new();
    let mut families: BTreeMap<(i128, i128, i128), Vec<(PointNm, PointNm)>> = BTreeMap::new();

    for (p0, p1) in segs {
        let (a, b) = if (p0.x, p0.y) <= (p1.x, p1.y) {
            (p0, p1)
        } else {
            (p1, p0)
        };
        if a == b {
            zero_len.push((a, b));
            continue;
        }
        let dx = i128::from(b.x) - i128::from(a.x);
        let dy = i128::from(b.y) - i128::from(a.y);
        let g = gcd_u128(dx.unsigned_abs(), dy.unsigned_abs()) as i128;
        let ux = dx / g;
        let uy = dy / g;
        let line_c = ux * i128::from(a.y) - uy * i128::from(a.x);
        families.entry((ux, uy, line_c)).or_default().push((a, b));
    }

    let mut merged = Vec::with_capacity(zero_len.len() + families.len());
    zero_len.sort_by_key(|(a, b)| (a.x, a.y, b.x, b.y));
    zero_len.dedup();
    merged.extend(zero_len);

    for (_key, mut group) in families {
        group.sort_by_key(|(a, b)| (a.x, a.y, b.x, b.y));
        let mut cur: Option<(PointNm, PointNm)> = None;
        for (a, b) in group {
            match cur {
                None => cur = Some((a, b)),
                Some((ca, cb)) => {
                    if (a.x, a.y) <= (cb.x, cb.y) {
                        let new_b = if (b.x, b.y) > (cb.x, cb.y) { b } else { cb };
                        cur = Some((ca, new_b));
                    } else {
                        merged.push((ca, cb));
                        cur = Some((a, b));
                    }
                }
            }
        }
        if let Some(seg) = cur {
            merged.push(seg);
        }
    }

    merged.sort_by_key(|(a, b)| (a.x, a.y, b.x, b.y));
    merged
}

fn escape_attr(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn layer_dom_id(layer: &str) -> String {
    let mut id = String::from("layer-");
    for ch in layer.chars() {
        if ch.is_ascii_alphanumeric() {
            id.push(ch.to_ascii_lowercase());
        } else {
            id.push('-');
        }
    }
    id
}

fn inner_layer_color(index: usize) -> &'static str {
    const PALETTE: &[&str] = &[
        "#d97706", // In1.Cu amber
        "#0891b2", // In2.Cu cyan
        "#7c3aed", // In3.Cu violet
        "#059669", // In4.Cu emerald
        "#db2777", // In5.Cu pink
        "#65a30d", // In6.Cu lime
    ];
    PALETTE[index % PALETTE.len()]
}

fn overlay_style_stroke(style: OverlayStyle) -> &'static str {
    match style {
        OverlayStyle::Error => "#ef4444",
        OverlayStyle::Warning => "#f59e0b",
        OverlayStyle::Info => "#38bdf8",
        OverlayStyle::Detour => "#c084fc",
    }
}

fn overlay_style_fill(style: OverlayStyle) -> &'static str {
    match style {
        OverlayStyle::Error => "rgba(239,68,68,0.24)",
        OverlayStyle::Warning => "rgba(245,158,11,0.22)",
        OverlayStyle::Info => "rgba(56,189,248,0.20)",
        OverlayStyle::Detour => "rgba(192,132,252,0.24)",
    }
}

fn severity_color(sev: Severity, waived: bool) -> &'static str {
    if waived {
        return "#94a3b8";
    }
    match sev {
        Severity::Error => "#ef4444",
        Severity::Warning => "#f59e0b",
        Severity::Info => "#38bdf8",
    }
}

fn compute_board_bbox(graph: &DesignGraph, all_diags: &[&Diagnostic]) -> (BBoxNm, bool) {
    let mut bbox = BBoxNm::default();

    for ring in &graph.board_outline.loops {
        bbox.include_ring(ring);
    }
    for ring in &graph.board_outline.open_edges {
        bbox.include_ring(ring);
    }
    for region in &graph.board_outline.regions {
        bbox.include_region(region);
    }
    for track in &graph.tracks {
        bbox.include(track.start);
        if let Some(mid) = track.mid {
            bbox.include(mid);
        }
        bbox.include(track.end);
    }
    for pad in &graph.pads {
        bbox.include(pad.center);
        bbox.include_region(&pad.copper);
        for region in pad.layer_copper.values() {
            bbox.include_region(region);
        }
    }
    for via in &graph.vias {
        let r = via
            .layer_diameters
            .values()
            .copied()
            .fold(via.diameter_nm.max(via.drill_nm), CoordNm::max)
            / 2;
        bbox.include_xy(
            via.center.x.saturating_sub(r),
            via.center.y.saturating_sub(r),
        );
        bbox.include_xy(
            via.center.x.saturating_add(r),
            via.center.y.saturating_add(r),
        );
    }
    for zone in &graph.zones {
        for poly in &zone.polygons {
            bbox.include_ring(&poly.boundary);
        }
        for ring in &zone.outline {
            bbox.include_ring(ring);
        }
    }
    for graphic in &graph.copper_graphics {
        bbox.include_region(&graphic.copper);
    }
    for silk in &graph.silkscreen {
        bbox.include_region(&silk.ink);
    }

    let has_pcb = !bbox.empty;

    // Also include diagnostic overlay coordinates so no overlay is ever clipped.
    for diag in all_diags {
        if let (Some(x), Some(y)) = (diag.location.x_nm, diag.location.y_nm) {
            bbox.include_xy(x, y);
        } else if let (Some(x), Some(y)) = (diag.location.x_mm, diag.location.y_mm) {
            bbox.include_mm(x, y);
        }
        for prim in &diag.overlay_geometry {
            match prim {
                OverlayPrimitive::PointMarker {
                    x_mm,
                    y_mm,
                    radius_mm,
                    ..
                } => {
                    let r = radius_mm.abs().max(0.1);
                    bbox.include_mm(x_mm - r, y_mm - r);
                    bbox.include_mm(x_mm + r, y_mm + r);
                }
                OverlayPrimitive::Polyline { points_mm, .. } => {
                    for &(x, y) in points_mm {
                        bbox.include_mm(x, y);
                    }
                }
                OverlayPrimitive::Polygon { ring_mm, .. } => {
                    for &(x, y) in ring_mm {
                        bbox.include_mm(x, y);
                    }
                }
            }
        }
    }

    (bbox, has_pcb)
}

fn render_copper_layer_group(
    svg: &mut String,
    dom_id: &str,
    layer: &str,
    color: &str,
    zone_opacity: &str,
    graph: &DesignGraph,
    spatial: Option<&SpatialIndex>,
) {
    let mut zone_paths = Vec::new();
    for zone in &graph.zones {
        if zone.layer == layer {
            for poly in &zone.polygons {
                if poly.boundary.len() >= 3 {
                    if let Some(s) = ring_path_string(&poly.boundary, true, COPPER_SIMPLIFY_TOL_NM)
                    {
                        zone_paths.push(s);
                    }
                }
            }
        }
    }
    let zone_d = join_sorted_paths(zone_paths);

    let stripped = |feature| spatial.is_some_and(|index| index.ring_was_stripped(feature, layer));
    let graphics = graph
        .copper_graphics
        .iter()
        .filter(|g| g.layer == layer)
        .map(|g| &g.copper);
    let pads = graph
        .pads
        .iter()
        .enumerate()
        .filter(|(i, _)| !stripped(Feature::Pad(*i)))
        .filter_map(|(_, pad)| pad.copper_on(layer));
    // Even-odd parity describes the holes of one object, not the union of distinct objects.
    let mut solids = Vec::new();
    for region in graphics.chain(pads) {
        let mut rings = Vec::new();
        push_region_paths(&mut rings, region, COPPER_SIMPLIFY_TOL_NM);
        if !rings.is_empty() {
            solids.push(join_sorted_paths(rings));
        }
    }
    solids.sort_unstable();

    // Group tracks by exact width (quantized to 1 µm), merge collinear straight
    // segments, and sort canonically for permutation & split invariance.
    let mut straight_by_width: BTreeMap<CoordNm, Vec<(PointNm, PointNm)>> = BTreeMap::new();
    let mut arcs_by_width: BTreeMap<CoordNm, Vec<String>> = BTreeMap::new();
    for track in &graph.tracks {
        if track.layer != layer {
            continue;
        }
        let width_key = ((track.width_nm.saturating_add(500) / 1_000) * 1_000).max(1_000);
        if let Some(mid) = track.mid {
            let (s, e) = if (track.start.x, track.start.y) <= (track.end.x, track.end.y) {
                (track.start, track.end)
            } else {
                (track.end, track.start)
            };
            if let Ok(pts) = arc(s, mid, e) {
                if let Some(p) = ring_path_string(&pts, false, 0) {
                    arcs_by_width.entry(width_key).or_default().push(p);
                    continue;
                }
            }
        }
        straight_by_width
            .entry(width_key)
            .or_default()
            .push((track.start, track.end));
    }

    let mut width_keys: Vec<CoordNm> = straight_by_width
        .keys()
        .chain(arcs_by_width.keys())
        .copied()
        .collect();
    width_keys.sort_unstable();
    width_keys.dedup();

    let mut tracks_by_width: BTreeMap<CoordNm, String> = BTreeMap::new();
    for width_key in width_keys {
        let mut path_parts = Vec::new();
        if let Some(segs) = straight_by_width.remove(&width_key) {
            for (a, b) in merge_collinear_segments(segs) {
                let mut seg_d = String::with_capacity(24);
                append_compact_ring_path(&mut seg_d, &[a, b], false);
                if !seg_d.is_empty() {
                    path_parts.push(seg_d);
                }
            }
        }
        if let Some(arcs) = arcs_by_width.remove(&width_key) {
            path_parts.extend(arcs);
        }
        tracks_by_width.insert(width_key, join_sorted_paths(path_parts));
    }

    let style_attr = if matches!(layer, "F.Cu" | "B.Cu") {
        ""
    } else {
        " style=\"display:none\""
    };
    let _ = writeln!(
        svg,
        "<g id=\"{dom_id}\" data-layer=\"{}\"{style_attr}>",
        escape_attr(layer)
    );
    if !zone_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path class=\"zone\" d=\"{zone_d}\" fill=\"{color}\" fill-opacity=\"{zone_opacity}\" fill-rule=\"evenodd\"/>"
        );
    }
    for (width_nm, path_d) in tracks_by_width {
        let _ = writeln!(
            svg,
            "  <path class=\"track\" d=\"{path_d}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
            format_nm_mm(width_nm)
        );
    }
    if !solids.is_empty() {
        let _ = writeln!(
            svg,
            "  <g fill=\"{color}\" opacity=\"0.92\" fill-rule=\"evenodd\">"
        );
        for d in solids {
            let _ = writeln!(svg, "    <path class=\"pad\" d=\"{d}\"/>");
        }
        svg.push_str("  </g>\n");
    }
    let mut rings = Vec::new();
    for (i, via) in graph.vias.iter().enumerate() {
        if via.layers.iter().any(|l| l == layer) && !stripped(Feature::Via(i)) {
            let diameter = via
                .layer_diameters
                .get(layer)
                .copied()
                .unwrap_or(via.diameter_nm);
            if diameter > via.drill_nm {
                rings.push((via.center.x, via.center.y, diameter, via.drill_nm));
            }
        }
    }
    rings.sort_unstable();
    for (x, y, diameter, drill) in rings {
        let width = (diameter - drill) / 2;
        let radius = drill / 2 + width / 2;
        let _ = writeln!(
            svg,
            "  <circle class=\"via\" cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{}\"/>",
            format_nm_mm(x),
            format_nm_mm(y),
            format_nm_mm(radius),
            format_nm_mm(width)
        );
    }
    svg.push_str("</g>\n");
}

fn render_silkscreen_layer_group(
    svg: &mut String,
    dom_id: &str,
    layer: &str,
    color: &str,
    visible: bool,
    graph: &DesignGraph,
) {
    let mut filled_paths = Vec::new();
    let mut stroked_paths = Vec::new();
    for item in &graph.silkscreen {
        if item.layer != layer || item.ink.is_empty() {
            continue;
        }
        if item.filled || item.text.is_none() {
            push_region_paths(&mut filled_paths, &item.ink, SILK_SIMPLIFY_TOL_NM);
        } else {
            push_region_paths(&mut stroked_paths, &item.ink, SILK_SIMPLIFY_TOL_NM);
        }
    }
    let filled_d = join_sorted_paths(filled_paths);
    let stroked_d = join_sorted_paths(stroked_paths);
    let style_attr = if visible {
        ""
    } else {
        " style=\"display:none\""
    };
    let _ = writeln!(
        svg,
        "<g id=\"{dom_id}\" data-layer=\"{}\"{style_attr}>",
        escape_attr(layer)
    );
    if !filled_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path d=\"{filled_d}\" fill=\"{color}\" fill-opacity=\"0.78\" fill-rule=\"evenodd\"/>"
        );
    }
    if !stroked_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path d=\"{stroked_d}\" fill=\"none\" stroke=\"{color}\" stroke-opacity=\"0.65\" stroke-width=\"0.12\" stroke-linejoin=\"round\"/>"
        );
    }
    svg.push_str("</g>\n");
}

fn render_drills_group(svg: &mut String, graph: &DesignGraph) {
    let mut hole_paths = Vec::new();
    for pad in &graph.pads {
        if !pad.hole.is_empty() {
            push_region_paths(&mut hole_paths, &pad.hole, COPPER_SIMPLIFY_TOL_NM);
        }
    }
    let hole_d = join_sorted_paths(hole_paths);

    let mut vias: Vec<_> = graph
        .vias
        .iter()
        .map(|v| (v.center.x, v.center.y, v.drill_nm))
        .collect();
    vias.sort_unstable();

    svg.push_str("<g id=\"layer-drills\" data-layer=\"Drills\">\n");
    for (x, y, drill_nm) in vias {
        let cx = format_nm_mm(x);
        let cy = format_nm_mm(y);
        let drill_r = format_nm_mm(drill_nm / 2);
        let _ = writeln!(
            svg,
            "  <circle cx=\"{cx}\" cy=\"{cy}\" r=\"{drill_r}\" fill=\"#0b0f14\"/>"
        );
    }
    if !hole_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path d=\"{hole_d}\" fill=\"#0b0f14\" stroke=\"#94a3b8\" stroke-width=\"0.06\" fill-rule=\"evenodd\"/>"
        );
    }
    svg.push_str("</g>\n");
}

fn render_outline_group(svg: &mut String, graph: &DesignGraph, stroke_mm: f64) {
    let mut loop_paths = Vec::new();
    for ring in &graph.board_outline.loops {
        if ring.len() >= 3 {
            if let Some(s) = ring_path_string(ring, true, COPPER_SIMPLIFY_TOL_NM) {
                loop_paths.push(s);
            }
        }
    }
    let loop_d = join_sorted_paths(loop_paths);
    let mut open_paths = Vec::new();
    for ring in &graph.board_outline.open_edges {
        if ring.len() >= 2 {
            if let Some(s) = ring_path_string(ring, false, 0) {
                open_paths.push(s);
            }
        }
    }
    let open_d = join_sorted_paths(open_paths);

    let sw = format_f64_mm(stroke_mm);
    svg.push_str("<g id=\"layer-edge-cuts\" data-layer=\"Edge.Cuts\">\n");
    if !loop_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path class=\"board-outline\" d=\"{loop_d}\" fill=\"none\" stroke=\"#facc15\" stroke-width=\"{sw}\" stroke-linejoin=\"round\"/>"
        );
    }
    if !open_d.is_empty() {
        let _ = writeln!(
            svg,
            "  <path class=\"board-outline-open\" d=\"{open_d}\" fill=\"none\" stroke=\"#ef4444\" stroke-width=\"{sw}\" stroke-dasharray=\"0.8 0.4\" stroke-linecap=\"round\"/>"
        );
    }
    svg.push_str("</g>\n");
}

fn render_substrate_underlay(svg: &mut String, graph: &DesignGraph) {
    let mut loop_paths = Vec::new();
    for ring in &graph.board_outline.loops {
        if ring.len() >= 3 {
            if let Some(s) = ring_path_string(ring, true, COPPER_SIMPLIFY_TOL_NM) {
                loop_paths.push(s);
            }
        }
    }
    let loop_d = join_sorted_paths(loop_paths);
    if !loop_d.is_empty() {
        let _ = writeln!(
            svg,
            "<g id=\"layer-substrate\"><path d=\"{loop_d}\" fill=\"#10241b\" fill-rule=\"evenodd\"/></g>"
        );
    }
}

fn render_overlays_group(
    svg: &mut String,
    all_diags: &[(&Diagnostic, bool)],
    marker_radius_mm: f64,
    default_span_mm: f64,
) -> Vec<DiagFocus> {
    let mut focus_list = Vec::with_capacity(all_diags.len());
    let pin_stroke = format_f64_mm((marker_radius_mm * 0.28).max(0.06));
    let font_size = format_f64_mm((marker_radius_mm * 1.1).max(0.35));

    svg.push_str("<g id=\"layer-overlays\" data-layer=\"Overlays\">\n");
    for (idx, (diag, waived)) in all_diags.iter().enumerate() {
        let mut fbox = BBoxNm::default();
        let sev_str = match diag.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        let color = severity_color(diag.severity, *waived);
        let mut group_body = String::new();

        for prim in &diag.overlay_geometry {
            match prim {
                OverlayPrimitive::Polygon { ring_mm, style } => {
                    if ring_mm.len() >= 3 {
                        let mut d = String::new();
                        for (i, &(x, y)) in ring_mm.iter().enumerate() {
                            fbox.include_mm(x, y);
                            let cmd = if i == 0 { 'M' } else { 'L' };
                            let _ = write!(d, "{cmd}{} {}", format_f64_mm(x), format_f64_mm(y));
                        }
                        d.push('Z');
                        let stroke = overlay_style_stroke(*style);
                        let fill = overlay_style_fill(*style);
                        let sw = format_f64_mm((marker_radius_mm * 0.25).max(0.08));
                        let _ = writeln!(
                            group_body,
                            "    <path class=\"ov-poly\" d=\"{d}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\" stroke-linejoin=\"round\"/>"
                        );
                    }
                }
                OverlayPrimitive::Polyline {
                    points_mm,
                    width_mm,
                    dashed,
                    style,
                } => {
                    if points_mm.len() >= 2 {
                        let mut d = String::new();
                        for (i, &(x, y)) in points_mm.iter().enumerate() {
                            fbox.include_mm(x, y);
                            let cmd = if i == 0 { 'M' } else { 'L' };
                            let _ = write!(d, "{cmd}{} {}", format_f64_mm(x), format_f64_mm(y));
                        }
                        let stroke = overlay_style_stroke(*style);
                        let sw = format_f64_mm(width_mm.max(marker_radius_mm * 0.22).max(0.10));
                        let dash = if *dashed {
                            format!(
                                " stroke-dasharray=\"{} {}\"",
                                format_f64_mm((marker_radius_mm * 0.7).max(0.3)),
                                format_f64_mm((marker_radius_mm * 0.45).max(0.2))
                            )
                        } else {
                            String::new()
                        };
                        let _ = writeln!(
                            group_body,
                            "    <path class=\"ov-line\" d=\"{d}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{dash} stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
                        );
                    }
                }
                OverlayPrimitive::PointMarker {
                    x_mm,
                    y_mm,
                    radius_mm,
                    label,
                } => {
                    let r = radius_mm.abs().max(marker_radius_mm * 0.6);
                    fbox.include_mm(x_mm - r, y_mm - r);
                    fbox.include_mm(x_mm + r, y_mm + r);
                    let cx = format_f64_mm(*x_mm);
                    let cy = format_f64_mm(*y_mm);
                    let rs = format_f64_mm(r);
                    let _ = writeln!(
                        group_body,
                        "    <circle class=\"ov-point\" cx=\"{cx}\" cy=\"{cy}\" r=\"{rs}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{pin_stroke}\"/>"
                    );
                    if let Some(lbl) = label.as_deref().filter(|s| !s.is_empty()) {
                        let ty = format_f64_mm(y_mm - r - marker_radius_mm * 0.35);
                        let _ = writeln!(
                            group_body,
                            "    <text class=\"ov-label\" x=\"{cx}\" y=\"{ty}\" fill=\"{color}\" font-size=\"{font_size}\" text-anchor=\"middle\">{}</text>",
                            escape_attr(lbl)
                        );
                    }
                }
            }
        }

        let primary_xy = match (diag.location.x_nm, diag.location.y_nm) {
            (Some(x), Some(y)) => {
                fbox.include_xy(x, y);
                Some((format_nm_mm(x), format_nm_mm(y)))
            }
            _ => match (diag.location.x_mm, diag.location.y_mm) {
                (Some(x), Some(y)) if x.is_finite() && y.is_finite() => {
                    fbox.include_mm(x, y);
                    Some((format_f64_mm(x), format_f64_mm(y)))
                }
                _ => None,
            },
        };

        if let Some((px, py)) = primary_xy {
            let num = idx + 1;
            let ring_r = format_f64_mm(marker_radius_mm * 0.95);
            let tick_in = format_f64_mm(marker_radius_mm * 0.45);
            let tick_out = format_f64_mm(marker_radius_mm * 1.45);
            let badge_off = format_f64_mm(marker_radius_mm * 1.15);
            let badge_r = format_f64_mm(marker_radius_mm * 0.72);
            let badge_font = format_f64_mm(marker_radius_mm * 0.85);
            let _ = writeln!(
                group_body,
                "    <g class=\"ov-pin-group\" transform=\"translate({px} {py})\"><g class=\"ov-pin-scale\">\n\
      <circle class=\"ov-halo\" cx=\"0\" cy=\"0\" r=\"{ring_r}\" fill=\"{color}\" fill-opacity=\"0.12\" stroke=\"{color}\" stroke-width=\"{pin_stroke}\"/>\n\
      <path class=\"ov-cross\" d=\"M-{tick_out} 0H-{tick_in}M{tick_in} 0H{tick_out}M0 -{tick_out}V-{tick_in}M0 {tick_in}V{tick_out}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{pin_stroke}\" stroke-linecap=\"round\"/>\n\
      <circle class=\"ov-pin\" cx=\"{badge_off}\" cy=\"-{badge_off}\" r=\"{badge_r}\" fill=\"{color}\" stroke=\"#0b0f14\" stroke-width=\"{pin_stroke}\"/>\n\
      <text class=\"ov-num\" x=\"{badge_off}\" y=\"-{badge_off}\" fill=\"#0b0f14\" font-size=\"{badge_font}\" font-weight=\"700\" text-anchor=\"middle\" dominant-baseline=\"central\">{num}</text>\n\
    </g></g>"
            );
        }

        if !group_body.is_empty() {
            let waived_attr = if *waived { "true" } else { "false" };
            let _ = writeln!(
                svg,
                "  <g class=\"overlay-item sev-{sev_str}{}\" data-diag-idx=\"{idx}\" data-engine=\"{}\" data-severity=\"{sev_str}\" data-waived=\"{waived_attr}\" data-rule=\"{}\">",
                if *waived { " is-waived" } else { "" },
                escape_attr(&diag.engine),
                escape_attr(&diag.rule_id),
            );
            svg.push_str(&group_body);
            svg.push_str("  </g>\n");
        }

        if !fbox.empty {
            let cx_mm = ((fbox.min_x as f64 + fbox.max_x as f64) * 0.5) / 1_000_000.0;
            let cy_mm = ((fbox.min_y as f64 + fbox.max_y as f64) * 0.5) / 1_000_000.0;
            let w_mm = (fbox.max_x - fbox.min_x) as f64 / 1_000_000.0;
            let h_mm = (fbox.max_y - fbox.min_y) as f64 / 1_000_000.0;
            let span_mm = w_mm.max(h_mm).mul_add(2.4, 6.0).max(default_span_mm);
            focus_list.push(DiagFocus {
                index: idx,
                has_location: true,
                cx_mm,
                cy_mm,
                span_mm,
            });
        } else {
            focus_list.push(DiagFocus {
                index: idx,
                has_location: false,
                cx_mm: 0.0,
                cy_mm: 0.0,
                span_mm: default_span_mm,
            });
        }
    }
    svg.push_str("</g>\n");
    focus_list
}

/// Render a deterministic 2D SVG representation of `graph` and all active/waived
/// diagnostic overlays from `report`.
#[must_use]
pub fn render_board_svg(report: &ReportV1, graph: &DesignGraph) -> SvgBoard {
    let needs_connectivity = graph.vias.iter().any(|v| v.remove_unused_layers)
        || graph.pads.iter().any(|p| p.remove_unused_layers);
    let index = needs_connectivity
        .then(|| SpatialIndex::build(graph).ok())
        .flatten();
    render_board_svg_with_index(report, graph, index.as_ref())
}

pub(crate) fn render_board_svg_with_index(
    report: &ReportV1,
    graph: &DesignGraph,
    spatial: Option<&SpatialIndex>,
) -> SvgBoard {
    let all_diags: Vec<(&Diagnostic, bool)> = report
        .diagnostics
        .iter()
        .map(|d| (d, false))
        .chain(report.waived_diagnostics.iter().map(|d| (d, true)))
        .collect();
    let diag_refs: Vec<&Diagnostic> = all_diags.iter().map(|(d, _)| *d).collect();
    let (bbox, has_pcb) = compute_board_bbox(graph, &diag_refs);

    let (vx, vy, vw, vh) = if bbox.empty {
        (0.0, 0.0, 100.0, 60.0)
    } else {
        let min_x = bbox.min_x as f64 / 1_000_000.0;
        let min_y = bbox.min_y as f64 / 1_000_000.0;
        let max_x = bbox.max_x as f64 / 1_000_000.0;
        let max_y = bbox.max_y as f64 / 1_000_000.0;
        let raw_w = (max_x - min_x).max(4.0);
        let raw_h = (max_y - min_y).max(4.0);
        let pad = (raw_w.max(raw_h) * 0.06).clamp(2.0, 15.0);
        (
            min_x - pad,
            min_y - pad,
            raw_w + 2.0 * pad,
            raw_h + 2.0 * pad,
        )
    };

    let diag_extent = (vw * vw + vh * vh).sqrt();
    let marker_radius_mm = (diag_extent * 0.011).clamp(0.45, 2.6);
    let outline_stroke_mm = (diag_extent * 0.0022).clamp(0.12, 0.45);
    let default_span_mm = (vw.max(vh) * 0.22).clamp(10.0, 40.0);

    // Collect inner copper layers deterministically in numeric stackup order.
    let mut inner_layers: Vec<String> = graph
        .stackup
        .copper
        .keys()
        .filter(|name| name.as_str() != "F.Cu" && name.as_str() != "B.Cu")
        .cloned()
        .collect();
    inner_layers.sort_by_key(|name| {
        let num = name
            .strip_prefix("In")
            .and_then(|s| s.strip_suffix(".Cu"))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        (num, name.clone())
    });

    let mut layers = Vec::new();
    let mut svg = String::with_capacity(4096);
    let _ = writeln!(
        svg,
        "<svg id=\"bp-svg\" xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\" preserveAspectRatio=\"xMidYMid meet\" role=\"img\" aria-label=\"Interactive PCB layout and verification overlay viewport\">",
        format_f64_mm(vx),
        format_f64_mm(vy),
        format_f64_mm(vw),
        format_f64_mm(vh),
    );
    svg.push_str("<g id=\"bp-world\">\n");

    if has_pcb {
        render_substrate_underlay(&mut svg, graph);

        // Back silkscreen -> B.Cu -> Inner copper -> F.Cu -> Drills -> F.SilkS -> Edge.Cuts -> Overlays
        let has_b_silks = graph
            .silkscreen
            .iter()
            .any(|s| s.layer == "B.SilkS" && !s.ink.is_empty());
        if has_b_silks {
            render_silkscreen_layer_group(
                &mut svg,
                "layer-b-silks",
                "B.SilkS",
                "#93c5fd",
                true,
                graph,
            );
            layers.push(LayerToggle {
                id: "layer-b-silks".to_owned(),
                label: "B.SilkS".to_owned(),
                color: "#93c5fd".to_owned(),
                default_visible: true,
            });
        }

        render_copper_layer_group(
            &mut svg,
            "layer-b-cu",
            "B.Cu",
            "#2563eb",
            "0.26",
            graph,
            spatial,
        );
        layers.push(LayerToggle {
            id: "layer-b-cu".to_owned(),
            label: "B.Cu".to_owned(),
            color: "#2563eb".to_owned(),
            default_visible: true,
        });

        for (idx, inner) in inner_layers.iter().enumerate() {
            let dom_id = layer_dom_id(inner);
            let color = inner_layer_color(idx);
            render_copper_layer_group(&mut svg, &dom_id, inner, color, "0.18", graph, spatial);
            layers.push(LayerToggle {
                id: dom_id,
                label: inner.clone(),
                color: color.to_owned(),
                default_visible: false,
            });
        }

        render_copper_layer_group(
            &mut svg,
            "layer-f-cu",
            "F.Cu",
            "#dc2626",
            "0.26",
            graph,
            spatial,
        );
        layers.push(LayerToggle {
            id: "layer-f-cu".to_owned(),
            label: "F.Cu".to_owned(),
            color: "#dc2626".to_owned(),
            default_visible: true,
        });

        render_drills_group(&mut svg, graph);
        layers.push(LayerToggle {
            id: "layer-drills".to_owned(),
            label: "Drills".to_owned(),
            color: "#cbd5e1".to_owned(),
            default_visible: true,
        });

        let has_f_silks = graph
            .silkscreen
            .iter()
            .any(|s| s.layer == "F.SilkS" && !s.ink.is_empty());
        if has_f_silks {
            render_silkscreen_layer_group(
                &mut svg,
                "layer-f-silks",
                "F.SilkS",
                "#e2e8f0",
                true,
                graph,
            );
            layers.push(LayerToggle {
                id: "layer-f-silks".to_owned(),
                label: "F.SilkS".to_owned(),
                color: "#e2e8f0".to_owned(),
                default_visible: true,
            });
        }

        render_outline_group(&mut svg, graph, outline_stroke_mm);
        layers.push(LayerToggle {
            id: "layer-edge-cuts".to_owned(),
            label: "Edge.Cuts".to_owned(),
            color: "#facc15".to_owned(),
            default_visible: true,
        });
    }

    let diag_focus = render_overlays_group(&mut svg, &all_diags, marker_radius_mm, default_span_mm);
    layers.push(LayerToggle {
        id: "layer-overlays".to_owned(),
        label: "Overlays".to_owned(),
        color: "#c084fc".to_owned(),
        default_visible: true,
    });

    svg.push_str("</g>\n</svg>\n");

    // Put F.Cu and Edge.Cuts first in the toolbar for natural hardware ergonomics.
    layers.sort_by_key(|l| match l.id.as_str() {
        "layer-f-cu" => (0, l.label.clone()),
        "layer-b-cu" => (1, l.label.clone()),
        "layer-drills" => (3, l.label.clone()),
        "layer-f-silks" => (4, l.label.clone()),
        "layer-b-silks" => (5, l.label.clone()),
        "layer-edge-cuts" => (6, l.label.clone()),
        "layer-overlays" => (7, l.label.clone()),
        _ => (2, l.label.clone()),
    });

    SvgBoard {
        markup: svg,
        view_box: [vx, vy, vw, vh],
        has_pcb,
        layers,
        diag_focus,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_nm_mm_is_exact_and_trimmed() {
        assert_eq!(format_nm_mm(0), "0");
        assert_eq!(format_nm_mm(-100), "0");
        assert_eq!(format_nm_mm(1_000_000), "1");
        assert_eq!(format_nm_mm(1_500_000), "1.5");
        assert_eq!(format_nm_mm(1_250_000), "1.25");
        assert_eq!(format_nm_mm(1_256_500), "1.257");
        assert_eq!(format_nm_mm(-2_005_000), "-2.005");
        assert_eq!(format_nm_mm(127_000), "0.127");
    }

    #[test]
    fn compact_relative_path_uses_hv_and_simplifies_dense_circles() {
        let rect = vec![
            PointNm::new(10_000_000, 20_000_000),
            PointNm::new(15_000_000, 20_000_000),
            PointNm::new(15_000_000, 22_500_000),
            PointNm::new(10_000_000, 22_500_000),
        ];
        assert_eq!(
            ring_path_string(&rect, true, COPPER_SIMPLIFY_TOL_NM).as_deref(),
            Some("M10 20h5v2.5h-5Z")
        );

        let mut circle = Vec::with_capacity(64);
        for i in 0..64 {
            let theta = std::f64::consts::TAU * (i as f64) / 64.0;
            circle.push(PointNm::new(
                (500_000.0 * theta.cos()).round() as i64,
                (500_000.0 * theta.sin()).round() as i64,
            ));
        }
        let simplified = simplify_closed_ring(&circle, COPPER_SIMPLIFY_TOL_NM);
        assert!(simplified.len() < 24 && simplified.len() >= 8);
    }
}
