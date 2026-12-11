# Configuration Guide (`boardproof.toml`)

BoardProof works with zero configuration out of the box, and scales cleanly with a declarative, schema-validated `boardproof.toml` (`schema_version = 1`).

## Scaffolding a Project Config

Run `boardproof init` against your KiCad project directory or `.kicad_pro` file to inspect power rails, reference ground nets, and high-speed signals (read-only) and generate a starter `boardproof.toml`:

```bash
boardproof init path/to/project.kicad_pro --fab jlcpcb
```

For a JLCPCB high-precision silkscreen order (`0.10 mm` stroke / `0.8 mm` text height):

```bash
boardproof init path/to/project.kicad_pro --fab jlcpcb --silkscreen high-precision
```

## Config Discovery Precedence

When running `boardproof check [TARGET]`, BoardProof resolves configuration deterministically in this order:

1. Explicit `--config <PATH>` CLI flag.
2. `boardproof.toml` in the target project directory.
3. Upward search for `.boardproof.toml` walking parent directories until `.git` or the filesystem root.
4. Built-in defaults (`schema_version = 1`).

Unknown keys are rejected with line/column diagnostics and typo suggestions (`Did you mean ...?`).

## Editor Autocompletion (JSON Schema Draft 2020-12)

Export the exact machine-readable schema for your installed version at any time:

```bash
boardproof schema > boardproof.schema.json
```

Point TOML editors (such as Taplo / Even Better TOML in VS Code) at the local schema with a top-of-file directive:

```toml
#:schema ./boardproof.schema.json
schema_version = 1
```

## Complete `boardproof.toml` Reference

```toml
schema_version = 1

[project]
# Optional entry file relative to this config (overridden when an explicit file is passed on the CLI)
entry = "hardware/controller.kicad_pro"
# KiCad 10 Design Variant name (default: "default")
variant = "default"
# Ambient temperature for steady-state thermal calculations (°C)
ambient_temp_c = 25.0
# Plated copper barrel thickness assumed for via thermal checks (µm)
default_via_plating_um = 20.0

[dfm]
# Manufacturer for automatic layer-matched profile selection:
# "jlcpcb", "pcbway", "oshpark", or "eurocircuits"
fab = "jlcpcb"
# Silkscreen printing process: "standard" or "high-precision" (JLCPCB)
silkscreen = "standard"
# Or pin one or more explicit profiles (evaluated independently, never merged):
# fab_profile = ["jlcpcb-2l-1oz", "eurocircuits-2l-class6"]
allow_layer_mismatch = false

# Optional fine-grained overrides on top of the selected profile(s)
[dfm.overrides]
# min_trace_width_mm = 0.15
# min_copper_spacing_mm = 0.15
# min_pth_drill_mm = 0.30
# min_copper_to_edge_mm = 0.35

# Optional custom profile (useful for 4L/6L/8L or VIPPO fabricators)
[dfm.custom_profiles.my-4l-vippo]
applicable_layers = [4, 6]
applicable_copper_oz = 1.0
source = "Vendor 4L/6L Capability Spec"
spec_revision_date = "2026-06-01"
min_trace_width_mm = 0.10
min_copper_spacing_mm = 0.10
min_pth_drill_mm = 0.20
min_pth_annular_ring_mm = 0.125
min_via_annular_ring_mm = 0.10
allow_via_in_pad = true

[thermal]
max_temp_rise_c = 20.0
max_ir_drop_percent = 3.0
max_ir_drop_mv = 100.0
# Open classical steady-state coefficients (external / internal copper)
k_external = 0.048
k_internal = 0.024
# Recognize inline net suffixes such as +5V_2.5A or MOTOR_750mA
parse_net_name_currents = true

[return_path]
auto_detect_nets = true
reference_nets = ["GND", "DGND", "AGND"]
high_speed_nets = ["USB_D+", "USB_D-", "SPI1_SCK"]
high_speed_net_classes = ["HighSpeed", "USB"]
ignore_nets = ["LED_STATUS"]
min_split_crossing_mm = 0.90
pad_escape_margin_mm = 1.0
max_detour_length_mm = 10.0
max_detour_search_mm = 40.0
max_loop_area_mm2 = 15.0
error_loop_area_mm2 = 50.0
min_coverage_pct = 80.0
edge_proximity_margin_mm = 0.0

[[return_path.diff_pairs]]
pos = "USB_D+"
neg = "USB_D-"
max_length_mismatch_mm = 2.5

# Per-net electrical & thermal annotations
[nets."+5V_VBUS"]
role = "power"
current_a = 2.5
voltage_v = 5.0
max_voltage_v = 20.0          # Required for accurate EE-011 derating on variable-voltage rails
source_refs = ["J1"]          # Improves THM-001/THM-002 branch & nodal IR-drop accuracy

[nets."I2C_SDA"]
offboard_pullups = false

# Net-class defaults (overridden by [nets.<name>])
[net_classes."Power"]
current_a = 1.5
voltage_v = 3.3

# Per-component semantic hints
[components."J1"]
usb_c_role = "sink"           # "sink" | "source" | "drp" | "pd_controller" | "ignore"
usb_c_power_detect = false    # true enforces +/-10% USB-C Table 4-28 Rd tolerance

[components."U1"]
internal_pullup = true        # Suppresses EE-010 on ICs with strong internal reset/enable pull-ups

[components."K1"]
inductive_load = true         # Forces EE-007 flyback diode verification

# Per-rule severity and parameter overrides
[rules."EE-002"]
severity = "warning"          # "error" | "warning" | "info" | "off"
max_euclidean_mm = 5.0
max_trace_mm = 8.0
max_vias = 1

[rules."DFM-007"]
flag_ganged_mask = false

# Auditable waivers
[[waivers]]
rule = "DFM-011"              # Exact Rule ID or wildcard (e.g. "DFM-*")
refs = ["U1"]                 # Optional RefDes filter
nets = ["GND"]                # Optional net filter
layer = "F.Cu"                # Optional layer/scope filter
variants = ["default"]        # Optional KiCad 10 variant scope
fingerprint = "a1b2c3d4e5f60708"  # Optional exact finding pin from JSON/HTML/IPC plugin
reason = "Thermal pad GND vias intentionally placed under QFN center pad per datasheet."
author = "alice"
expires = "2027-12-31"        # Optional ISO-8601 expiry date (YYYY-MM-DD)
```

## Auditable Waivers & Reproducible CI Dates

Every waiver requires a human `reason` of at least 8 characters and appears in the **Waived Findings Audit** section of Markdown, JSON, SARIF (`suppressions`), and HTML reports.

- **Pinning a single finding:** Copy the `fingerprint` from the JSON report, HTML viewer, or KiCad IPC plugin (**Right-click → Copy `boardproof.toml` Waiver Template**).
- **Dated waivers in CI:** Pass `--as-of YYYY-MM-DD` so expiry checks (`WAIVER-EXPIRED`) remain 100% deterministic across machines and time zones.
- **Preventing stale waivers:** Pass `--strict-waivers` to emit `WAIVER-UNUSED` warnings whenever an active waiver matches zero findings.
- **Inline KiCad schematic/footprint waivers:** Add custom fields `BoardProof_Ignore = "EE-001,DFM-011"` and `BoardProof_Ignore_Reason = "Justification >= 8 chars"` directly to a KiCad symbol or footprint.

See [guides/rules-reference.md](./rules-reference.md) for every rule's thresholds, equations, and rule-specific configuration options.
