use boardproof_kicad::{KicadLoadError, load_target};
use std::{fs, path::Path};

const ROOT: &str = include_str!(
    "../../../tests/fixtures/compat/kicad8_hierarchical_multi_instance/main.kicad_sch"
);
const CHANNEL: &str = include_str!(
    "../../../tests/fixtures/compat/kicad8_hierarchical_multi_instance/channel.kicad_sch"
);

#[test]
fn root_aliases_deduplicate_while_channel_instances_remain_distinct() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sheets")).unwrap();
    fs::create_dir(root.join("shared")).unwrap();
    fs::write(
        root.join("main.kicad_sch"),
        ROOT.replace("channel.kicad_sch", "sheets/../shared/channel.kicad_sch"),
    )
    .unwrap();
    fs::write(root.join("shared/channel.kicad_sch"), CHANNEL).unwrap();
    let entry = root.join("main.kicad_pro");
    fs::write(&entry, r#"{"schematic":{"top_level_sheets":[{"filename":"./main.kicad_sch","name":"Duplicate"},{"filename":"sheets/../main.kicad_sch","name":"Another spelling"}]}}"#).unwrap();
    let graph = load_target(&entry).unwrap();
    assert_eq!(graph.schematic_files.len(), 2);
    assert!(graph.schematic_files.iter().all(|p| !p.contains("/../")));
    let mut channels = graph
        .components
        .iter()
        .map(|c| (c.reference.as_str(), c.pins[0].net.as_str()))
        .collect::<Vec<_>>();
    channels.sort_unstable();
    assert_eq!(channels, [("R1", "RAIL1"), ("R2", "RAIL2")]);
}

fn check_both_reference_sites(directory: &Path, reference: &str) {
    let main = directory.join("main.kicad_sch");
    let pro = directory.join("main.kicad_pro");
    fs::write(&pro, "{}").unwrap();
    fs::write(&main, ROOT.replace("channel.kicad_sch", reference)).unwrap();
    assert!(matches!(
        load_target(&main),
        Err(KicadLoadError::SheetOutsideProject { .. })
    ));
    fs::write(&main, CHANNEL).unwrap();
    let config = serde_json::json!({"schematic":{"top_level_sheets":[{"filename":reference}]}});
    fs::write(&pro, config.to_string()).unwrap();
    assert!(matches!(
        load_target(&pro),
        Err(KicadLoadError::SheetOutsideProject { .. })
    ));
}

#[test]
fn sheet_contents_are_read_only_within_the_project_directory() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let outside = temp.path().join("other.kicad_sch");
    fs::write(&outside, "invalid schematic").unwrap();
    check_both_reference_sites(&project, "../other.kicad_sch");
    check_both_reference_sites(&project, &outside.to_string_lossy().replace('\\', "/"));
    let link = project.join("shared.kicad_sch");
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(&outside, &link);
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(&outside, &link);
    match result {
        Ok(()) => check_both_reference_sites(&project, "shared.kicad_sch"),
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(1314) => {}
        Err(error) => panic!("creating test symlink: {error}"),
    }
}
