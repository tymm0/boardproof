use super::*;
use boardproof_ir::{
    BoardOutline, CopperGraphic, CopperZone, FillState, Pad, Via, ZonePolygon, geometry::*,
};
use std::collections::BTreeSet;

type P = PointNm;
type Result<T> = std::result::Result<T, ParseError>;

fn tag<'d>(n: Node<'d, '_>) -> &'d str {
    n.children().next().and_then(Node::text).unwrap_or("")
}
fn scalar<'d>(n: Node<'d, '_>, i: usize) -> Option<&'d str> {
    n.children().nth(i + 1).and_then(Node::text)
}
fn value<'d>(n: Node<'d, '_>, key: &str) -> Option<&'d str> {
    child(n, key).and_then(|v| scalar(v, 0))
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
fn net(n: Node<'_, '_>, nets: &NetTable<'_>) -> Result<Option<String>> {
    child(n, "net")
        .or_else(|| child(n, "net_name"))
        .map(|v| track_net(v, nets))
        .transpose()
        .map(Option::flatten)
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
    arc(xy(n, "start")?, xy(n, "mid")?, xy(n, "end")?).map_err(|e| ParseError::at(n.span(), e))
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

fn bezier(points: &[P]) -> Ring {
    if points.len() != 4 {
        return vec![];
    }
    // The second derivative bound controls the chord interpolation error,
    // including curves whose control points straddle the chord.
    let curvature = points
        .windows(3)
        .map(|p| {
            libm::hypot(
                p[0].x as f64 - 2.0 * p[1].x as f64 + p[2].x as f64,
                p[0].y as f64 - 2.0 * p[1].y as f64 + p[2].y as f64,
            )
        })
        .fold(0.0, f64::max)
        * 6.0;
    let count = (libm::ceil(libm::sqrt(curvature / (8.0 * 4996.0))) as usize).max(1);
    (0..=count)
        .map(|i| {
            let t = i as f64 / count as f64;
            let a = interpolate(points[0], points[1], t);
            let b = interpolate(points[1], points[2], t);
            let c = interpolate(points[2], points[3], t);
            interpolate(interpolate(a, b, t), interpolate(b, c, t), t)
        })
        .collect()
}

fn graphic_path(n: Node<'_, '_>) -> Result<Option<(Ring, bool)>> {
    let shape = tag(n).split_once('_').map(|v| v.1).unwrap_or("");
    Ok(Some(match shape {
        "line" => (vec![xy(n, "start")?, xy(n, "end")?], false),
        "arc" => (arc_points(n)?, false),
        "curve" => {
            let points = pts(n)?;
            if points.len() != 4 {
                return Err(ParseError::at(
                    n.span(),
                    "a cubic curve needs four control points",
                ));
            }
            if points.iter().any(|p| {
                p.x.abs_diff(points[0].x) > i32::MAX as u64
                    || p.y.abs_diff(points[0].y) > i32::MAX as u64
            }) {
                return Err(ParseError::at(
                    n.span(),
                    "curve exceeds integer clipping range",
                ));
            }
            (bezier(&points), false)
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
            (circle(c, radius), true)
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

fn painted(n: Node<'_, '_>, mut path: Ring, closed: bool) -> Result<Region> {
    let mut region = vec![];
    if closed && matches!(value(n, "fill"), Some("yes" | "solid")) {
        region.extend(
            boolean(std::slice::from_ref(&path), &[], Boolean::Normalize)
                .map_err(|e| ParseError::at(n.span(), e))?
                .into_iter()
                .flatten(),
        );
    }
    let width = child(n, "stroke")
        .and_then(|s| child(s, "width"))
        .or_else(|| child(n, "width"))
        .map(|w| length(w, 0))
        .transpose()?
        .unwrap_or(0);
    if width > 0 && !path.is_empty() {
        if closed {
            path.push(path[0]);
        }
        region.extend(stroke(&path, width).map_err(|e| ParseError::at(n.span(), e))?);
    }
    union(&region).map_err(|e| ParseError::at(n.span(), e))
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
    if layer != "Edge.Cuts" && !g.stackup.copper.contains_key(layer) {
        return Ok(());
    }
    let Some((path, closed)) = graphic_path(n)? else {
        return Ok(());
    };
    let path: Ring = path.into_iter().map(|p| pose.map(p)).collect();
    if layer == "Edge.Cuts" {
        if closed {
            g.board_outline.loops.push(path)
        } else if path.len() > 1 {
            g.board_outline.open_edges.push(path);
        }
    } else {
        g.copper_graphics.push(CopperGraphic {
            layer: layer.into(),
            net: net(n, nets)?,
            footprint: owner,
            copper: painted(n, path, closed)?,
        });
    }
    Ok(())
}

fn rounded_rect(w: i64, h: i64, r: i64) -> Ring {
    let (x, y) = (w / 2, h / 2);
    let r = r.min(x).min(y).max(0);
    let mut points = Ring::new();
    for (sx, sy, from) in [
        (1, 1, 0.0_f64),
        (-1, 1, 90.0),
        (-1, -1, 180.0),
        (1, -1, 270.0),
    ] {
        let center = P::new(sx * (x - r), sy * (y - r));
        if r == 0 {
            points.push(center);
            continue;
        }
        let steps = circle(P::new(0, 0), r as f64).len().div_ceil(4);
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
    let r = w.min(h) / 2;
    let (x, y) = ((w - h).max(0) / 2, (h - w).max(0) / 2);
    capsule(P::new(-x, -y), P::new(x, y), r as f64)
}
fn pad(
    n: Node<'_, '_>,
    fp: Pose,
    footprint: usize,
    nets: &NetTable<'_>,
    g: &DesignGraph,
) -> Result<Pad> {
    let local = Pose::read(n)?;
    let center = fp.map(local.origin);
    let orient = Pose {
        origin: center,
        angle: local.angle,
    };
    let size = required(n, "size")?;
    let (w, h) = (dimension(size, 0)?, dimension(size, 1)?);
    let shape = text_arg(n, 2)?;
    let mut rings = match shape {
        "circle" => vec![circle(P::new(0, 0), w as f64 / 2.0)],
        "oval" => vec![oval(w, h)],
        "rect" => vec![rounded_rect(w, h, 0)],
        "roundrect" => {
            let ratio = value(n, "roundrect_rratio")
                .unwrap_or("0")
                .parse::<f64>()
                .map_err(|_| ParseError::at(n.span(), "invalid corner radius ratio"))?;
            vec![rounded_rect(
                w,
                h,
                libm::round((w.min(h) as f64) * ratio) as i64,
            )]
        }
        "trapezoid" => {
            let delta = child(n, "rect_delta")
                .map(point)
                .transpose()?
                .unwrap_or(P::new(0, 0));
            let (x, y, dx, dy) = (w / 2, h / 2, delta.x / 2, delta.y / 2);
            vec![vec![
                P::new(-x - dy, -y + dx),
                P::new(-x + dy, y - dx),
                P::new(x - dy, y + dx),
                P::new(x + dy, -y - dx),
            ]]
        }
        "custom" => {
            let circular = child(n, "options").and_then(|v| value(v, "anchor")) == Some("circle");
            let mut rs = vec![if circular {
                circle(P::new(0, 0), w as f64 / 2.0)
            } else {
                rounded_rect(w, h, 0)
            }];
            if let Some(prims) = child(n, "primitives") {
                for p in prims.children().skip(1) {
                    if let Some((path, closed)) = graphic_path(p)? {
                        rs.extend(painted(p, path, closed)?);
                    }
                }
            }
            union(&rs).map_err(|e| ParseError::at(n.span(), e))?
        }
        _ => {
            return Err(ParseError::at(
                n.span(),
                format!("unsupported pad shape {shape}"),
            ));
        }
    };
    let mut hole = vec![];
    let mut offset = P::new(0, 0);
    if let Some(drill) = child(n, "drill") {
        let start = usize::from(scalar(drill, 0) == Some("oval"));
        let dx = dimension(drill, start)?;
        let dy = if start == 1 {
            dimension(drill, 1 + start)?
        } else {
            dx
        };
        if dx > 0 && dy > 0 {
            hole.push(oval(dx, dy).into_iter().map(|p| orient.map(p)).collect());
        }
        if let Some(off) = child(drill, "offset") {
            offset = point(off)?;
        }
    }
    for p in rings.iter_mut().flatten() {
        *p = orient.map(place(*p, offset, 0.0));
    }
    let kind = text_arg(n, 1)?;
    if kind == "np_thru_hole" {
        rings.clear();
    }
    Ok(Pad {
        footprint,
        number: text_arg(n, 0)?.into(),
        center,
        net: net(n, nets)?,
        layers: layers(n, g),
        plated: kind == "thru_hole",
        copper: rings,
        hole,
    })
}

fn zone(n: Node<'_, '_>, nets: &NetTable<'_>, g: &mut DesignGraph) -> Result<()> {
    if child(n, "keepout").is_some() {
        return Ok(());
    }
    let outline = n
        .children()
        .filter(|v| v.is_list("polygon"))
        .map(pts)
        .collect::<Result<Vec<_>>>()?;
    let fill = child(n, "fill");
    let filled = fill.and_then(|v| scalar(v, 0)) == Some("yes");
    let smoothing = fill
        .filter(|v| matches!(value(*v, "smoothing"), Some("fillet" | "chamfer")))
        .and_then(|v| child(v, "radius"))
        .map(|v| length(v, 0))
        .transpose()?
        .unwrap_or(0);
    let id = value(n, "uuid")
        .or_else(|| value(n, "tstamp"))
        .or_else(|| value(n, "name"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("zone@{}", n.span().line));
    for layer in layers(n, g) {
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
        } else if filled {
            FillState::FilledEmpty
        } else {
            FillState::Unfilled
        };
        g.zones.push(CopperZone {
            id: id.clone(),
            layer,
            net: net(n, nets)?,
            outline: outline.clone(),
            smoothing_radius_nm: smoothing,
            chamfer: fill.and_then(|v| value(v, "smoothing")) == Some("chamfer"),
            polygons,
            state,
        });
    }
    Ok(())
}

pub(super) fn decode(board: Node<'_, '_>, nets: &NetTable<'_>, g: &mut DesignGraph) -> Result<()> {
    let mut owner = 0;
    for n in board.children().skip(1) {
        match tag(n) {
            "zone" => zone(n, nets, g)?,
            "via" => g.vias.push(Via {
                center: xy(n, "at")?,
                diameter_nm: nm(n, "size")?,
                drill_nm: nm(n, "drill")?,
                layers: layers(n, g),
                net: net(n, nets)?,
            }),
            "footprint" => {
                let pose = Pose::read(n)?;
                let start = g.pads.len();
                for item in n.children().skip(1) {
                    if item.is_list("pad") {
                        g.pads.push(pad(item, pose, owner, nets, g)?);
                    } else if tag(item).starts_with("fp_") {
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
    stitch(&mut g.board_outline);
    Ok(())
}

// Index endpoints in snap-sized cells; visit at most nine neighboring buckets.
fn stitch(outline: &mut BoardOutline) {
    const SNAP: i64 = 10_000;
    let mut paths = std::mem::take(&mut outline.open_edges);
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
                if distance(path[0], end) <= SNAP as f64 && path.len() >= 3 {
                    break;
                }
                let (x, y) = (end.x.div_euclid(SNAP), end.y.div_euclid(SNAP));
                let mut best = None;
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for &(id, reverse, p) in
                            buckets.get(&(x + dx, y + dy)).into_iter().flatten()
                        {
                            if !paths[id].is_empty() && distance(end, p) <= SNAP as f64 {
                                let key = (libm::round(distance(end, p)) as i64, id, reverse);
                                best = Some(best.map_or(key, |v: (i64, usize, bool)| v.min(key)));
                            }
                        }
                    }
                }
                let Some((_, id, reverse)) = best else { break };
                let mut next = std::mem::take(&mut paths[id]);
                if reverse {
                    next.reverse();
                }
                path.extend(next.into_iter().skip(1));
            }
            if distance(path[0], *path.last().unwrap()) <= SNAP as f64 {
                break;
            }
            path.reverse();
        }
        if path.len() >= 3 && distance(path[0], *path.last().unwrap()) <= SNAP as f64 {
            path.pop();
            outline.loops.push(path);
        } else {
            outline.open_edges.push(path);
        }
    }
}
