use crate::{
    PointNm,
    geometry::{Region, Ring},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoardOutline {
    #[serde(default)]
    pub curves: Vec<OutlineCurve>,
    /// Closed paths in board coordinates; nested contours use even-odd fill.
    pub loops: Vec<Ring>,
    pub open_edges: Vec<Ring>,
    #[serde(default)]
    pub regions: Vec<Region>,
    #[serde(default)]
    pub duplicate_edges: Vec<(PointNm, PointNm)>,
    #[serde(default)]
    pub intersections: Vec<((PointNm, PointNm), (PointNm, PointNm))>,
}

/// Dimensions and primitives in the pad's unrotated coordinate system.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PadGeometry {
    pub shape: String,
    pub size_nm: PointNm,
    pub offset_nm: PointNm,
    pub rect_delta_nm: Option<PointNm>,
    pub roundrect_ratio: Option<f64>,
    pub chamfer_ratio: Option<f64>,
    pub chamfer_corners: Vec<String>,
    pub custom_anchor: Option<String>,
    pub custom_primitives: Region,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pad {
    #[serde(default)]
    pub drill_size_nm: PointNm,
    #[serde(default)]
    pub mask_margin_nm: i64,
    #[serde(default)]
    pub angle_deg: f64,
    #[serde(default)]
    pub castellated: bool,
    #[serde(default)]
    pub thermal_pad: bool,
    #[serde(default)]
    pub remove_unused_layers: bool,
    #[serde(default)]
    pub keep_end_layers: bool,
    #[serde(default)]
    pub zone_connections: Vec<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub zone_connect: Option<i32>,
    #[serde(default)]
    pub teardrops: Option<Teardrops>,
    #[serde(default)]
    pub source_line: Option<u32>,
    pub footprint: usize,
    pub number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_function: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_type: Option<String>,
    pub center: PointNm,
    pub layers: Vec<String>,
    pub net: Option<String>,
    pub copper: Region,
    #[serde(default)]
    pub geometry: PadGeometry,
    #[serde(default)]
    pub layer_geometry: std::collections::BTreeMap<String, PadGeometry>,
    #[serde(default)]
    pub layer_copper: std::collections::BTreeMap<String, Region>,
    #[serde(default)]
    pub mask_openings: std::collections::BTreeMap<String, Region>,
    pub hole: Region,
    pub plated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Via {
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub teardrops: Option<Teardrops>,
    #[serde(default)]
    pub source_line: Option<u32>,
    pub center: PointNm,
    pub layers: Vec<String>,
    pub net: Option<String>,
    #[serde(default)]
    pub layer_diameters: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub remove_unused_layers: bool,
    #[serde(default)]
    pub keep_end_layers: bool,
    #[serde(default)]
    pub zone_connections: Vec<String>,
    pub diameter_nm: i64,
    pub drill_nm: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopperGraphic {
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub source_line: Option<u32>,
    pub layer: String,
    pub net: Option<String>,
    pub footprint: Option<usize>,
    pub copper: Region,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZonePolygon {
    pub boundary: Ring,
    pub is_island: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillState {
    Unfilled,
    /// A generated KiCad teardrop with no cached copper on this layer.
    UncachedTeardrop,
    FilledEmpty,
    StaleFillDetected,
    UnverifiedCachedFill,
}

/// One layer of a zone. Cached geometry and freshness are layer-specific.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopperZone {
    /// KiCad selection identity, absent on zones identified by a name or geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    #[serde(default)]
    pub min_thickness_nm: Option<i64>,
    #[serde(default)]
    pub source_line: Option<u32>,
    #[serde(default)]
    pub teardrop_type: Option<String>,
    pub id: String,
    pub layer: String,
    pub net: Option<String>,
    pub outline: Vec<Ring>,
    /// Original circular spans of the zone boundary, for validating cached tessellation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline_arcs: Vec<[PointNm; 3]>,
    pub polygons: Vec<ZonePolygon>,
    pub smoothing_radius_nm: i64,
    pub chamfer: bool,
    pub state: FillState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OutlineCurve {
    Bezier([PointNm; 4]),
    Arc([PointNm; 3]),
}
impl OutlineCurve {
    pub fn refine(&self, error_nm: i64) -> Result<Ring, &'static str> {
        match self {
            Self::Bezier(points) => crate::geometry::bezier_with_error(points, error_nm),
            Self::Arc([a, b, c]) => crate::geometry::arc_with_error(*a, *b, *c, error_nm),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Teardrops {
    pub enabled: bool,
    pub max_length_nm: Option<i64>,
    pub max_width_nm: Option<i64>,
    pub curved_edges: bool,
    pub allow_two_segments: bool,
    pub prefer_zone_connections: bool,
    pub best_length_ratio: Option<f64>,
    pub best_width_ratio: Option<f64>,
    pub filter_ratio: Option<f64>,
}

impl Pad {
    pub fn geometry_on(&self, layer: &str) -> Option<&PadGeometry> {
        self.layers
            .iter()
            .any(|l| l == layer)
            .then(|| self.layer_geometry.get(layer).unwrap_or(&self.geometry))
    }
    pub fn copper_on(&self, layer: &str) -> Option<&Region> {
        self.layers
            .iter()
            .any(|s| s == layer)
            .then(|| self.layer_copper.get(layer).unwrap_or(&self.copper))
    }
}

#[cfg(test)]
mod refinement_tests {
    use super::*;
    #[test]
    fn tighter_tolerance_preserves_endpoints_and_reduces_circle_error() {
        let p = PointNm::new;
        let arc = OutlineCurve::Arc([p(1_000_000, 0), p(0, 1_000_000), p(-1_000_000, 0)]);
        let bezier = OutlineCurve::Bezier([
            p(1_000_000, 0),
            p(1_500_000, 1_000_000),
            p(-1_500_000, 1_000_000),
            p(-1_000_000, 0),
        ]);
        for curve in [arc, bezier] {
            let mut previous = 0;
            for error in [5000, 1000, 100, 10] {
                let points = curve.refine(error).unwrap();
                assert_eq!(points.first(), Some(&p(1_000_000, 0)));
                assert_eq!(points.last(), Some(&p(-1_000_000, 0)));
                assert!(points.len() >= previous);
                previous = points.len();
                if matches!(curve, OutlineCurve::Arc(_)) {
                    for pair in points.windows(2) {
                        let x = (pair[0].x + pair[1].x) as f64 / 2.0;
                        let y = (pair[0].y + pair[1].y) as f64 / 2.0;
                        assert!((1_000_000.0 - libm::hypot(x, y)).abs() <= error as f64);
                    }
                }
            }
        }
    }
}
