//! Measure the production parser and graph construction separately from CLI startup.
use boardproof_kicad::load_target;
use std::{env, error::Error, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let target = PathBuf::from(env::args_os().nth(1).ok_or("missing input")?);
    let started = Instant::now();
    let mut graph = load_target(&target)?;
    let spatial = boardproof_ir::SpatialIndex::build(&graph)?;
    spatial.update_zone_metadata(&mut graph);
    let duration = started.elapsed();
    println!(
        "{}",
        serde_json::json!({
            "parse_ns": duration.as_nanos(),
            "footprints": graph.footprints.len(),
            "tracks": graph.tracks.len(),
            "zones": graph.zones.len(),
            "components": graph.components.len()
        })
    );
    Ok(())
}
