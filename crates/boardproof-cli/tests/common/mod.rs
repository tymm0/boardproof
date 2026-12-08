use serde_json::Value;

/// Verify the public registry contract on every active and waived fixture finding.
pub fn checked_report(bytes: &[u8]) -> Value {
    let report: Value = serde_json::from_slice(bytes).unwrap();
    for field in ["diagnostics", "waived_diagnostics"] {
        for diagnostic in report[field].as_array().unwrap() {
            let id = diagnostic["rule_id"].as_str().unwrap();
            assert!(boardproof_rules::find_rule_descriptor(id).is_some(), "{id}");
        }
    }
    report
}
