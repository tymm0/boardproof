use std::{fs, path::Path, process::Command};

fn report(case: &str, args: &[&str], output: &Path) -> String {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(case);
    let run = Command::new(env!("CARGO_BIN_EXE_boardproof"))
        .current_dir(fixture)
        .args([
            "check",
            "board.kicad_pcb",
            "--fail-on",
            "none",
            "--html-out",
        ])
        .arg(output)
        .args(args)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    fs::read_to_string(output).unwrap()
}

fn rule_status<'a>(html: &'a str, id: &str) -> &'a str {
    let row = html
        .lines()
        .find(|line| line.starts_with(&format!("<tr><td><code>{id}</code>")))
        .unwrap();
    row.rsplit_once("\">")
        .unwrap()
        .1
        .split_once("</span>")
        .unwrap()
        .0
}

#[test]
fn matrix_uses_applicable_profiles_and_honors_rule_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.html");
    let case = "dfm/profile_applicability";
    // Applicability is independent of whether the user wants the profile notice.
    let skipped = report(
        case,
        &[
            "--fab-profile",
            "jlcpcb-2l-1oz",
            "--engines",
            "dfm",
            "--disable-rule",
            "DFM-PROFILE",
        ],
        &path,
    );
    for n in [1, 2, 3, 4, 5, 6, 7, 11] {
        assert_eq!(
            rule_status(&skipped, &format!("DFM-{n:03}")),
            "Skipped (no applicable fab profile)"
        );
    }
    assert_eq!(rule_status(&skipped, "DFM-008"), "Pass");
    let forced = report(
        case,
        &["--fab-profile", "jlcpcb-2l-1oz", "--force-fab-profile"],
        &path,
    );
    assert_eq!(rule_status(&forced, "DFM-001"), "1 err");
    let mixed = report(
        case,
        &[
            "--config",
            "custom.toml",
            "--fab-profile",
            "local-4l,jlcpcb-2l-1oz",
        ],
        &path,
    );
    assert_eq!(rule_status(&mixed, "DFM-001"), "Pass");

    let disabled = report(
        "rp/rp004_pair_asymmetry",
        &[
            "--engines",
            "rp",
            "--disable-rule",
            "RP-001,RP-002,RP-003,RP-004",
        ],
        &path,
    );
    for n in 1..=4 {
        assert_eq!(rule_status(&disabled, &format!("RP-{n:03}")), "Disabled");
    }
    assert!(!disabled.contains(">Pass</span>"));
}

/// Run against the actual SVG hit-testing and DOM event implementation. CI supplies Chrome.
#[test]
#[ignore = "requires a Chromium browser; set BOARDPROOF_TEST_CHROME to its executable"]
fn browser_displays_reported_copper_and_reveals_filtered_waivers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.html");
    let browser =
        std::env::var_os("BOARDPROOF_TEST_CHROME").unwrap_or_else(|| "google-chrome".into());
    for (case, script) in [
        (
            "dfm/dfm002_pcbway_warn_and_nettie",
            r#"
            const pads = [...document.querySelectorAll('#layer-f-cu .pad')];
            const filled = x => pads.some(p => p.isPointInFill(new DOMPoint(x, 0)));
            check([5.35, 5.45, 5.55].every(filled), 'net-tie copper including the overlap');
            check(!filled(6.5), 'space outside pads');
        "#,
        ),
        (
            "compat/kicad9_zones_and_teardrops",
            r#"
            const via = layer => document.querySelector('#layer-' + layer + ' .via');
            const at = x => new DOMPoint(x, 10);
            const front = via('f-cu'), back = via('b-cu');
            check(front.isPointInStroke(at(15.45)), '1 mm front land');
            check(back.isPointInStroke(at(15.35)) && !back.isPointInStroke(at(15.45)), '0.8 mm back land');
            check(!front.isPointInStroke(at(15.1)), '0.3 mm drill opening');
            check(!via('in1-cu') && !via('in2-cu'), 'stripped inner lands');
            document.querySelector('[data-layer-toggle="layer-drills"]').click();
            check(front.getClientRects().length && !document.querySelector('#layer-drills').getClientRects().length, 'drills toggle preserves copper');
        "#,
        ),
        (
            "waivers/pair_inline",
            r#"
            const click = selector => document.querySelector(selector).click();
            const search = document.querySelector('#bp-search');
            search.value = 'no matching finding';
            search.dispatchEvent(new Event('input'));
            click('[data-filter-engine="dfm"]');
            click('[data-filter-sev="error"]');
            click('[data-layer-toggle="layer-overlays"]');
            click('[data-tab="waived"]');
            click('.jump-diag');
            const card = document.querySelector('.diag-card.selected');
            const pin = document.querySelector('.overlay-item.active');
            check(card.dataset.waived === 'true' && card.getClientRects().length, 'visible waived card');
            check(pin.dataset.diagIdx === card.dataset.diagIdx && pin.getClientRects().length, 'visible matching pin');
            check(search.value === '' && document.querySelector('[data-filter-engine="all"].active') &&
                  document.querySelector('[data-filter-sev="waived"].active'), 'filter controls match the results');
            check(document.querySelector('#bp-visible-count').textContent === 'Showing 1 of 2', 'filter count');
        "#,
        ),
    ] {
        let html = report(case, &["--fab", "jlcpcb"], &path);
        let probe = format!(
            r#"<script>
            function check(ok, message) {{ if (!ok) throw Error(message); }}
            try {{ {script}
                document.body.dataset.testResult = 'passed';
            }} catch (e) {{ document.body.dataset.testResult = e.message; }}
        </script></body>"#
        );
        fs::write(&path, html.replace("</body>", &probe)).unwrap();
        let page = Command::new(&browser)
            .args([
                "--headless",
                "--disable-gpu",
                "--no-first-run",
                "--dump-dom",
            ])
            .arg(format!(
                "--user-data-dir={}",
                dir.path().join("profile").display()
            ))
            .arg(&path)
            .output()
            .expect("launch Chromium");
        let dom = String::from_utf8_lossy(&page.stdout);
        let body = dom
            .lines()
            .find(|l| l.contains("<body"))
            .unwrap_or("missing body");
        assert!(
            page.status.success() && body.contains("data-test-result=\"passed\""),
            "{case}: {body}\n{}",
            String::from_utf8_lossy(&page.stderr)
        );
    }
}
