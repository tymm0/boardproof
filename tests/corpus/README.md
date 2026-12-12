# Real-board verification

The offline [smoke set](smoke/README.md) runs under Cargo. The larger
[manifest](corpus.toml) pins 150 GitHub projects by repository, full commit,
project path and SHA-256. It includes 38 KiCad 8, 64 KiCad 9 and 48 KiCad 10
projects. There are 116 two-layer, 32 four-layer and two six-layer projects.

## Hardware licenses and attribution

The manifest's `license` field describes the selected design. It records 133 MIT,
14 Apache-2.0 and three CERN-OHL-P-2.0 grants. The [license review](license-review.json)
also records the repository license, exact revision, project, source digest, grant
path and hashes of the evidence and notices kept with each download. It covers
the 150 primary and seven additional parity pins. For a file in the review,
open `https://github.com/<repository>/blob/<revision>/<path>`. The supplemental
`LICENSE.Apache-2.0.txt` for the wafer.space example comes from BoardProof's
[copy](../../LICENSE) of the [official text](https://www.apache.org/licenses/LICENSE-2.0.txt).
The upstream README and SOURCES.md identify that example's license and origin.

The review checks the grant at the pinned revision, documentation, more specific
hardware terms, notices and embedded asset references. A repository-wide grant
is recorded when no narrower terms were found. The
[KiCad design exception](https://www.kicad.org/libraries/license/) applies to
stock library data embedded in designs. Third-party libraries can have their own
terms. These checks do not establish ownership of every embedded asset.

Keep snapshots local. CI downloads into runner temporary storage and publishes
aggregate measurements. Do not mirror downloads, publish source-bearing reports
or renders, or extract library parts for redistribution without a separate review
of the applicable terms. Only the [smoke set](smoke/README.md) is vendored.
Retain each upstream copyright, license and applicable component notice.

When changing a pin, inspect the actual archive at the new revision, including
board-specific documentation, nested license files, credits and embedded parts.
Exclude unresolved or nonpermissive designs. Record the applicable hardware
grant and all relevant notices before updating the manifests and labels. The
corpus and KiCad parity runners use the same review and downloader. A changed
pin or a missing or altered notice fails validation, including offline. Use a
fresh cache when moving from a previous snapshot format.

## Reproduce the corpus run

Run these commands from the repository root. The downloader uses `curl` to fetch missing snapshots. The CLI reads verified local files.

```sh
cargo build --locked --release --bin boardproof
cargo xtask corpus --bin target/release/boardproof \
  --cache target/pinned --determinism --jobs 3 --timeout 90 \
  --reports target/reports --json-out target/summary.json --markdown-out target/summary.md
cargo xtask accuracy --bin target/release/boardproof \
  --cache target/pinned --reports target/reports --require-release --out target/accuracy.json
cargo test --locked -p xtask corpus
```

Add `--offline` to the corpus command to disallow downloads. Use a fresh report
directory per build. A limited run (`--limit N`) is for debugging. Normal runs
validate the full manifest and require at least 99.5% successful analyses.
Finding violations (exit 1) is a successful analysis. Crashes, invalid
reports, cache failures, timeouts and inconsistent output always fail.
The latency distribution uses the first process per project, including startup
and JSON generation, excluding downloads. Parallel jobs can increase latency.

The downloader checks the archive revision and extracts the selected project,
board, optional design rules, local schematics and reviewed evidence. Source hashes
cover sorted UTF-8 relative paths, each followed by a NUL and the binary SHA-256
of that file's original bytes. Unexpected files, links and content mismatches
invalidate the cache. Updating a pin requires reviewing its license, content,
version and layer count, regenerating the snapshot hash and revalidating labels.
The label revision hashes the UTF-8 manifest with LF line endings.

For differential testing use KiCad 10 and the independent netlist reader.

```sh
cargo build --release --locked -p boardproof-kicad --example netlist
cargo xtask parity --reader target/release/examples/netlist \
  --hierarchy-cache target/pinned --corpus-cache target/pinned
cargo test --locked -p boardproof-cli --test semantic -- --ignored
```

The comparison includes 36 hierarchical projects, 28 [additional projects](../parity/corpus.json)
and 11 compatibility fixtures. The additional set reuses 21 primary pins and
has seven independent pins. No project is counted in both parity groups.
It compares pin groups and explicit names. Use `--exact-names` to also compare
KiCad-generated labels. The exporter runs on disposable copies. Add `--offline`
to require already verified snapshots for both sets.

## Interpret accuracy results

The benchmark selects JLCPCB with standard silkscreen and a fixed date. This
choice defines a common test condition. It does not identify who manufactured
a design. Two six-layer projects and one four-layer stackup lack a matching
1 oz profile. The width check independently reads routed segment and arc UUIDs
and decimal widths from the other 147 native KiCad sources. Its counts cover
the trace-width subtype only.

[Labels](labels.json) group fingerprints by physical defect and pinned project.
A `real_issue` is a positive under the test conditions. A `clean` label guards
against a specific false positive. A missing positive counts as a miss.
A case marked `regression` must retain its expected verdict on every run.
Waived findings are excluded. Each `seeded_real_board` case compares a generated
input with its control in a fresh temporary directory. Six cases narrow an
existing track or remove an existing outline segment. Three more introduce
copper near a host edge. The other 87 splice checked-in circuit or geometry
blocks into three KiCad 10 hosts, reserving layout space in the control and
mutation alike. These cases require a new finding of the expected rule and
subtype at the injected source location. They exercise integration with real
designs and do not estimate field prevalence or independently observed recall.

[Production review](production-review.md) records the evidence, measurements,
per-board counts and limitations. The production entries in [labels.json](labels.json)
bind each decision to the project path, exact revision, snapshot digest and upstream
README. The [case inventory](review_cohort.json) stores frozen expectations.
Each method specifies a rule, rationale and positive or clean classification.
Each key under a board and method identifies one physical case by source line,
reference, UUID, net or position. Numeric measurements follow the method's
units. Space-separated fingerprints on the same row are alternative observations
of that case. Update this inventory only after inspecting the independent evidence.
A newly emitted warning or error requires review. Disappearing positives count
as misses even if demoted to informational severity.

Push, nightly and manual corpus jobs all use `--require-release`. The gate
requires 25 reviewed boards, no unreviewed production errors or warnings,
and false-positive fractions below 5% for errors and 15% for warnings.
Zero recall with any positive blocks release. With at least five real defects,
minimum recall is 90% for exact or high confidence and 85% for medium confidence.
Default errors and warnings with fewer positives require at least three passing
seeded cases and the fixture suite. Missing denominators remain unknown.
Use `--aggregate-only` on the corpus and accuracy commands to reproduce CI publication.
Full diagnostics under `--reports` and local source files stay private.

## Performance, reproducibility and fuzzing

The [corpus workflow](../../.github/workflows/corpus-parity.yml) checks real boards,
KiCad parity and performance alongside five fuzz targets.

- Pushes to `main` run 2,500 fuzz executions per target (12,500 total).
- At 05:17 UTC Monday through Saturday, the workflow compares `main` with its
  last successful full run. Changes to the Rust workspace, Cargo configuration,
  toolchain, tests, fuzz targets or corpus workflow trigger the full suite.
  If there is no usable baseline, the full suite runs.
- Sundays at 05:17 UTC and manual runs always run the full suite, including
  two million executions per target (10 million total).

```sh
cargo build --release --locked -p boardproof-cli --bin boardproof \
  -p boardproof-kicad --example measure_ingestion
cargo xtask performance --bin target/release/boardproof \
  --reader target/release/examples/measure_ingestion --cache target/pinned \
  --offline --out target/performance.json
cargo bench --locked -p boardproof-rules --bench ingestion
```

The Linux timing job uses GNU time, four Rayon workers for the CLI, one warm-up
and five samples. It checks the median ingestion and end-to-end times and the
maximum RSS on three generated scales. Two pinned projects near the small and
medium scales also have end-to-end and RSS limits. Their ingestion times are
reported separately. The CLI writes terminal, JSON, HTML and SARIF output.
The three-OS CI matrix additionally compares Markdown and schema hashes, checks
a dated waiver and compares one and eight workers before uploading each digest set.

On Linux install the nightly in `fuzz/rust-toolchain.toml`, then run

```sh
cargo install cargo-fuzz --version 0.13.1 --locked
cargo xtask fuzz --jobs 2
```

This runs two million libFuzzer executions per target with overflow checks,
without sanitizers. Use `--runs 2500` for a smoke run or `--target pcb` to
isolate one decoder. PCB and polygon campaigns use independent random seeds.
Every shard must finish its budget. Logs, crash inputs and counts land in
`fuzz/artifacts/`. Reproduce a failure with the matching binary and input,
then keep a minimized reproducer under `fuzz/regressions/<target>/` so it
runs before future campaigns.
