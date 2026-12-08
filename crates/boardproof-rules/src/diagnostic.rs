//! Canonical diagnostic schema, deterministic sorting, and SHA-256 fingerprinting.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use boardproof_ir::{CoordNm, nm_to_mm};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Diagnostic severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// High-confidence electrical, DFM, thermal, or return-path failure.
    Error,
    /// Elevated respin, EMI, surcharge, or reliability risk.
    Warning,
    /// Advisory notice or optimization tip.
    Info,
}

impl Severity {
    /// Canonical severity rank (`error` = 0, `warning` = 1, `info` = 2).
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Error => 0,
            Self::Warning => 1,
            Self::Info => 2,
        }
    }
}

impl Ord for Severity {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Severity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Intrinsic detection certainty of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// Proven mathematically from exact geometry, fab limits, or structural netlist facts.
    Exact,
    /// Strong structural match or conservative analytical screening on a proven series path.
    High,
    /// Relies on naming/role classification heuristics or bounded screening.
    Medium,
}

/// Primary source and physical location of a diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "LocationWire", into = "LocationWire")]
pub struct Location {
    /// Workspace-relative POSIX path to `.kicad_pcb` or `.kicad_sch`.
    pub file: String,
    /// 1-based line number in the S-expression file (for SARIF / editor jump).
    pub line: Option<u32>,
    /// KiCad PCB layer name (e.g. `"F.Cu"`, `"B.Cu"`) or schematic sheet path (e.g. `"/Power"`).
    pub scope: String,
    /// Physical board or schematic X coordinate in millimeters.
    pub x_mm: Option<f64>,
    /// Physical board or schematic Y coordinate in millimeters.
    pub y_mm: Option<f64>,
    /// Exact integer nanometer X coordinate used for canonical sorting.
    #[serde(skip)]
    pub x_nm: Option<CoordNm>,
    /// Exact integer nanometer Y coordinate used for canonical sorting.
    #[serde(skip)]
    pub y_nm: Option<CoordNm>,
}

// Older reports carry millimeters only. Preserve their shape when both integer
// coordinates can be reconstructed, and carry the exact pair otherwise.
#[derive(Serialize, Deserialize)]
struct LocationWire {
    file: String,
    line: Option<u32>,
    scope: String,
    x_mm: Option<f64>,
    y_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exact_nm: Option<[Option<CoordNm>; 2]>,
}

fn inferred_nm(mm: Option<f64>) -> Option<CoordNm> {
    let mm = mm?;
    let nm = libm::round(mm * boardproof_ir::NM_PER_MM as f64) as CoordNm;
    (nm_to_mm(nm) == mm).then_some(nm)
}

impl From<Location> for LocationWire {
    fn from(loc: Location) -> Self {
        let inferred = [inferred_nm(loc.x_mm), inferred_nm(loc.y_mm)];
        let exact = [loc.x_nm, loc.y_nm];
        Self {
            file: loc.file,
            line: loc.line,
            scope: loc.scope,
            x_mm: loc.x_mm,
            y_mm: loc.y_mm,
            exact_nm: (exact != inferred).then_some(exact),
        }
    }
}

impl From<LocationWire> for Location {
    fn from(wire: LocationWire) -> Self {
        let [x_nm, y_nm] = wire
            .exact_nm
            .unwrap_or_else(|| [inferred_nm(wire.x_mm), inferred_nm(wire.y_mm)]);
        Self {
            file: wire.file,
            line: wire.line,
            scope: wire.scope,
            x_mm: wire.x_mm,
            y_mm: wire.y_mm,
            x_nm,
            y_nm,
        }
    }
}

impl Location {
    /// Create a [`Location`] from exact integer nanometer coordinates.
    #[must_use]
    pub fn from_nm(
        file: impl Into<String>,
        line: Option<u32>,
        scope: impl Into<String>,
        x_nm: Option<CoordNm>,
        y_nm: Option<CoordNm>,
    ) -> Self {
        Self {
            file: file.into(),
            line,
            scope: scope.into(),
            x_mm: x_nm.map(nm_to_mm),
            y_mm: y_nm.map(nm_to_mm),
            x_nm,
            y_nm,
        }
    }
}

/// Secondary contextual location related to a diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelatedLocation {
    /// Human-readable label explaining this related location.
    pub label: String,
    /// Source and physical coordinates.
    pub location: Location,
}

/// Visual rendering style for report and IPC overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayStyle {
    /// Error highlight.
    Error,
    /// Warning highlight.
    Warning,
    /// Informational or reference highlight.
    Info,
    /// Return-path detour loop or path overlay.
    Detour,
}

/// Visual highlight primitive for HTML/SVG reports and KiCad IPC overlays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OverlayPrimitive {
    /// Circular point marker on the board viewport.
    PointMarker {
        /// X coordinate in millimeters.
        x_mm: f64,
        /// Y coordinate in millimeters.
        y_mm: f64,
        /// Marker radius in millimeters.
        radius_mm: f64,
        /// Optional short label.
        label: Option<String>,
    },
    /// Polyline path (e.g., decoupling path, clearance bridge, return detour).
    Polyline {
        /// Ordered `(x_mm, y_mm)` vertices.
        points_mm: Vec<(f64, f64)>,
        /// Stroke width in millimeters.
        width_mm: f64,
        /// Whether to render dashed.
        dashed: bool,
        /// Visual style token.
        style: OverlayStyle,
    },
    /// Closed polygon ring (e.g., ground-pour split void or solder-mask sliver).
    Polygon {
        /// Closed ring vertices in millimeters.
        ring_mm: Vec<(f64, f64)>,
        /// Visual style token.
        style: OverlayStyle,
    },
}

/// Structured numeric or textual metric attached to a diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MetricValue {
    Null,
    /// Exact integer count or nanometer value. Try integers first in untagged deserialization.
    Int(i64),
    /// Floating-point SI measurement (mm, °C, mV, Ω, A).
    Float(f64),
    /// Boolean classification flag.
    Bool(bool),
    /// Machine-readable string value (e.g., `"domain_split"`, `"exact"`).
    Text(String),
}

/// Source of an applied waiver suppression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaiverSource {
    /// Matched an entry in `boardproof.toml`.
    ConfigFile,
    /// Matched an inline `BoardProof_Ignore` symbol or footprint property.
    InlineProperty,
}

/// Audit metadata attached when a diagnostic is suppressed by a waiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedWaiver {
    /// Where the waiver originated.
    pub source: WaiverSource,
    /// Required human-authored justification.
    pub reason: String,
    /// Optional author identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Optional ISO-8601 expiration date (`YYYY-MM-DD`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
}

/// Canonical diagnostic emitted by all verification engines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Deterministic SHA-256 fingerprint truncated to 16 lowercase hex chars.
    pub fingerprint: String,
    /// Permanent rule identifier (e.g. `"RP-001"`, `"DFM-004"`).
    pub rule_id: String,
    /// Stable machine-readable violation subtype within the rule.
    pub subtype: String,
    /// Engine identifier (`"ee"`, `"dfm"`, `"thm"`, `"rp"`).
    pub engine: String,
    /// Effective severity after configuration overrides.
    pub severity: Severity,
    /// Intrinsic detection certainty.
    pub confidence: Confidence,
    /// Short one-line summary (`< 100` chars).
    pub title: String,
    /// Detailed engineering explanation with measured values.
    pub message: String,
    /// Actionable step-by-step fix recommendation.
    pub remediation: String,
    /// Primary board or schematic location.
    pub location: Location,
    /// Optional related secondary locations.
    pub related_locations: Vec<RelatedLocation>,
    /// Optional visual highlight geometry for HTML/SVG and IPC plugin.
    pub overlay_geometry: Vec<OverlayPrimitive>,
    /// Involved KiCad item UUIDs for live IPC selection.
    pub kicad_uuids: Vec<String>,
    /// Structured key-value measurements in deterministic key order.
    pub metrics: BTreeMap<String, MetricValue>,
    /// Involved reference designators.
    pub refs: Vec<String>,
    /// Involved net names.
    pub nets: Vec<String>,
    /// Applied waiver suppression metadata, if waived.
    pub waiver: Option<AppliedWaiver>,
}

/// Quantize a nanometer coordinate to `0.1 mm` (`100_000 nm`) buckets using deterministic
/// integer rounding half away from zero.
#[must_use]
pub fn quantize_to_0_1mm(coord_nm: Option<CoordNm>) -> String {
    const BUCKET_NM: CoordNm = 100_000;
    const HALF_BUCKET_NM: CoordNm = 50_000;
    match coord_nm {
        None => "none".to_owned(),
        Some(nm) => {
            let bucket = if nm >= 0 {
                nm.saturating_add(HALF_BUCKET_NM) / BUCKET_NM
            } else {
                nm.saturating_sub(HALF_BUCKET_NM) / BUCKET_NM
            };
            bucket.to_string()
        }
    }
}

/// Input fields used to compute a canonical 16-hex-character SHA-256 diagnostic fingerprint.
#[derive(Debug, Clone, Copy)]
pub struct FingerprintInput<'a> {
    /// Permanent rule identifier (e.g. `"RP-001"`).
    pub rule_id: &'a str,
    /// Stable machine-readable violation subtype.
    pub subtype: &'a str,
    /// Involved reference designators (order-independent).
    pub refs: &'a [String],
    /// Involved net names (order-independent).
    pub nets: &'a [String],
    /// Stable item identities (UUID-backed preferred; order-independent).
    pub item_keys: &'a [String],
    /// Layer name or schematic sheet path.
    pub scope: &'a str,
    /// Optional X coordinate in nanometers (quantized to `0.1 mm`).
    pub x_nm: Option<CoordNm>,
    /// Optional Y coordinate in nanometers (quantized to `0.1 mm`).
    pub y_nm: Option<CoordNm>,
}

/// Compute the canonical 16-hex-character SHA-256 diagnostic fingerprint.
#[must_use]
pub fn compute_fingerprint(input: &FingerprintInput<'_>) -> String {
    let mut sorted_refs = input.refs.to_vec();
    sorted_refs.sort();
    let mut sorted_nets = input.nets.to_vec();
    sorted_nets.sort();
    let mut sorted_keys = input.item_keys.to_vec();
    sorted_keys.sort();

    let payload = format!(
        "{}|{}|{}|{}|{}|{}|{},{}",
        input.rule_id,
        input.subtype,
        sorted_refs.join(","),
        sorted_nets.join(","),
        sorted_keys.join(","),
        input.scope,
        quantize_to_0_1mm(input.x_nm),
        quantize_to_0_1mm(input.y_nm),
    );

    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn cmp_opt_coord(a: Option<CoordNm>, b: Option<CoordNm>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Canonical deterministic comparator for [`Diagnostic`] ordering across all reports.
#[must_use]
pub fn cmp_diagnostics(a: &Diagnostic, b: &Diagnostic) -> Ordering {
    a.waiver
        .is_some()
        .cmp(&b.waiver.is_some())
        .then_with(|| a.severity.rank().cmp(&b.severity.rank()))
        .then_with(|| a.rule_id.cmp(&b.rule_id))
        .then_with(|| a.location.file.cmp(&b.location.file))
        .then_with(|| a.location.scope.cmp(&b.location.scope))
        .then_with(|| cmp_opt_coord(a.location.x_nm, b.location.x_nm))
        .then_with(|| cmp_opt_coord(a.location.y_nm, b.location.y_nm))
        .then_with(|| a.refs.join(",").cmp(&b.refs.join(",")))
        .then_with(|| a.fingerprint.cmp(&b.fingerprint))
}

/// Sort diagnostics in place using [`cmp_diagnostics`].
pub fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(cmp_diagnostics);
}
