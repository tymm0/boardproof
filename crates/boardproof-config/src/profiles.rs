//! Versioned built-in fabricator capability profiles and custom profile resolution.
//!
//! All physical dimensions are stored in exact integer nanometers (`1 mm = 1_000_000 nm`).

use serde::{Deserialize, Serialize};

use crate::schema::{CustomFabProfile, DfmOverrides, Fab};

/// Resolved fabricator capability profile in exact integer nanometers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FabProfile {
    /// Stable profile identifier (e.g. `"jlcpcb-2l-1oz"`).
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fab: Option<Fab>,
    /// Human-readable fabricator and tier name.
    pub display_name: String,
    /// True for built-in profiles shipped with BoardProof.
    pub builtin: bool,
    /// Copper layer counts this profile applies to (e.g. `[2]`).
    pub applicable_layers: Vec<u8>,
    /// Outer copper weight in oz/ft² (e.g. `1.0` = 35 µm, `2.0` = 70 µm).
    pub applicable_copper_oz: Option<f64>,
    /// Specification provenance description.
    pub source: String,
    /// Authoritative fabricator capability URL (when available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Pinned specification revision date (`YYYY-MM-DD` or `YYYY-MM`).
    pub spec_revision_date: String,

    /// Minimum copper trace width (error threshold, nm).
    pub min_trace_width_nm: i64,
    /// Optional recommended copper trace width (warning threshold, nm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_trace_width_nm: Option<i64>,

    /// Minimum copper-to-copper spacing (error threshold, nm).
    pub min_copper_spacing_nm: i64,
    /// Minimum spacing between two different-net SMD pads, when specified separately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_smd_pad_spacing_nm: Option<i64>,
    /// Optional recommended copper-to-copper spacing (warning threshold, nm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_copper_spacing_nm: Option<i64>,

    /// Minimum plated through-hole / via drill diameter (error threshold, nm).
    pub min_pth_drill_nm: i64,
    /// Optional recommended plated drill diameter (warning threshold, nm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_pth_drill_nm: Option<i64>,

    /// Minimum non-plated through-hole drill diameter (error threshold, nm).
    pub min_npth_drill_nm: i64,
    /// Minimum plated slot width (nm).
    pub min_slot_width_nm: i64,
    /// Minimum non-plated milled slot width (nm).
    pub min_npth_slot_width_nm: i64,

    /// Minimum component PTH annular ring width (error threshold, nm).
    pub min_pth_annular_ring_nm: i64,
    /// Optional recommended component PTH annular ring width (warning threshold, nm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_pth_annular_ring_nm: Option<i64>,

    /// Minimum via annular ring width (error threshold, nm).
    pub min_via_annular_ring_nm: i64,
    /// Optional recommended via annular ring width (warning threshold, nm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_via_annular_ring_nm: Option<i64>,

    /// Finished-hole-to-production-drill toolsize offset (nm; e.g. `+100_000` for Eurocircuits `TOOLSIZE`).
    pub drill_toolsize_offset_nm: i64,

    /// Minimum copper-to-board-edge / cutout clearance (nm).
    pub min_copper_to_edge_nm: i64,
    /// Minimum hole-to-hole drill edge spacing (nm).
    pub min_hole_to_hole_nm: i64,
    /// Distinct spacing for two pad holes when published by the manufacturer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_pad_hole_to_hole_nm: Option<i64>,
    /// Minimum solder mask dam / sliver width (nm).
    pub min_solder_mask_dam_nm: i64,
    /// Minimum silkscreen stroke width (nm).
    pub min_silkscreen_stroke_nm: i64,
    /// Minimum silkscreen text height (nm).
    pub min_silkscreen_text_height_nm: i64,
    /// Minimum silkscreen-to-exposed-pad clearance (nm).
    pub min_silkscreen_to_pad_nm: i64,
    /// Whether via-in-pad (VIPPO) is permitted without warning.
    pub allow_via_in_pad: bool,
}

impl FabProfile {
    /// Apply optional fine-grained `[dfm.overrides]` on top of this profile.
    #[must_use]
    pub fn with_overrides(&self, overrides: &DfmOverrides) -> Self {
        let mut p = self.clone();
        if let Some(v) = overrides.min_trace_width_mm {
            p.min_trace_width_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.recommended_trace_width_mm {
            p.recommended_trace_width_nm = Some(mm_to_nm(v));
        }
        if let Some(v) = overrides.min_copper_spacing_mm {
            p.min_copper_spacing_nm = mm_to_nm(v);
            p.min_smd_pad_spacing_nm = None;
        }
        if let Some(v) = overrides.recommended_copper_spacing_mm {
            p.recommended_copper_spacing_nm = Some(mm_to_nm(v));
        }
        if let Some(v) = overrides.min_pth_drill_mm {
            p.min_pth_drill_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.recommended_pth_drill_mm {
            p.recommended_pth_drill_nm = Some(mm_to_nm(v));
        }
        if let Some(v) = overrides.min_npth_drill_mm {
            p.min_npth_drill_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_slot_width_mm {
            p.min_slot_width_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_npth_slot_width_mm {
            p.min_npth_slot_width_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_pth_annular_ring_mm {
            p.min_pth_annular_ring_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.recommended_pth_annular_ring_mm {
            p.recommended_pth_annular_ring_nm = Some(mm_to_nm(v));
        }
        if let Some(v) = overrides.min_via_annular_ring_mm {
            p.min_via_annular_ring_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.recommended_via_annular_ring_mm {
            p.recommended_via_annular_ring_nm = Some(mm_to_nm(v));
        }
        if let Some(v) = overrides.drill_toolsize_offset_mm {
            p.drill_toolsize_offset_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_copper_to_edge_mm {
            p.min_copper_to_edge_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_hole_to_hole_mm {
            p.min_hole_to_hole_nm = mm_to_nm(v);
            p.min_pad_hole_to_hole_nm = None;
        }
        if let Some(v) = overrides.min_solder_mask_dam_mm {
            p.min_solder_mask_dam_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_silkscreen_stroke_mm {
            p.min_silkscreen_stroke_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_silkscreen_text_height_mm {
            p.min_silkscreen_text_height_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.min_silkscreen_to_pad_mm {
            p.min_silkscreen_to_pad_nm = mm_to_nm(v);
        }
        if let Some(v) = overrides.allow_via_in_pad {
            p.allow_via_in_pad = v;
        }
        p
    }

    /// First recommended limit below the corresponding effective minimum.
    pub(crate) fn inverted_recommendation(&self) -> Option<&'static str> {
        [
            (
                "trace_width",
                self.min_trace_width_nm,
                self.recommended_trace_width_nm,
            ),
            (
                "copper_spacing",
                self.min_copper_spacing_nm,
                self.recommended_copper_spacing_nm,
            ),
            (
                "pth_drill",
                self.min_pth_drill_nm,
                self.recommended_pth_drill_nm,
            ),
            (
                "pth_annular_ring",
                self.min_pth_annular_ring_nm,
                self.recommended_pth_annular_ring_nm,
            ),
            (
                "via_annular_ring",
                self.min_via_annular_ring_nm,
                self.recommended_via_annular_ring_nm,
            ),
        ]
        .into_iter()
        .find(|(_, minimum, recommended)| recommended.is_some_and(|r| r < *minimum))
        .map(|(field, _, _)| field)
    }

    /// Construct a [`FabProfile`] from a user-defined `[dfm.custom_profiles.<id>]` entry.
    #[must_use]
    pub fn from_custom(id: String, custom: &CustomFabProfile) -> Self {
        let base = jlcpcb_2l_1oz();
        Self {
            fab: None,
            min_pad_hole_to_hole_nm: None,
            display_name: format!("Custom ({id})"),
            id,
            builtin: false,
            applicable_layers: if custom.applicable_layers.is_empty() {
                vec![2]
            } else {
                custom.applicable_layers.clone()
            },
            applicable_copper_oz: custom.applicable_copper_oz,
            source: custom
                .source
                .clone()
                .unwrap_or_else(|| "Custom boardproof.toml profile".to_owned()),
            source_url: custom.source_url.clone(),
            spec_revision_date: custom
                .revision
                .clone()
                .or_else(|| custom.spec_revision_date.clone())
                .unwrap_or_else(|| "custom".to_owned()),
            min_trace_width_nm: mm_to_nm(custom.min_trace_width_mm),
            recommended_trace_width_nm: custom.recommended_trace_width_mm.map(mm_to_nm),
            min_copper_spacing_nm: mm_to_nm(custom.min_copper_spacing_mm),
            min_smd_pad_spacing_nm: None,
            recommended_copper_spacing_nm: custom.recommended_copper_spacing_mm.map(mm_to_nm),
            min_pth_drill_nm: mm_to_nm(custom.min_pth_drill_mm),
            recommended_pth_drill_nm: custom.recommended_pth_drill_mm.map(mm_to_nm),
            min_npth_drill_nm: custom
                .min_npth_drill_mm
                .map_or(base.min_npth_drill_nm, mm_to_nm),
            min_slot_width_nm: custom
                .min_slot_width_mm
                .map_or(base.min_slot_width_nm, mm_to_nm),
            min_npth_slot_width_nm: custom
                .min_npth_slot_width_mm
                .map_or(base.min_npth_slot_width_nm, mm_to_nm),
            min_pth_annular_ring_nm: mm_to_nm(custom.min_pth_annular_ring_mm),
            recommended_pth_annular_ring_nm: custom.recommended_pth_annular_ring_mm.map(mm_to_nm),
            min_via_annular_ring_nm: custom
                .min_via_annular_ring_mm
                .map_or_else(|| mm_to_nm(custom.min_pth_annular_ring_mm), mm_to_nm),
            recommended_via_annular_ring_nm: custom.recommended_via_annular_ring_mm.map(mm_to_nm),
            drill_toolsize_offset_nm: custom.drill_toolsize_offset_mm.map_or(0, mm_to_nm),
            min_copper_to_edge_nm: custom
                .min_copper_to_edge_mm
                .map_or(base.min_copper_to_edge_nm, mm_to_nm),
            min_hole_to_hole_nm: custom
                .min_hole_to_hole_mm
                .map_or(base.min_hole_to_hole_nm, mm_to_nm),
            min_solder_mask_dam_nm: custom
                .min_solder_mask_dam_mm
                .map_or(base.min_solder_mask_dam_nm, mm_to_nm),
            min_silkscreen_stroke_nm: custom
                .min_silkscreen_stroke_mm
                .map_or(base.min_silkscreen_stroke_nm, mm_to_nm),
            min_silkscreen_text_height_nm: custom
                .min_silkscreen_text_height_mm
                .map_or(base.min_silkscreen_text_height_nm, mm_to_nm),
            min_silkscreen_to_pad_nm: custom
                .min_silkscreen_to_pad_mm
                .map_or(base.min_silkscreen_to_pad_nm, mm_to_nm),
            allow_via_in_pad: custom.allow_via_in_pad.unwrap_or(false),
        }
    }
}

/// Round to nanometers if the result is representable without saturation.
pub(crate) fn try_mm_to_nm(mm: f64) -> Option<i64> {
    let nm = (mm * 1_000_000.0).round();
    // The signed upper bound rounds up to 2^63 in f64.
    (i64::MIN as f64..-(i64::MIN as f64))
        .contains(&nm)
        .then_some(nm as i64)
}

/// Convert a validated millimeter value from configuration into integer nanometers.
///
/// # Panics
/// Panics if the rounded result is outside the signed nanometer range.
#[must_use]
pub fn mm_to_nm(mm: f64) -> i64 {
    try_mm_to_nm(mm).expect("validated millimeter dimension must fit in i64 nanometers")
}

impl Fab {
    /// Select the lightest supported outer copper tier that covers this stackup
    /// from the core built-in fabricator profiles.
    pub fn matching_profile(self, layers: u8, thickness_nm: i64) -> Option<String> {
        self.matching_profile_in(&builtin_fab_profiles(), layers, thickness_nm)
    }

    /// Select the lightest supported outer copper tier that covers this stackup
    /// from the supplied fabricator profiles.
    pub fn matching_profile_in(
        self,
        profiles: &[FabProfile],
        layers: u8,
        thickness_nm: i64,
    ) -> Option<String> {
        profiles
            .iter()
            .filter(|p| p.fab == Some(self) && p.applicable_layers.contains(&layers))
            .filter_map(|p| {
                let capacity_nm = (p.applicable_copper_oz? * 35_000.0).round() as i64;
                (capacity_nm >= thickness_nm).then_some((capacity_nm, p.id.clone()))
            })
            .min()
            .map(|(_, id)| id)
    }
}

/// Built-in profiles in canonical catalog order.
#[must_use]
pub fn builtin_fab_profiles() -> Vec<FabProfile> {
    BUILTIN_FAB_PROFILE_IDS
        .iter()
        .map(|id| find_builtin_profile(id).expect("catalog entry"))
        .collect()
}

/// Look up a built-in fabricator profile by its exact identifier.
#[must_use]
pub fn find_builtin_profile(id: &str) -> Option<FabProfile> {
    match id {
        "jlcpcb-2l-1oz" => Some(jlcpcb_2l_1oz()),
        "jlcpcb-2l-2oz" => Some(jlcpcb_2l_2oz()),
        "jlcpcb-4l-1oz" => Some(jlcpcb_4l_1oz()),
        "pcbway-2l-1oz" => Some(pcbway_2l_1oz()),
        "oshpark-2l-1oz" => Some(oshpark_2l_1oz()),
        "eurocircuits-2l-class6" => Some(eurocircuits_2l_class6()),
        _ => None,
    }
}

pub const BUILTIN_FAB_PROFILE_IDS: [&str; 6] = [
    "jlcpcb-2l-1oz",
    "jlcpcb-2l-2oz",
    "jlcpcb-4l-1oz",
    "pcbway-2l-1oz",
    "oshpark-2l-1oz",
    "eurocircuits-2l-class6",
];

fn jlcpcb_4l_1oz() -> FabProfile {
    FabProfile {
        id: "jlcpcb-4l-1oz".into(),
        fab: Some(Fab::Jlcpcb),
        display_name: "JLCPCB 4-layer FR-4 (1 oz, green mask, routed edges)".into(),
        builtin: true,
        applicable_layers: vec![4],
        applicable_copper_oz: Some(1.0),
        source: "JLCPCB rigid PCB capabilities (general features, small vias may cost extra)"
            .into(),
        source_url: Some("https://jlcpcb.com/capabilities/Capabilities".into()),
        spec_revision_date: "2026-12-09".into(),
        min_trace_width_nm: 90_000,
        recommended_trace_width_nm: None,
        min_copper_spacing_nm: 90_000,
        min_smd_pad_spacing_nm: Some(150_000),
        recommended_copper_spacing_nm: None,
        min_pth_drill_nm: 150_000,
        recommended_pth_drill_nm: None,
        min_npth_drill_nm: 500_000,
        min_slot_width_nm: 350_000,
        min_npth_slot_width_nm: 1_000_000,
        min_pth_annular_ring_nm: 150_000,
        recommended_pth_annular_ring_nm: Some(200_000),
        min_via_annular_ring_nm: 50_000,
        recommended_via_annular_ring_nm: Some(75_000),
        drill_toolsize_offset_nm: 0,
        min_copper_to_edge_nm: 200_000,
        min_hole_to_hole_nm: 200_000,
        min_pad_hole_to_hole_nm: Some(450_000),
        min_solder_mask_dam_nm: 100_000,
        min_silkscreen_stroke_nm: 150_000,
        min_silkscreen_text_height_nm: 1_000_000,
        min_silkscreen_to_pad_nm: 150_000,
        allow_via_in_pad: false,
    }
}

fn jlcpcb_2l_1oz() -> FabProfile {
    FabProfile {
        id: "jlcpcb-2l-1oz".to_owned(),
        fab: Some(Fab::Jlcpcb),
        min_pad_hole_to_hole_nm: None,
        display_name: "JLCPCB 2-Layer Standard (1 oz)".to_owned(),
        builtin: true,
        applicable_layers: vec![2],
        applicable_copper_oz: Some(1.0),
        source: "JLCPCB Capabilities".to_owned(),
        source_url: Some("https://jlcpcb.com/capabilities/pcb-capabilities".to_owned()),
        spec_revision_date: "2026-04-01".to_owned(),
        min_trace_width_nm: 127_000,
        recommended_trace_width_nm: None,
        min_copper_spacing_nm: 127_000,
        min_smd_pad_spacing_nm: None,
        recommended_copper_spacing_nm: None,
        min_pth_drill_nm: 300_000,
        recommended_pth_drill_nm: None,
        min_npth_drill_nm: 500_000,
        min_slot_width_nm: 500_000,
        min_npth_slot_width_nm: 800_000,
        min_pth_annular_ring_nm: 180_000,
        recommended_pth_annular_ring_nm: Some(254_000),
        min_via_annular_ring_nm: 130_000,
        recommended_via_annular_ring_nm: Some(150_000),
        drill_toolsize_offset_nm: 0,
        min_copper_to_edge_nm: 300_000,
        min_hole_to_hole_nm: 254_000,
        min_solder_mask_dam_nm: 100_000,
        min_silkscreen_stroke_nm: 150_000,
        min_silkscreen_text_height_nm: 1_000_000,
        min_silkscreen_to_pad_nm: 150_000,
        allow_via_in_pad: false,
    }
}

fn jlcpcb_2l_2oz() -> FabProfile {
    FabProfile {
        id: "jlcpcb-2l-2oz".to_owned(),
        fab: Some(Fab::Jlcpcb),
        min_pad_hole_to_hole_nm: None,
        display_name: "JLCPCB 2-Layer Standard (2 oz)".to_owned(),
        builtin: true,
        applicable_layers: vec![2],
        applicable_copper_oz: Some(2.0),
        source: "JLCPCB Capabilities".to_owned(),
        source_url: Some("https://jlcpcb.com/capabilities/pcb-capabilities".to_owned()),
        spec_revision_date: "2026-04-01".to_owned(),
        min_trace_width_nm: 160_000,
        recommended_trace_width_nm: None,
        min_copper_spacing_nm: 160_000,
        min_smd_pad_spacing_nm: None,
        recommended_copper_spacing_nm: None,
        min_pth_drill_nm: 300_000,
        recommended_pth_drill_nm: None,
        min_npth_drill_nm: 500_000,
        min_slot_width_nm: 500_000,
        min_npth_slot_width_nm: 800_000,
        min_pth_annular_ring_nm: 180_000,
        recommended_pth_annular_ring_nm: Some(254_000),
        min_via_annular_ring_nm: 130_000,
        recommended_via_annular_ring_nm: Some(150_000),
        drill_toolsize_offset_nm: 0,
        min_copper_to_edge_nm: 300_000,
        min_hole_to_hole_nm: 254_000,
        min_solder_mask_dam_nm: 100_000,
        min_silkscreen_stroke_nm: 150_000,
        min_silkscreen_text_height_nm: 1_000_000,
        min_silkscreen_to_pad_nm: 150_000,
        allow_via_in_pad: false,
    }
}

fn pcbway_2l_1oz() -> FabProfile {
    FabProfile {
        id: "pcbway-2l-1oz".to_owned(),
        fab: Some(Fab::Pcbway),
        min_pad_hole_to_hole_nm: None,
        display_name: "PCBWay 2-Layer Standard (1 oz)".to_owned(),
        builtin: true,
        applicable_layers: vec![2],
        applicable_copper_oz: Some(1.0),
        source: "PCBWay Capabilities".to_owned(),
        source_url: Some("https://www.pcbway.com/capabilities.html".to_owned()),
        spec_revision_date: "2026-04-01".to_owned(),
        min_trace_width_nm: 100_000,
        recommended_trace_width_nm: Some(152_000),
        min_copper_spacing_nm: 100_000,
        min_smd_pad_spacing_nm: None,
        recommended_copper_spacing_nm: Some(152_000),
        min_pth_drill_nm: 200_000,
        recommended_pth_drill_nm: Some(300_000),
        min_npth_drill_nm: 500_000,
        min_slot_width_nm: 500_000,
        min_npth_slot_width_nm: 800_000,
        min_pth_annular_ring_nm: 150_000,
        recommended_pth_annular_ring_nm: None,
        min_via_annular_ring_nm: 150_000,
        recommended_via_annular_ring_nm: None,
        drill_toolsize_offset_nm: 0,
        min_copper_to_edge_nm: 300_000,
        min_hole_to_hole_nm: 254_000,
        min_solder_mask_dam_nm: 100_000,
        min_silkscreen_stroke_nm: 150_000,
        min_silkscreen_text_height_nm: 800_000,
        min_silkscreen_to_pad_nm: 150_000,
        allow_via_in_pad: false,
    }
}

fn oshpark_2l_1oz() -> FabProfile {
    FabProfile {
        id: "oshpark-2l-1oz".to_owned(),
        fab: Some(Fab::Oshpark),
        min_pad_hole_to_hole_nm: None,
        display_name: "OSH Park 2-Layer Prototype (1 oz)".to_owned(),
        builtin: true,
        applicable_layers: vec![2],
        applicable_copper_oz: Some(1.0),
        source: "OSH Park 2L Specs".to_owned(),
        source_url: Some("https://docs.oshpark.com/services/two-layer/".to_owned()),
        spec_revision_date: "2026-04-01".to_owned(),
        min_trace_width_nm: 152_400,
        recommended_trace_width_nm: None,
        min_copper_spacing_nm: 152_400,
        min_smd_pad_spacing_nm: None,
        recommended_copper_spacing_nm: None,
        min_pth_drill_nm: 254_000,
        recommended_pth_drill_nm: None,
        min_npth_drill_nm: 500_000,
        min_slot_width_nm: 500_000,
        min_npth_slot_width_nm: 800_000,
        min_pth_annular_ring_nm: 127_000,
        recommended_pth_annular_ring_nm: None,
        min_via_annular_ring_nm: 127_000,
        recommended_via_annular_ring_nm: None,
        drill_toolsize_offset_nm: 0,
        min_copper_to_edge_nm: 381_000,
        min_hole_to_hole_nm: 254_000,
        min_solder_mask_dam_nm: 101_600,
        min_silkscreen_stroke_nm: 127_000,
        min_silkscreen_text_height_nm: 800_000,
        min_silkscreen_to_pad_nm: 127_000,
        allow_via_in_pad: false,
    }
}

fn eurocircuits_2l_class6() -> FabProfile {
    FabProfile {
        id: "eurocircuits-2l-class6".to_owned(),
        fab: Some(Fab::Eurocircuits),
        min_pad_hole_to_hole_nm: None,
        display_name: "Eurocircuits 2-Layer Pool Class 6 (1 oz)".to_owned(),
        builtin: true,
        applicable_layers: vec![2],
        applicable_copper_oz: Some(1.0),
        source: "Eurocircuits Pool Class 6".to_owned(),
        source_url: Some("https://www.eurocircuits.com/pcb-design-guidelines/".to_owned()),
        spec_revision_date: "2026-04-01".to_owned(),
        min_trace_width_nm: 125_000,
        recommended_trace_width_nm: Some(150_000),
        min_copper_spacing_nm: 125_000,
        min_smd_pad_spacing_nm: None,
        recommended_copper_spacing_nm: Some(150_000),
        min_pth_drill_nm: 250_000,
        recommended_pth_drill_nm: None,
        min_npth_drill_nm: 450_000,
        min_slot_width_nm: 500_000,
        min_npth_slot_width_nm: 800_000,
        min_pth_annular_ring_nm: 125_000,
        recommended_pth_annular_ring_nm: None,
        min_via_annular_ring_nm: 125_000,
        recommended_via_annular_ring_nm: None,
        drill_toolsize_offset_nm: 100_000,
        min_copper_to_edge_nm: 250_000,
        min_hole_to_hole_nm: 250_000,
        min_solder_mask_dam_nm: 100_000,
        min_silkscreen_stroke_nm: 150_000,
        min_silkscreen_text_height_nm: 1_000_000,
        min_silkscreen_to_pad_nm: 150_000,
        allow_via_in_pad: false,
    }
}
