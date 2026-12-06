//! EDA-agnostic Cross-Domain Design Graph IR, integer geometry, and spatial indexing.
//!
//! All physical lengths and coordinates are stored in exact integer nanometers (`CoordNm = i64`)
//! where `1 mm = 1_000_000 nm`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Signed 64-bit integer coordinate or dimension in nanometers (`1 mm = 1_000_000 nm`).
pub type CoordNm = i64;

/// Number of nanometers in one millimeter.
pub const NM_PER_MM: CoordNm = 1_000_000;

/// Maximum allowed chord error when discretizing circular arcs (5 µm).
pub const MAX_ARC_CHORD_ERR_NM: CoordNm = 5_000;

/// A 2D point in exact integer nanometers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PointNm {
    /// X coordinate in nanometers.
    pub x: CoordNm,
    /// Y coordinate in nanometers.
    pub y: CoordNm,
}

impl PointNm {
    /// Construct a new [`PointNm`].
    #[must_use]
    pub const fn new(x: CoordNm, y: CoordNm) -> Self {
        Self { x, y }
    }
}

/// Convert an exact nanometer length/coordinate into millimeters for display or reporting.
#[must_use]
pub fn nm_to_mm(nm: CoordNm) -> f64 {
    (nm as f64) / (NM_PER_MM as f64)
}

/// High-level project metadata captured during EDA ingestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMetadata {
    /// POSIX-normalized entry file path relative to the workspace or target.
    pub entry: String,
    /// Detected KiCad format version string (e.g. `"8"`, `"9"`, `"10"`, or `"unknown"`).
    pub kicad_version_detected: String,
    /// Evaluated design variant name (defaults to `"default"`).
    pub variant: String,
    /// Authoritative copper layer count.
    pub copper_layers: u8,
    /// True when copper thickness/stackup was inferred rather than explicitly declared.
    pub stackup_inferred: bool,
    /// Identifiers/names of copper zones with no cached fill.
    pub unfilled_zones: Vec<String>,
    /// Identifiers/names of copper zones whose cached fill appears stale.
    pub stale_zones: Vec<String>,
    /// True when cached zone fills are trusted without re-filling inside KiCad.
    pub zone_fills_cached_unverified: bool,
}

impl Default for ProjectMetadata {
    fn default() -> Self {
        Self {
            entry: String::new(),
            kicad_version_detected: "unknown".to_owned(),
            variant: "default".to_owned(),
            copper_layers: 0,
            stackup_inferred: false,
            unfilled_zones: Vec::new(),
            stale_zones: Vec::new(),
            zone_fills_cached_unverified: false,
        }
    }
}

/// Unified EDA-agnostic Cross-Domain Design Graph IR.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesignGraph {
    /// Project-level ingestion metadata.
    pub metadata: ProjectMetadata,
    /// Enabled copper layers and their physical thickness.
    #[serde(default)]
    pub stackup: Stackup,
    /// Routed centerlines in board coordinates, in source order.
    #[serde(default)]
    pub tracks: Vec<TrackSegment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stackup {
    pub copper: BTreeMap<String, CopperLayer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperLayer {
    pub thickness_nm: CoordNm,
    pub inferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackSegment {
    pub uuid: Option<String>,
    pub net: Option<String>,
    pub layer: String,
    pub width_nm: CoordNm,
    pub start: PointNm,
    /// A point on the circular arc, in order from start to end.
    /// Straight segments have no midpoint.
    pub mid: Option<PointNm>,
    pub end: PointNm,
}

/// Per-layer spatial index built over [`DesignGraph`] primitives.
///
/// Backed by `rstar` R*-trees in Phase 2+.
#[derive(Debug, Clone, Default)]
pub struct SpatialIndex;

impl SpatialIndex {
    /// Build a [`SpatialIndex`] from a [`DesignGraph`].
    #[must_use]
    pub fn build(_graph: &DesignGraph) -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nm_to_mm_conversion_is_exact_for_common_values() {
        assert_eq!(nm_to_mm(127_000), 0.127);
        assert_eq!(nm_to_mm(1_000_000), 1.0);
        assert_eq!(nm_to_mm(-2_500_000), -2.5);
    }

    #[test]
    fn point_nm_ord_is_lexicographic() {
        let a = PointNm::new(100, 200);
        let b = PointNm::new(100, 300);
        let c = PointNm::new(200, 0);
        assert!(a < b);
        assert!(b < c);
    }
}
