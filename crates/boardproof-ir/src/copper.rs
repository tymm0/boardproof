use crate::{
    PointNm,
    geometry::{Region, Ring},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BoardOutline {
    /// Closed paths in board coordinates; nested contours use even-odd fill.
    pub loops: Vec<Ring>,
    pub open_edges: Vec<Ring>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pad {
    pub footprint: usize,
    pub number: String,
    pub center: PointNm,
    pub layers: Vec<String>,
    pub net: Option<String>,
    pub copper: Region,
    pub hole: Region,
    pub plated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Via {
    pub center: PointNm,
    pub layers: Vec<String>,
    pub net: Option<String>,
    pub diameter_nm: i64,
    pub drill_nm: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopperGraphic {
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
    FilledEmpty,
    StaleFillDetected,
    UnverifiedCachedFill,
}

/// One layer of a zone. Cached geometry and freshness are layer-specific.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopperZone {
    pub id: String,
    pub layer: String,
    pub net: Option<String>,
    pub outline: Vec<Ring>,
    pub polygons: Vec<ZonePolygon>,
    pub smoothing_radius_nm: i64,
    pub chamfer: bool,
    pub state: FillState,
}
