"""Resolve release intent before building, and verify it again before publishing."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], text=True).strip()


def resolve(env, cargo_version: str, pcm_version: str) -> dict[str, str]:
    event, ref = env["GITHUB_EVENT_NAME"], env["GITHUB_REF"]
    if event == "push" and ref.startswith("refs/tags/"):
        tag = ref.removeprefix("refs/tags/")
        publish = True
    elif event == "push" and ref.startswith("refs/heads/codex/release-dry-run/"):
        tag = f"v{cargo_version}"
        publish = False
    elif event == "workflow_dispatch":
        tag = env["INPUT_VERSION"]
        publish = env["INPUT_PUBLISH"] == "true"
    else:
        raise ValueError("Unexpected release event or ref")

    match = re.fullmatch(r"v([0-9]+\.[0-9]+\.[0-9]+)(-[0-9A-Za-z.-]+)?", tag)
    if not match:
        raise ValueError("Expected vX.Y.Z or vX.Y.Z-pre")
    if publish:
        if ref != f"refs/tags/{tag}":
            raise ValueError("Select the matching existing tag for publication")
        head = git("rev-parse", "HEAD")
        if head != env["GITHUB_SHA"] or head != git("rev-parse", "--verify", f"{ref}^{{commit}}"):
            raise ValueError("Tag, workflow SHA and checkout must identify the same commit")
        if cargo_version != tag[1:] or pcm_version != match[1]:
            raise ValueError("Tag must match the Cargo version and PCM base version")

    sign = publish or (event == "workflow_dispatch" and env["INPUT_REQUIRE_SIGNING"] == "true")
    return {
        "tag": tag,
        "pcm_version": "" if match[2] else match[1],
        "should_publish": str(publish).lower(),
        "require_signing": str(sign).lower(),
    }


def check_notarization(result: dict) -> None:
    print(f"Apple submission {result.get('id')}: {result.get('status')}", flush=True)
    if not result.get("id") or result.get("status") != "Accepted":
        raise ValueError("Apple notarization was not accepted")


def release_notes(tag: str, pcm_version: str, repository: str) -> str:
    pcm = (
        f"- **KiCad 9/10 PCM plugin** — `org.boardproof.kicad-ipc-{pcm_version}.zip` "
        "and `pcm-submission-metadata.json`\n" if pcm_version else ""
    )
    return f"""## BoardProof {tag}

Local KiCad 8, 9 and 10 PCB and schematic verification.

### Included assets

- **CLI binaries (6 targets, stripped `< 12 MiB`)** for x86_64 and ARM64 on Linux (static musl), macOS and Windows.
{pcm}- **Checksums and pinned manifest** — `SHA256SUMS.txt` and `boardproof-{tag}-manifest.json`

### Verify a download (Linux x86_64 example)

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
gh attestation verify boardproof-{tag}-x86_64-unknown-linux-musl.tar.gz --repo {repository}
gh attestation verify SHA256SUMS.txt --repo {repository}
```

### Update Action and plugin pins

```bash
python3 scripts/release/assemble_manifest.py sync --from-manifest boardproof-{tag}-manifest.json
```
"""


def main() -> None:
    if sys.argv[1:] == ["notes"]:
        print(release_notes(os.environ["TAG"], os.environ["PCM_VER"], os.environ["GITHUB_REPOSITORY"]))
        return
    if sys.argv[1:] == ["notarization"]:
        check_notarization(json.load(sys.stdin))
        return

    import tomllib

    cargo = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    pcm = json.loads(Path("plugins/kicad-ipc/metadata.json").read_text(encoding="utf-8"))
    values = resolve(os.environ, cargo["workspace"]["package"]["version"], pcm["versions"][0]["version"])
    values["git_sha"] = git("rev-parse", "--short=7", "HEAD")
    values["source_date_epoch"] = git("log", "-1", "--format=%ct")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        for key, value in values.items():
            print(f"{key}={value}", file=output)


if __name__ == "__main__":
    main()
