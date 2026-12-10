# BoardProof GitHub Action

Local-first, deterministic KiCad 8/9/10 PCB & schematic verification directly on your GitHub Actions runner (`ubuntu-latest`, `macos-latest`, `windows-latest`).

## Security & Privacy Model

- **100% Runner-Local Execution:** Downloads a SHA-256-verified prebuilt `boardproof` binary into `RUNNER_TOOL_CACHE` and verifies your KiCad project completely offline on the runner. No design files are ever sent to any external service.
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
      - uses: actions/checkout@v4
      - uses: tymm0/boardproof/action@v1
        with:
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

## Multi-Variant PR Comments

When `post-pr-comment: true` is enabled, each comment embeds a variant-scoped marker:

```html
<!-- boardproof-ci-report:<target>:<variant> -->
```

Subsequent commits update the matching comment in place, and matrix jobs checking different KiCad 10 design variants of the same project maintain separate comments without overwriting each other.

## Inputs & Outputs

See [action.yml](./action.yml) for the full list of inputs (`target`, `config`, `fab`, `silkscreen`, `fab-profile`, `engines`, `variant`, `as-of`, `fail-on`, `version`, `log-findings`, `write-step-summary`, `post-pr-comment`, `upload-sarif`, `upload-html-artifact`, `artifact-name`) and outputs (`status`, `errors`, `warnings`, `waived`, `json-path`, `sarif-path`, `html-path`).

## License

Apache License 2.0.
