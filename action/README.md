# BoardProof GitHub Action

Local-first, deterministic KiCad 8/9/10 PCB & schematic verification directly on your GitHub Actions runner (`ubuntu-latest`, `macos-latest`, `windows-latest`).

## Security & Privacy Model

- **Runner-local verification.** The default `version: source` builds the CLI from the selected Action revision with stable Rust and `cargo build --locked --release`. Cargo may download build dependencies. BoardProof checks your design offline.
- **Release verification.** With this Action revision, set `version: v1.0.0` to download the prebuilt CLI. The [release manifest](release-manifest.json) pins both the archive and executable SHA-256 digests for all six targets. The installer checks each cache hit against the executable pin. The original `action@v1.0.0` tag predates these pins and defaults to a source build. For an offline runner, set `BOARDPROOF_BINARY_PATH` to a trusted, compatible local binary.
- **Runner-Local Default Mode:** All publishing inputs (`log-findings`, `write-step-summary`, `post-pr-comment`, `upload-sarif`, `upload-html-artifact`) default to `false`. By default, nothing is posted to Pull Requests, `$GITHUB_STEP_SUMMARY` stays empty, no artifacts or SARIF are uploaded, and run logs print only concise pass/fail counts while full reports remain on the runner filesystem at `json-path`, `sarif-path`, and `html-path`.

## Example Workflow

```yaml
name: Hardware Verification
on:
  pull_request:
    paths:
      - "**/*.kicad_pro"
      - "**/*.kicad_sch"
      - "**/*.kicad_pcb"
      - "**/*.kicad_dru"
      - "**/boardproof.toml"
      - ".boardproof.toml"

permissions:
  contents: read
  pull-requests: write       # Only needed if post-pr-comment: true
  security-events: write     # Only needed if upload-sarif: true

jobs:
  boardproof:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: dtolnay/rust-toolchain@stable
      - uses: tymm0/boardproof/action@main
        with:
          version: source
          target: hardware/controller.kicad_pro
          fab: jlcpcb
          silkscreen: standard
          # Explicit opt-in publishing flags (leave false for strict runner-local mode):
          log-findings: true
          write-step-summary: true
          post-pr-comment: true
          upload-html-artifact: true
          upload-sarif: true
```

For reproducible builds, replace `@main` with a reviewed commit SHA. The Action uses the checkout root for report paths, including projects with a nested `boardproof.toml`.

## Matrix jobs and PR comments

The default artifact name includes the target, resolved variant and a short hash. Set a unique `artifact-name` per job when running the same target and variant across additional matrix dimensions.

For `pull_request` events from forks and for Dependabot PRs, the Action skips commenting so a read-only token can still run verification. The summary shows disabled, skipped and partially evaluated engines alongside the finding counts.

When `post-pr-comment: true` is enabled, each comment embeds a variant-scoped marker:

```html
<!-- boardproof-ci-report:<target>:<variant> -->
```

Subsequent commits update the matching comment in place, and matrix jobs checking different KiCad 10 design variants of the same project maintain separate comments without overwriting each other.

## Inputs & Outputs

See [action.yml](./action.yml) for the full list of inputs (`target`, `config`, `fab`, `silkscreen`, `fab-profile`, `engines`, `variant`, `as-of`, `fail-on`, `version`, `log-findings`, `write-step-summary`, `post-pr-comment`, `upload-sarif`, `upload-html-artifact`, `artifact-name`) and outputs (`status`, `errors`, `warnings`, `waived`, `json-path`, `sarif-path`, `html-path`).

## License

Apache License 2.0.
