use super::*;
use boardproof_ir::{
    BoardOutline, CopperGraphic, CopperZone, FillState, Pad, PadGeometry, Via, ZonePolygon,
    geometry::*,
};
use std::collections::BTreeSet;

type P = PointNm;
type Result<T> = std::result::Result<T, ParseError>;

fn uuid(n: Node<'_, '_>) -> Option<String> {
    value(n, "uuid")
        .or_else(|| value(n, "tstamp"))
        .map(str::to_owned)
}
fn teardrops(n: Node<'_, '_>) -> Result<Option<boardproof_ir::Teardrops>> {
    let Some(t) = child(n, "teardrops") else {
        return Ok(None);
    };
    let ratio = |key| {
        value(t, key)
            .map(|s| {
                s.parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| ParseError::at(t.span(), "invalid teardrop ratio"))
            })
            .transpose()
    };
    Ok(Some(boardproof_ir::Teardrops {
        enabled: value(t, "enabled") == Some("yes"),
        max_length_nm: child(t, "max_length")
            .map(|v| dimension(v, 0))
            .transpose()?,
        max_width_nm: child(t, "max_width").map(|v| dimension(v, 0)).transpose()?,
        curved_edges: value(t, "curved_edges") == Some("yes"),
        allow_two_segments: value(t, "allow_two_segments") == Some("yes"),
        prefer_zone_connections: value(t, "prefer_zone_connections") == Some("yes"),
        best_length_ratio: ratio("best_length_ratio")?,
        best_width_ratio: ratio("best_width_ratio")?,
        filter_ratio: ratio("filter_ratio")?,
    }))
}
fn nm(n: Node<'_, '_>, key: &str) -> Result<i64> {
    let v = required(n, key)?;
    dimension(v, 0)
}
fn dimension(n: Node<'_, '_>, index: usize) -> Result<i64> {
    let v = length(n, index)?;
    if !(0..=i64::from(i32::MAX)).contains(&v) {
        return Err(ParseError::at(
            n.span(),
            "dimension outside integer polygon range",
        ));
    }
    Ok(v)
}
fn xy(n: Node<'_, '_>, key: &str) -> Result<P> {
    point(required(n, key)?)
}
fn flag(n: Node<'_, '_>, key: &str) -> bool {
    child(n, key).is_some_and(|v| scalar(v, 0) != Some("no"))
        || n.children().any(|v| v.text() == Some(key))
}

fn zone_connections(n: Node<'_, '_>) -> Vec<String> {
    child(n, "zone_layer_connections")
        .into_iter()
        .flat_map(|v| v.children().skip(1))
        .filter_map(Node::text)
        .map(str::to_owned)
        .collect()
}

fn layers(n: Node<'_, '_>, graph: &DesignGraph) -> Vec<String> {
    let names: Vec<_> = child(n, "layers")
        .into_iter()
        .flat_map(|v| v.children().skip(1).filter_map(Node::text))
        .chain(value(n, "layer"))
        .collect();
    graph
        .stackup
        .copper
        .keys()
        .filter(|s| {
            names.iter().any(|n| {
                *n == *s
                    || *n == "*.Cu"
                    || (*n == "F&B.Cu" && matches!(s.as_str(), "F.Cu" | "B.Cu"))
            })
        })
        .cloned()
        .collect()
}
#[derive(Clone, Copy)]
struct Pose {
    origin: P,
    angle: f64,
}
impl Pose {
    fn read(n: Node<'_, '_>) -> Result<Self> {
        let Some(at) = child(n, "at") else {
            return Ok(Self::identity());
        };
        let angle = scalar(at, 2)
            .unwrap_or("0")
            .parse::<f64>()
            .ok()
            .filter(|a| a.is_finite())
            .ok_or_else(|| ParseError::at(at.span(), "invalid angle"))?;
        Ok(Self {
            origin: point(at)?,
            angle,
        })
    }
    fn identity() -> Self {
        Self {
            origin: P::new(0, 0),
            angle: 0.0,
        }
    }
    fn map(self, p: P) -> P {
        place(p, self.origin, self.angle)
    }
}
fn arc_points(n: Node<'_, '_>) -> Result<Ring> {
    arc_with_error(
        xy(n, "start")?,
        xy(n, "mid")?,
        xy(n, "end")?,
        BOUNDARY_ERROR_NM,
    )
    .map_err(|e| ParseError::at(n.span(), e))
}
fn pts(n: Node<'_, '_>) -> Result<Ring> {
    let mut path = Ring::new();
    for item in required(n, "pts")?.children().skip(1) {
        match tag(item) {
            "xy" => path.push(point(item)?),
            "arc" => path.extend(arc_points(item)?),
            _ => {}
        }
    }
    path.dedup();
    Ok(path)
}

fn curve_controls(n: Node<'_, '_>) -> Result<[P; 4]> {
    required(n, "pts")?
        .children()
        .filter(|v| v.is_list("xy"))
        .map(point)
        .collect::<Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| ParseError::at(n.span(), "a cubic curve needs four control points"))
}
fn graphic_path(n: Node<'_, '_>) -> Result<Option<(Ring, bool)>> {
    let shape = tag(n).split_once('_').map(|v| v.1).unwrap_or("");
    Ok(Some(match shape {
        "line" => (vec![xy(n, "start")?, xy(n, "end")?], false),
        "arc" => (arc_points(n)?, false),
        "curve" => {
            let curve = curve_controls(n)?;
            (
                bezier_with_error(&curve, BOUNDARY_ERROR_NM)
                    .map_err(|e| ParseError::at(n.span(), e))?,
                false,
            )
        }
        "circle" => {
            let c = xy(n, "center")?;
            let radius = distance(c, xy(n, "end")?);
            if radius > i32::MAX as f64 / 2.0 {
                return Err(ParseError::at(
                    n.span(),
                    "circle exceeds integer clipping range",
                ));
            }
            (circle_with_error(c, radius, BOUNDARY_ERROR_NM), true)
        }
        "rect" => {
            let a = xy(n, "start")?;
            let b = xy(n, "end")?;
            (vec![a, P::new(a.x, b.y), b, P::new(b.x, a.y)], true)
        }
        "poly" => (pts(n)?, true),
        _ => return Ok(None),
    }))
}

fn stroke_width(n: Node<'_, '_>) -> Result<i64> {
    Ok(child(n, "stroke")
        .and_then(|s| child(s, "width"))
        .or_else(|| child(n, "width"))
        .map(|w| length(w, 0))
        .transpose()?
        .unwrap_or(0))
}
fn solid_fill(n: Node<'_, '_>) -> bool {
    match value(n, "fill") {
        Some(mode) => matches!(mode, "yes" | "solid"),
        None => matches!(tag(n), "fp_poly" | "gr_poly"),
    }
}
fn painted(n: Node<'_, '_>, mut path: Ring, closed: bool) -> Result<Region> {
    let mut region = vec![];
    if closed && solid_fill(n) {
        region.extend(
            boolean(std::slice::from_ref(&path), &[], Boolean::Normalize)
                .map_err(|e| ParseError::at(n.span(), e))?
                .into_iter()
                .flatten(),
        );
    }
    let width = stroke_width(n)?;
    if width > 0 && !path.is_empty() {
        if closed {
            path.push(path[0]);
        }
        region.extend(
            stroke_with_error(&path, width, BOUNDARY_ERROR_NM)
                .map_err(|e| ParseError::at(n.span(), e))?,
        );
    }
    union(&region).map_err(|e| ParseError::at(n.span(), e))
}

// Keep cached glyph polygons when available. Stroke-font text without a cache
// uses the saved height, advance and justification for its layout envelope.
fn text_box(n: Node<'_, '_>, pose: Pose, text: &str, size: Option<P>) -> Result<Region> {
    if let Some(cache) = child(n, "render_cache") {
        let rings = cache
            .children()
            .filter(|v| v.is_list("polygon"))
            .map(pts)
            .collect::<Result<Vec<_>>>()?;
        if !rings.is_empty() {
            return Ok(rings
                .into_iter()
                .map(|r| r.into_iter().map(|p| pose.map(p)).collect())
                .collect());
        }
    }
    let effects = child(n, "effects");
    let Some(size) = size else {
        return Ok(vec![]);
    };
    let w = size
        .x
        .checked_mul(text.lines().map(|s| s.chars().count()).max().unwrap_or(0) as i64)
        .ok_or(ParseError::Overflow)?;
    let h = size
        .y
        .checked_mul(text.lines().count() as i64)
        .ok_or(ParseError::Overflow)?;
    let justify = effects.and_then(|v| child(v, "justify"));
    let has = |s: &str| justify.is_some_and(|j| j.children().any(|v| v.text() == Some(s)));
    let x = if has("left") {
        0
    } else if has("right") {
        -w
    } else {
        -w / 2
    };
    let y = if has("top") {
        0
    } else if has("bottom") {
        -h
    } else {
        -h / 2
    };
    let at = Pose::read(n)?;
    Ok(vec![
        [
            P::new(x, y),
            P::new(x + w, y),
            P::new(x + w, y + h),
            P::new(x, y + h),
        ]
        .into_iter()
        .map(|p| place(p, pose.map(at.origin), at.angle))
        .collect(),
    ])
}
fn graphic(
    n: Node<'_, '_>,
    pose: Pose,
    owner: Option<usize>,
    nets: &NetTable<'_>,
    g: &mut DesignGraph,
) -> Result<()> {
    let Some(layer) = value(n, "layer") else {
        return Ok(());
    };
    let silk = matches!(layer, "F.SilkS" | "B.SilkS");
    let hidden =
        |v| value(v, "hide") == Some("yes") || v.children().any(|c| c.text() == Some("hide"));
    if silk && (hidden(n) || child(n, "effects").is_some_and(hidden)) {
        return Ok(());
    }
    if silk && matches!(tag(n), "gr_text" | "fp_text" | "property") {
        let i = usize::from(!n.is_list("gr_text"));
        let font = child(n, "effects").and_then(|v| child(v, "font"));
        // KiCad serializes font size in height, width order.
        let size = font
            .and_then(|f| child(f, "size"))
            .map(|s| -> Result<P> { Ok(P::new(dimension(s, 1)?, dimension(s, 0)?)) })
            .transpose()?;
        g.silkscreen.push(boardproof_ir::SilkscreenItem {
            layer: layer.into(),
            source_line: n.span().line.try_into().ok(),
            footprint: owner,
            estimated_text_bounds: !child(n, "render_cache")
                .is_some_and(|v| v.children().any(|p| p.is_list("polygon"))),
            filled: false,
            ink: text_box(n, pose, scalar(n, i).unwrap_or(""), size)?,
            text_height_nm: size.map(|s| s.y),
            stroke_width_nm: font
                .and_then(|v| child(v, "thickness"))
                .map(|v| dimension(v, 0))
                .transpose()?
                .unwrap_or(0),
            text: scalar(n, i).map(str::to_owned),
            anchor: Some(pose.map(Pose::read(n)?.origin)),
        });
        return Ok(());
    }
    if !silk && layer != "Edge.Cuts" && !g.stackup.copper.contains_key(layer) {
        return Ok(());
    }
    let Some((path, closed)) = graphic_path(n)? else {
        return Ok(());
    };
    let path: Ring = path.into_iter().map(|p| pose.map(p)).collect();
    if layer == "Edge.Cuts" {
        if tag(n).ends_with("_curve") {
            g.board_outline
                .curves
                .push(boardproof_ir::OutlineCurve::Bezier(
                    curve_controls(n)?.map(|p| pose.map(p)),
                ));
        }
        if tag(n).ends_with("_arc") {
            g.board_outline
                .curves
                .push(boardproof_ir::OutlineCurve::Arc([
                    pose.map(xy(n, "start")?),
                    pose.map(xy(n, "mid")?),
                    pose.map(xy(n, "end")?),
                ]));
        }
        if closed {
            g.board_outline.loops.push(path)
        } else if path.len() > 1 {
            g.board_outline.open_edges.push(path);
        }
    } else {
        if silk {
            g.silkscreen.push(boardproof_ir::SilkscreenItem {
                layer: layer.into(),
                source_line: n.span().line.try_into().ok(),
                footprint: owner,
                estimated_text_bounds: false,
                filled: closed && solid_fill(n),
                ink: painted(n, path, closed)?,
                text: None,
                text_height_nm: None,
                stroke_width_nm: stroke_width(n)?,
                anchor: None,
            });
            return Ok(());
        }
        g.copper_graphics.push(CopperGraphic {
            uuid: uuid(n),
            source_line: n.span().line.try_into().ok(),
            layer: layer.into(),
            net: net(n, nets)?,
            footprint: owner,
            copper: painted(n, path, closed)?,
        });
    }
    Ok(())
}

fn rounded_rect(w: i64, h: i64, r: i64, bevel: i64, corners: &[String]) -> Ring {
    let (x, y) = (w / 2, h / 2);
    let r = r.min(x).min(y).max(0);
    let mut points = Ring::new();
    for (sx, sy, from, corner) in [
        (1, 1, 0.0_f64, "bottom_right"),
        (-1, 1, 90.0, "bottom_left"),
        (-1, -1, 180.0, "top_left"),
        (1, -1, 270.0, "top_right"),
    ] {
        let chamfered = corners.iter().any(|c| c == corner);
        let r = if chamfered { bevel.min(x).min(y) } else { r };
        let center = P::new(sx * (x - r), sy * (y - r));
        if r == 0 {
            points.push(center);
            continue;
        }
        let steps = if chamfered {
            1
        } else {
            circle_with_error(P::new(0, 0), r as f64, BOUNDARY_ERROR_NM)
                .len()
                .div_ceil(4)
        };
        for i in 0..=steps {
            points.push(place(
                P::new(r, 0),
                center,
                -(from + 90.0 * i as f64 / steps as f64),
            ));
        }
    }
    points.reverse();
    points.dedup();
    points
}

fn oval(w: i64, h: i64) -> Ring {
    let r = w.min(h) as f64 / 2.0;
    let (x, y) = ((w - h).max(0) / 2, (h - w).max(0) / 2);
    capsule(P::new(-x, -y), P::new(x, y), r)
}
fn pad_shape(
    n: Node<'_, '_>,
    shape: &str,
    orient: Pose,
    offset: P,
) -> Result<(PadGeometry, Region)> {
    let size = required(n, "size")?;
    let (w, h) = (dimension(size, 0)?, dimension(size, 1)?);
    let ratio = |key| {
        value(n, key)
            .map(|v| {
                v.parse::<f64>()
                    .ok()
                    .filter(|r| (0.0..=0.5).contains(r))
                    .ok_or_else(|| ParseError::at(n.span(), format!("invalid {key}")))
            })
            .transpose()
    };
    let mut geometry = PadGeometry {
        shape: shape.to_owned(),
        size_nm: P::new(w, h),
        offset_nm: offset,
        rect_delta_nm: child(n, "rect_delta").map(point).transpose()?,
        roundrect_ratio: ratio("roundrect_rratio")?,
        chamfer_ratio: ratio("chamfer_ratio")?,
        chamfer_corners: child(n, "chamfer")
            .into_iter()
            .flat_map(|v| v.children().skip(1))
            .filter_map(|v| v.text().map(str::to_owned))
            .collect(),
        custom_anchor: child(n, "options")
            .and_then(|v| value(v, "anchor"))
            .map(str::to_owned),
        custom_primitives: vec![],
    };
    let rings = match shape {
        "circle" => vec![circle(P::new(0, 0), w as f64 / 2.0)],
        "oval" => vec![oval(w, h)],
        "rect" => vec![rounded_rect(w, h, 0, 0, &[])],
        "roundrect" => {
            let extent =
                |ratio: Option<f64>| libm::round(w.min(h) as f64 * ratio.unwrap_or(0.0)) as i64;
            vec![rounded_rect(
                w,
                h,
                extent(geometry.roundrect_ratio),
                extent(geometry.chamfer_ratio),
                &geometry.chamfer_corners,
            )]
        }
        "trapezoid" => {
            let delta = geometry.rect_delta_nm.unwrap_or(P::new(0, 0));
            let (x, y, dx, dy) = (w / 2, h / 2, delta.x / 2, delta.y / 2);
            vec![vec![
                P::new(-x + dy, -y - dx),
                P::new(-x - dy, y + dx),
                P::new(x + dy, y - dx),
                P::new(x - dy, -y + dx),
            ]]
        }
        "custom" => {
            let circular = child(n, "options").and_then(|v| value(v, "anchor")) == Some("circle");
            let mut rs = vec![if circular {
                circle_with_error(P::new(0, 0), w as f64 / 2.0, BOUNDARY_ERROR_NM)
            } else {
                rounded_rect(w, h, 0, 0, &[])
            }];
            if let Some(prims) = child(n, "primitives") {
                for p in prims.children().skip(1) {
                    if let Some((path, closed)) = graphic_path(p)? {
                        geometry.custom_primitives.extend(painted(p, path, closed)?);
                    }
                }
            }
            rs.extend(geometry.custom_primitives.iter().cloned());
            union(&rs).map_err(|e| ParseError::at(n.span(), e))?
        }
        _ => {
            return Err(ParseError::at(
                n.span(),
                format!("unsupported pad shape {shape}"),
            ));
        }
    };
    Ok((
        geometry,
        rings
            .into_iter()
            .map(|ring| {
                ring.into_iter()
                    .map(|p| orient.map(place(p, offset, 0.)))
                    .collect()
            })
            .collect(),
    ))
}
fn stack_layers<'d, 'a>(
    n: Node<'d, 'a>,
    layers: &[String],
) -> Result<BTreeMap<String, Node<'d, 'a>>> {
    let mut result = BTreeMap::new();
    if let Some(stack) = child(n, "padstack") {
        let mode = value(stack, "mode");
        if mode == Some("normal") {
            return Ok(result);
        }
        for row in stack.children().filter(|v| v.is_list("layer")) {
            let key = text_arg(row, 0)?;
            if mode == Some("front_inner_back") && !matches!(key, "F.Cu" | "Inner" | "B.Cu") {
                continue;
            }
            for layer in layers.iter().filter(|l| {
                *l == key || (mode != Some("custom") && key == "Inner" && l.starts_with("In"))
            }) {
                result.insert(layer.clone(), row);
            }
        }
    }
    Ok(result)
}
fn mask(region: &Region, margin: i64) -> Result<Region> {
    if margin == 0 {
        return Ok(region.clone());
    }
    let width = margin
        .checked_abs()
        .and_then(|v| v.checked_mul(2))
        .filter(|v| *v <= i32::MAX.into())
        .ok_or(ParseError::Overflow)?;
    let mut border = vec![];
    for ring in region.iter().filter(|r| !r.is_empty()) {
        let mut closed = ring.clone();
        closed.push(ring[0]);
        border.extend(stroke(&closed, width).map_err(|_| ParseError::Overflow)?);
    }
    let op = if margin > 0 {
        Boolean::Union
    } else {
        Boolean::Difference
    };
    Ok(boolean(region, &border, op)
        .map_err(|_| ParseError::Overflow)?
        .into_iter()
        .flatten()
        .collect())
}
fn pad(
    n: Node<'_, '_>,
    fp: Pose,
    footprint: usize,
    mask_margin: i64,
    nets: &NetTable<'_>,
    g: &DesignGraph,
) -> Result<Pad> {
    let local = Pose::read(n)?;
    let center = fp.map(local.origin);
    let orient = Pose {
        origin: center,
        angle: local.angle,
    };
    let mut hole = vec![];
    let mut drill_size_nm = P::default();
    let mut offset = P::new(0, 0);
    if let Some(drill) = child(n, "drill") {
        let start = usize::from(scalar(drill, 0) == Some("oval"));
        let dx = if scalar(drill, start).is_some() {
            dimension(drill, start)?
        } else {
            0
        };
        let dy = if start == 1 && scalar(drill, start + 1).is_some() {
            dimension(drill, 1 + start)?
        } else {
            dx
        };
        if dx > 0 && dy > 0 {
            drill_size_nm = P::new(dx, dy);
            hole.push(oval(dx, dy).into_iter().map(|p| orient.map(p)).collect());
        }
        if let Some(off) = child(drill, "offset") {
            offset = point(off)?;
        }
    }
    let offset = child(n, "offset").map(point).transpose()?.unwrap_or(offset);
    let (geometry, rings) = pad_shape(n, text_arg(n, 2)?, orient, offset)?;
    let layers = layers(n, g);
    let mut layer_copper = BTreeMap::new();
    let mut layer_geometry = BTreeMap::new();
    for (layer, row) in stack_layers(n, &layers)? {
        let off = child(row, "offset")
            .map(point)
            .transpose()?
            .unwrap_or(P::new(0, 0));
        let (params, contour) = pad_shape(row, text_arg(required(row, "shape")?, 0)?, orient, off)?;
        layer_geometry.insert(layer.clone(), params);
        layer_copper.insert(layer, contour);
    }
    let margin = child(n, "solder_mask_margin")
        .map(|v| length(v, 0))
        .transpose()?
        .unwrap_or(mask_margin);
    let mut mask_openings = BTreeMap::new();
    if let Some(ls) = child(n, "layers") {
        for (side, cu) in [("F.Mask", "F.Cu"), ("B.Mask", "B.Cu")] {
            if ls
                .children()
                .any(|v| v.text() == Some(side) || v.text() == Some("*.Mask"))
            {
                mask_openings.insert(
                    side.into(),
                    mask(layer_copper.get(cu).unwrap_or(&rings), margin)?,
                );
            }
        }
    }
    let kind = text_arg(n, 1)?;
    Ok(Pad {
        drill_size_nm,
        mask_margin_nm: margin,
        angle_deg: orient.angle,
        thermal_pad: value(n, "property") == Some("pad_prop_heatsink"),
        castellated: value(n, "property") == Some("pad_prop_castellated"),
        remove_unused_layers: flag(n, "remove_unused_layers"),
        keep_end_layers: flag(n, "keep_end_layers"),
        zone_connections: zone_connections(n),
        uuid: uuid(n),
        kind: kind.into(),
        zone_connect: value(n, "zone_connect").and_then(|v| v.parse().ok()),
        teardrops: teardrops(n)?,
        source_line: n.span().line.try_into().ok(),
        geometry,
        layer_geometry,
        layer_copper,
        mask_openings,
        footprint,
        number: text_arg(n, 0)?.into(),
        pin_function: value(n, "pinfunction").map(str::to_owned),
        pin_type: value(n, "pintype").map(str::to_owned),
        center,
        net: net(n, nets)?,
        layers,
        plated: kind == "thru_hole",
        copper: rings,
        hole,
    })
}

type FallbackZones<'a> = BTreeMap<String, Vec<(&'a str, std::ops::Range<usize>)>>;

fn zone<'a>(
    n: Node<'_, 'a>,
    nets: &NetTable<'_>,
    g: &mut DesignGraph,
    fallback: &mut FallbackZones<'a>,
) -> Result<()> {
    if child(n, "keepout").is_some() {
        return Ok(());
    }
    let mut outline = Vec::new();
    let mut outline_arcs = Vec::new();
    for polygon in n.children().filter(|v| v.is_list("polygon")) {
        outline.push(pts(polygon)?);
        for a in required(polygon, "pts")?
            .children()
            .filter(|v| v.is_list("arc"))
        {
            outline_arcs.push([xy(a, "start")?, xy(a, "mid")?, xy(a, "end")?]);
        }
    }
    let fill = child(n, "fill");
    let filled = fill.and_then(|v| scalar(v, 0)) == Some("yes");
    let teardrop = child(n, "attr").and_then(|attr| child(attr, "teardrop"));
    let smoothing = fill
        .filter(|v| matches!(value(*v, "smoothing"), Some("fillet" | "chamfer")))
        .and_then(|v| child(v, "radius"))
        .map(|v| length(v, 0))
        .transpose()?
        .unwrap_or(0);
    let net = net(n, nets)?;
    let layers = layers(n, g);
    let saved_id = uuid(n).filter(|s| !s.is_empty());
    let id = saved_id
        .as_deref()
        .or_else(|| value(n, "name").filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            use sha2::{Digest, Sha256};
            // Refill and source-line shifts preserve an anonymous zone's identity.
            let geometry = serde_json::to_vec(&(&net, &layers, &outline))
                .expect("integer zone geometry is serializable");
            format!("zone@{:x}", Sha256::digest(geometry))
        });
    let start = g.zones.len();
    for layer in layers {
        let mut polygons = vec![];
        for p in n.children().filter(|p| p.is_list("filled_polygon")) {
            if value(p, "layer").is_some_and(|l| l != layer) {
                continue;
            }
            let is_island = child(p, "island").is_some_and(|v| scalar(v, 0) != Some("no"));
            polygons.push(ZonePolygon {
                boundary: pts(p)?,
                is_island,
            });
        }
        let state = if !polygons.is_empty() {
            FillState::UnverifiedCachedFill
        } else if teardrop.is_some() {
            FillState::UncachedTeardrop
        } else if filled {
            FillState::FilledEmpty
        } else {
            FillState::Unfilled
        };
        g.zones.push(CopperZone {
            uuid: saved_id.clone().filter(|id| {
                id.len() == 36
                    && id.bytes().enumerate().all(|(i, b)| {
                        if [8, 13, 18, 23].contains(&i) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }
                    })
            }),
            min_thickness_nm: child(n, "min_thickness")
                .map(|v| length(v, 0))
                .transpose()?,
            source_line: n.span().line.try_into().ok(),
            teardrop_type: teardrop.and_then(|v| value(v, "type")).map(str::to_owned),
            id: id.clone(),
            layer,
            net: net.clone(),
            outline: outline.clone(),
            outline_arcs: outline_arcs.clone(),
            smoothing_radius_nm: smoothing,
            chamfer: fill.and_then(|v| value(v, "smoothing")) == Some("chamfer"),
            polygons,
            state,
        });
    }
    if saved_id.is_none() {
        fallback
            .entry(id)
            .or_default()
            .push((n.raw(), start..g.zones.len()));
    }
    Ok(())
}

pub(super) fn decode(board: Node<'_, '_>, nets: &NetTable<'_>, g: &mut DesignGraph) -> Result<()> {
    let default_margin = child(board, "setup")
        .and_then(|v| child(v, "pad_to_mask_clearance"))
        .map(|v| length(v, 0))
        .transpose()?
        .unwrap_or(0);
    let mut owner = 0;
    let mut fallback = FallbackZones::new();
    for n in board.children().skip(1) {
        match tag(n) {
            "zone" => zone(n, nets, g, &mut fallback)?,
            "via" => {
                let mut ls = layers(n, g);
                let order = |layer: &str| match layer {
                    "F.Cu" => 0,
                    "B.Cu" => 31,
                    s => s
                        .trim_start_matches("In")
                        .trim_end_matches(".Cu")
                        .parse::<usize>()
                        .unwrap_or(32),
                };
                ls.sort_by_key(|s| order(s));
                if let (Some(a), Some(b)) = (ls.first(), ls.last()) {
                    let range = order(a)..=order(b);
                    ls = g
                        .stackup
                        .copper
                        .keys()
                        .filter(|s| range.contains(&order(s)))
                        .cloned()
                        .collect();
                    ls.sort_by_key(|s| order(s));
                }
                let layer_diameters = stack_layers(n, &ls)?
                    .into_iter()
                    .map(|(l, row)| Ok((l, nm(row, "size")?)))
                    .collect::<Result<_>>()?;
                g.vias.push(Via {
                    uuid: uuid(n),
                    teardrops: teardrops(n)?,
                    source_line: n.span().line.try_into().ok(),
                    center: xy(n, "at")?,
                    diameter_nm: nm(n, "size")?,
                    drill_nm: nm(n, "drill")?,
                    layers: ls,
                    layer_diameters,
                    net: net(n, nets)?,
                    remove_unused_layers: flag(n, "remove_unused_layers"),
                    keep_end_layers: flag(n, "keep_end_layers"),
                    zone_connections: zone_connections(n),
                });
            }
            "footprint" => {
                let pose = Pose::read(n)?;
                let props = properties(n);
                let lib = text_arg(n, 0)?;
                let reference = props
                    .get("Reference")
                    .cloned()
                    .or_else(|| {
                        n.children()
                            .find(|v| v.is_list("fp_text") && scalar(*v, 0) == Some("reference"))
                            .and_then(|v| scalar(v, 1))
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let board_only = lib.to_ascii_lowercase().contains("mountinghole")
                    || lib.to_ascii_lowercase().contains("fiducial")
                    || child(n, "attr")
                        .is_some_and(|v| v.children().any(|x| x.text() == Some("board_only")));
                g.footprints.push(boardproof_ir::Footprint {
                    edge_connector: value(n, "tags")
                        .into_iter()
                        .flat_map(str::split_whitespace)
                        .chain(
                            child(n, "attr")
                                .into_iter()
                                .flat_map(|v| v.children().skip(1))
                                .filter_map(Node::text),
                        )
                        .any(|tag| matches!(tag, "edge_connector" | "castellated")),
                    reference,
                    library_id: lib.into(),
                    uuid: uuid(n),
                    path: value(n, "path").map(str::to_owned),
                    inline_waiver: boardproof_ir::InlineWaiver::from_properties(&props),
                    properties: props,
                    source_line: n.span().line.try_into().ok(),
                    board_only,
                    dnp: child(n, "attr")
                        .is_some_and(|v| v.children().any(|x| x.text() == Some("dnp"))),
                });
                let margin = child(n, "solder_mask_margin")
                    .map(|v| length(v, 0))
                    .transpose()?
                    .unwrap_or(default_margin);
                let start = g.pads.len();
                for item in n.children().skip(1) {
                    if item.is_list("pad") {
                        g.pads.push(pad(item, pose, owner, margin, nets, g)?);
                    } else if tag(item).starts_with("fp_") || item.is_list("property") {
                        graphic(item, pose, Some(owner), nets, g)?;
                    }
                }
                if let Some(ties) = child(n, "net_tie_pad_groups") {
                    for group in ties.children().skip(1).filter_map(Node::text) {
                        let numbers = group.split(',').map(str::trim).collect::<BTreeSet<_>>();
                        g.net_ties.push(
                            (start..g.pads.len())
                                .filter(|&i| numbers.contains(g.pads[i].number.as_str()))
                                .collect(),
                        );
                    }
                }
                owner += 1;
            }
            name if name.starts_with("gr_") => graphic(n, Pose::identity(), None, nets, g)?,
            _ => {}
        }
    }
    // Source order cannot decide which fill gets which ID when a legacy
    // board has coincident anonymous zones or repeats a user-supplied name.
    if !fallback.is_empty() {
        let saved: BTreeSet<_> = g.zones.iter().filter_map(|z| z.uuid.clone()).collect();
        let mut used: BTreeSet<_> = g.zones.iter().map(|z| z.id.clone()).collect();
        for (base, mut group) in fallback
            .into_iter()
            .filter(|(name, g)| g.len() > 1 || saved.contains(name))
        {
            group.sort_unstable_by_key(|(source, _)| *source);
            let mut suffix = 0;
            for (_, range) in group {
                let id = loop {
                    suffix += 1;
                    let id = format!("{base}#{suffix}");
                    if used.insert(id.clone()) {
                        break id;
                    }
                };
                for zone in &mut g.zones[range] {
                    zone.id.clone_from(&id);
                }
            }
        }
    }
    g.board_outline.inspect_edges();
    stitch(&mut g.board_outline);
    g.board_outline.regions = boolean(&g.board_outline.loops, &[], Boolean::Normalize)
        .map_err(|e| ParseError::at(board.span(), e))?;
    Ok(())
}

// Index endpoints in snap-sized cells; visit at most nine neighboring buckets.
pub(crate) fn stitch(outline: &mut BoardOutline) {
    const SNAP: i64 = boardproof_ir::ENDPOINT_SNAP_TOLERANCE_NM;
    let snap_gap = |a: P, b: P| {
        let dx = a.x.abs_diff(b.x);
        let dy = a.y.abs_diff(b.y);
        if dx > SNAP as u64 || dy > SNAP as u64 {
            return None;
        }
        let squared = dx * dx + dy * dy;
        (squared <= (SNAP * SNAP) as u64).then_some(squared)
    };
    let mut paths = std::mem::take(&mut outline.open_edges);
    paths.sort_unstable();
    let mut buckets = BTreeMap::<(i64, i64), Vec<(usize, bool, P)>>::new();
    for (id, path) in paths.iter().enumerate() {
        for (reverse, p) in [(false, path[0]), (true, *path.last().unwrap())] {
            buckets
                .entry((p.x.div_euclid(SNAP), p.y.div_euclid(SNAP)))
                .or_default()
                .push((id, reverse, p));
        }
    }
    for seed in 0..paths.len() {
        let mut path = std::mem::take(&mut paths[seed]);
        if path.is_empty() {
            continue;
        }
        for _ in 0..2 {
            loop {
                let end = *path.last().unwrap();
                let closure = snap_gap(path[0], end).filter(|_| path.len() >= 3);
                if closure == Some(0) {
                    break;
                }
                let (x, y) = (end.x.div_euclid(SNAP), end.y.div_euclid(SNAP));
                let mut best = None;
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for &(id, reverse, p) in
                            buckets.get(&(x + dx, y + dy)).into_iter().flatten()
                        {
                            if let Some(gap) = snap_gap(end, p).filter(|_| !paths[id].is_empty()) {
                                let key = (gap, id, reverse);
                                best = Some(best.map_or(key, |v: (u64, usize, bool)| v.min(key)));
                            }
                        }
                    }
                }
                let Some((gap, id, reverse)) = best else {
                    break;
                };
                if closure.is_some_and(|distance| distance <= gap) {
                    break;
                }
                let mut next = std::mem::take(&mut paths[id]);
                if reverse {
                    next.reverse();
                }
                path.extend(next.into_iter().skip(1));
            }
            if path.len() >= 3 && snap_gap(path[0], *path.last().unwrap()).is_some() {
                break;
            }
            path.reverse();
        }
        path.dedup();
        if path.len() >= 4
            && snap_gap(path[0], *path.last().unwrap()).is_some()
            && path[2..path.len() - 1]
                .iter()
                .any(|&p| p != path[0] && p != path[1])
        {
            path.pop();
            outline.loops.push(path);
        } else {
            outline.open_edges.push(path);
        }
    }
}
