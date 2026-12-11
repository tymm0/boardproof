//! Emit the reconstructed schematic pin map for differential testing with KiCad.
use boardproof_kicad::load_sch_only_target;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    path::PathBuf,
};

fn main() -> Result<(), Box<dyn Error>> {
    let target = env::args_os()
        .nth(1)
        .ok_or("expected a schematic or project path")?;
    let graph = load_sch_only_target(&PathBuf::from(target))?;
    let mut pins = BTreeMap::<String, BTreeMap<String, BTreeSet<String>>>::new();
    for component in graph
        .components
        .iter()
        .filter(|c| !c.reference.starts_with('#'))
    {
        for p in &component.pins {
            pins.entry(component.reference.clone())
                .or_default()
                .entry(p.number.clone())
                .or_default()
                // KiCad's XML exporter uses this sentinel for an empty net.
                .insert(if p.net.is_empty() {
                    "<NO NET>".into()
                } else {
                    p.net.clone()
                });
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(
            &serde_json::json!({"pins":pins,"sheets":graph.schematic_files})
        )?
    );
    Ok(())
}
