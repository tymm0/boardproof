"""Local `boardproof` CLI discovery, SHA-256 verified install, execution, and JSON v1 parsing."""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import platform
import re
import shutil
import ssl
import stat
import subprocess
import tarfile
import tempfile
import urllib.error
import urllib.request
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Mapping, Sequence

from . import ENGINEERING_DISCLAIMER

REPORT_SCHEMA_V1 = "boardproof.report.v1"
DEFAULT_CLI_TIMEOUT_SECONDS = 120.0
MAX_ERROR_OUTPUT_CHARS = 4096

_HEX64_RE = re.compile(r"^[0-9a-fA-F]{64}$")
_VERSION_RE = re.compile(r"(\d+)\.(\d+)\.(\d+)")
_TAG_RE = re.compile(r"^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$")

PLUGIN_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_RELEASE_MANIFEST_PATH = PLUGIN_ROOT / "release_manifest.json"


# ---------------------------------------------------------------------------
# Exceptions
# ---------------------------------------------------------------------------


class BoardProofCliError(RuntimeError):
    """Base error raised by the CLI bridge."""


class BinaryNotFoundError(BoardProofCliError):
    """Raised when no compatible `boardproof` binary is found locally."""


class ChecksumVerificationError(BoardProofCliError):
    """Raised when a downloaded or cached binary fails SHA-256 verification."""


class UnsafeArchiveError(BoardProofCliError):
    """Raised when a release archive contains unsafe traversal or symlink paths."""


class CliExecutionError(BoardProofCliError):
    """Raised when `boardproof check` fails to produce a valid report (exit 2/3/timeout)."""

    def __init__(
        self,
        message: str,
        *,
        exit_code: int | None = None,
        stderr: str = "",
        stdout: str = "",
    ) -> None:
        super().__init__(message)
        self.exit_code = exit_code
        self.stderr = stderr
        self.stdout = stdout


class ReportSchemaError(BoardProofCliError):
    """Raised when CLI output is not valid or compatible `boardproof.report.v1` JSON."""


# ---------------------------------------------------------------------------
# Platform Target & Release Manifest
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class PlatformTarget:
    """Canonical release target triple and executable details."""

    triple: str
    ext: str
    exe: str

    def archive_name(self, version_tag: str) -> str:
        return f"boardproof-{version_tag}-{self.triple}.{self.ext}"


_PLATFORM_TABLE: dict[tuple[str, str], PlatformTarget] = {
    ("linux", "x64"): PlatformTarget("x86_64-unknown-linux-musl", "tar.gz", "boardproof"),
    ("linux", "arm64"): PlatformTarget("aarch64-unknown-linux-musl", "tar.gz", "boardproof"),
    ("macos", "x64"): PlatformTarget("x86_64-apple-darwin", "tar.gz", "boardproof"),
    ("macos", "arm64"): PlatformTarget("aarch64-apple-darwin", "tar.gz", "boardproof"),
    ("windows", "x64"): PlatformTarget("x86_64-pc-windows-msvc", "zip", "boardproof.exe"),
    ("windows", "arm64"): PlatformTarget("aarch64-pc-windows-msvc", "zip", "boardproof.exe"),
}


def resolve_platform_target(
    system: str | None = None,
    machine: str | None = None,
) -> PlatformTarget:
    """Map OS name and CPU architecture to a canonical BoardProof release target."""
    raw_sys = (system if system is not None else platform.system()).strip().lower()
    raw_arch = (machine if machine is not None else platform.machine()).strip().lower()

    if raw_sys in ("linux",):
        norm_os = "linux"
    elif raw_sys in ("darwin", "macos"):
        norm_os = "macos"
    elif raw_sys in ("windows", "win32"):
        norm_os = "windows"
    else:
        raise BoardProofCliError(f"Unsupported operating system: {raw_sys or '(empty)'}")

    if raw_arch in ("x86_64", "amd64", "x64"):
        norm_arch = "x64"
    elif raw_arch in ("arm64", "aarch64"):
        norm_arch = "arm64"
    else:
        raise BoardProofCliError(f"Unsupported CPU architecture: {raw_arch or '(empty)'}")

    target = _PLATFORM_TABLE.get((norm_os, norm_arch))
    if target is None:
        raise BoardProofCliError(f"Unsupported platform combination: {norm_os}/{norm_arch}")
    return target


def load_release_manifest(manifest_path: Path | None = None) -> dict[str, Any]:
    """Load the embedded pinned release manifest."""
    path = manifest_path or DEFAULT_RELEASE_MANIFEST_PATH
    try:
        with path.open("r", encoding="utf-8") as handle:
            data = json.load(handle)
    except (OSError, ValueError) as exc:
        raise BoardProofCliError(f"Cannot read the packaged release manifest: {exc}") from exc
    if not isinstance(data, dict):
        raise BoardProofCliError(f"Malformed release manifest at {path}")
    return data


def resolve_release_version(requested: str, manifest: Mapping[str, Any]) -> str:
    """Resolve an alias such as `v1` to an exact semantic version tag."""
    raw = (requested or "v1").strip()
    aliases = manifest.get("aliases") or {}
    if not isinstance(aliases, Mapping):
        raise BoardProofCliError("Invalid release aliases in the packaged manifest.")
    resolved = str(aliases.get(raw, raw)).strip()
    if not _TAG_RE.match(resolved):
        raise BoardProofCliError(
            f"Invalid BoardProof release version '{requested}' (resolved '{resolved}')."
        )
    return resolved


# ---------------------------------------------------------------------------
# Settings & KiCad Directory Resolution
# ---------------------------------------------------------------------------


def get_kicad_config_home(env: Mapping[str, str] | None = None) -> Path:
    """Resolve `${KICAD_CONFIG_HOME}` with standard OS fallbacks."""
    e = env if env is not None else os.environ
    explicit = e.get("KICAD_CONFIG_HOME", "").strip()
    if explicit:
        return Path(explicit).expanduser()
    sys_name = platform.system().lower()
    if sys_name == "windows":
        appdata = e.get("APPDATA", "").strip()
        if appdata:
            return Path(appdata) / "kicad"
    elif sys_name == "darwin":
        return Path.home() / "Library" / "Preferences" / "kicad"
    xdg = e.get("XDG_CONFIG_HOME", "").strip()
    if xdg:
        return Path(xdg) / "kicad"
    return Path.home() / ".config" / "kicad"


def get_kicad_cache_home(env: Mapping[str, str] | None = None) -> Path:
    """Resolve `${KICAD_CACHE_HOME}` with standard OS fallbacks."""
    e = env if env is not None else os.environ
    explicit = e.get("KICAD_CACHE_HOME", "").strip()
    if explicit:
        return Path(explicit).expanduser()
    sys_name = platform.system().lower()
    if sys_name == "windows":
        local = e.get("LOCALAPPDATA", "").strip()
        if local:
            return Path(local) / "kicad"
    elif sys_name == "darwin":
        return Path.home() / "Library" / "Caches" / "kicad"
    xdg = e.get("XDG_CACHE_HOME", "").strip()
    if xdg:
        return Path(xdg) / "kicad"
    return Path.home() / ".cache" / "kicad"


def get_settings_path(env: Mapping[str, str] | None = None) -> Path:
    return get_kicad_config_home(env) / "boardproof" / "settings.json"


def get_managed_binary_path(
    env: Mapping[str, str] | None = None,
    *,
    exe_name: str | None = None,
) -> Path:
    name = exe_name or ("boardproof.exe" if platform.system().lower() == "windows" else "boardproof")
    return get_kicad_cache_home(env) / "boardproof" / "bin" / name


@dataclass
class PluginSettings:
    """Persistent user preferences stored under `${KICAD_CONFIG_HOME}/boardproof/settings.json`."""

    binary_path: str = ""
    fab_profile: str = ""

    @classmethod
    def load(cls, env: Mapping[str, str] | None = None) -> PluginSettings:
        path = get_settings_path(env)
        if not path.is_file():
            return cls()
        try:
            with path.open("r", encoding="utf-8") as handle:
                raw = json.load(handle)
        except (OSError, json.JSONDecodeError):
            return cls()
        if not isinstance(raw, dict):
            return cls()
        return cls(
            binary_path=str(raw.get("binary_path", "") or "").strip(),
            fab_profile=str(raw.get("fab_profile", "") or "").strip(),
        )

    def save(self, env: Mapping[str, str] | None = None) -> Path:
        path = get_settings_path(env)
        path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "binary_path": self.binary_path,
            "fab_profile": self.fab_profile,
        }
        tmp = path.with_suffix(".json.tmp")
        with tmp.open("w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2, sort_keys=True)
            handle.write("\n")
        tmp.replace(path)
        return path


# ---------------------------------------------------------------------------
# SHA-256 Verification & Safe Extraction
# ---------------------------------------------------------------------------


def compute_file_sha256(file_path: Path) -> str:
    """Compute lowercase hexadecimal SHA-256 digest of a file."""
    digest = hashlib.sha256()
    with file_path.open("rb") as handle:
        while True:
            chunk = handle.read(65536)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def verify_file_sha256(file_path: Path, expected_hex: str, label: str = "") -> str:
    """Verify a file's SHA-256 digest using constant-time comparison."""
    norm = (expected_hex or "").strip().lower()
    display = label or str(file_path)
    if not _HEX64_RE.match(norm):
        raise ChecksumVerificationError(
            f"Invalid expected SHA-256 digest for {display}: {expected_hex!r}"
        )
    actual = compute_file_sha256(file_path)
    if not hmac.compare_digest(actual, norm):
        raise ChecksumVerificationError(
            f"SHA-256 checksum mismatch for {display}: expected {norm}, got {actual}"
        )
    return actual


def _validate_archive_member_path(member_name: str, dest_dir: Path) -> Path:
    normalized = member_name.replace("\\", "/")
    if not normalized or normalized.startswith("/"):
        raise UnsafeArchiveError(f"Unsafe absolute archive path rejected: {member_name!r}")
    parts = [p for p in normalized.split("/") if p not in ("", ".")]
    if any(p == ".." for p in parts):
        raise UnsafeArchiveError(f"Unsafe traversal archive path rejected: {member_name!r}")
    if parts and ":" in parts[0]:
        raise UnsafeArchiveError(f"Unsafe drive-prefixed archive path rejected: {member_name!r}")
    dest_resolved = dest_dir.resolve()
    target = (dest_resolved / Path(*parts)).resolve() if parts else dest_resolved
    try:
        target.relative_to(dest_resolved)
    except ValueError as exc:
        raise UnsafeArchiveError(
            f"Archive entry escapes destination directory: {member_name!r}"
        ) from exc
    return target


def extract_archive_safely(archive_path: Path, dest_dir: Path, ext: str) -> None:
    """Extract `.tar.gz` or `.zip` after verifying every entry against traversal attacks."""
    dest_dir.mkdir(parents=True, exist_ok=True)
    if ext == "zip":
        with zipfile.ZipFile(archive_path, "r") as zf:
            for info in zf.infolist():
                # Reject symlinks embedded in zip files.
                unix_mode = info.external_attr >> 16
                if stat.S_ISLNK(unix_mode):
                    raise UnsafeArchiveError(f"Unsafe symlink entry in zip: {info.filename!r}")
                target = _validate_archive_member_path(info.filename, dest_dir)
                if info.is_dir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with zf.open(info, "r") as src, target.open("wb") as dst:
                        shutil.copyfileobj(src, dst)
        return

    if ext == "tar.gz":
        with tarfile.open(archive_path, "r:gz") as tf:
            members = tf.getmembers()
            for member in members:
                if member.issym() or member.islnk():
                    raise UnsafeArchiveError(f"Unsafe link entry in tarball: {member.name!r}")
                if not (member.isfile() or member.isdir()):
                    raise UnsafeArchiveError(f"Unsupported archive entry type: {member.name!r}")
                target = _validate_archive_member_path(member.name, dest_dir)
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                else:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    src = tf.extractfile(member)
                    if src is None:
                        raise UnsafeArchiveError(f"Unable to read tar entry: {member.name!r}")
                    with src, target.open("wb") as dst:
                        shutil.copyfileobj(src, dst)
        return

    raise BoardProofCliError(f"Unsupported archive extension: {ext!r}")


def _find_binary_recursive(root: Path, exe_name: str) -> Path | None:
    for entry in sorted(root.rglob(exe_name)):
        if entry.is_file() and entry.name == exe_name:
            return entry
    return None


# ---------------------------------------------------------------------------
# Binary Discovery & Explicit-Consent Verified Download
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class DiscoveredBinary:
    """Resolved local `boardproof` CLI executable and its provenance."""

    path: Path
    source: str  # "env" | "settings" | "managed_cache" | "path" | "homebrew"
    version_text: str = ""
    version_tuple: tuple[int, int, int] | None = None


def parse_version_tuple(version_output: str) -> tuple[int, int, int] | None:
    match = _VERSION_RE.search(version_output or "")
    if not match:
        return None
    return (int(match.group(1)), int(match.group(2)), int(match.group(3)))


def probe_binary_version(
    binary_path: Path,
    *,
    timeout: float = 10.0,
) -> tuple[str, tuple[int, int, int] | None]:
    """Run `boardproof --version` safely without a shell to verify executability."""
    try:
        proc = subprocess.run(
            [str(binary_path), "--version"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise BoardProofCliError(f"Unable to execute '{binary_path}': {exc}") from exc

    text = (proc.stdout or proc.stderr or "").strip()
    if proc.returncode != 0:
        raise BoardProofCliError(
            f"Binary '{binary_path}' exited with code {proc.returncode} on --version: {text}"
        )
    return text, parse_version_tuple(text)


def is_compatible_version(
    version_tuple: tuple[int, int, int] | None,
    expected_minor: tuple[int, int] | None = None,
) -> bool:
    """Return True when a parsed CLI version satisfies compatibility expectations."""
    if version_tuple is None:
        return False
    if expected_minor is not None:
        return (version_tuple[0], version_tuple[1]) == expected_minor
    # Accept both pre-1.0 development releases (0.1.x+) and 1.x releases.
    return version_tuple >= (0, 1, 0) and version_tuple[0] <= 1


@dataclass(frozen=True)
class PinnedRelease:
    version: str
    archive_sha256: str
    binary_sha256: str


def pinned_release(
    manifest: Mapping[str, Any], target: PlatformTarget, version: str = "v1"
) -> PinnedRelease:
    if not manifest.get("releases"):
        raise ChecksumVerificationError(
            "No pinned SHA-256 digest is available. Browse to a local BoardProof executable."
        )
    tag = resolve_release_version(version, manifest)
    pins = manifest["releases"]
    for key in (tag, target.triple):
        pins = pins.get(key) if isinstance(pins, Mapping) else None
    if not isinstance(pins, Mapping):
        pins = {}
    archive = pins.get("sha256")
    binary = pins.get("binary_sha256")
    if not all(isinstance(v, str) and _HEX64_RE.fullmatch(v) for v in (archive, binary)):
        raise ChecksumVerificationError(
            f"No pinned SHA-256 digest for the archive and executable of {tag} "
            f"({target.triple}). Browse to a local BoardProof executable."
        )
    return PinnedRelease(tag, archive, binary)


def download_available() -> bool:
    try:
        pinned_release(load_release_manifest(), resolve_platform_target())
    except (BoardProofCliError, OSError, ValueError):
        return False
    return True


def verify_managed_binary(path: Path, env: Mapping[str, str] | None = None) -> None:
    """Recheck the managed executable against the plugin pin before each launch."""
    if path.resolve() == get_managed_binary_path(env).resolve():
        release = pinned_release(load_release_manifest(), resolve_platform_target())
        verify_file_sha256(path, release.binary_sha256)


def _homebrew_candidates() -> tuple[Path, ...]:
    if platform.system() != "Darwin":
        return ()
    arm = Path("/opt/homebrew/bin/boardproof")
    intel = Path("/usr/local/bin/boardproof")
    return (arm, intel) if platform.machine().lower() in ("arm64", "aarch64") else (intel, arm)


def discover_binary(
    *,
    env: Mapping[str, str] | None = None,
    settings: PluginSettings | None = None,
    which_fn: Callable[[str], str | None] = shutil.which,
    probe_fn: Callable[[Path], tuple[str, tuple[int, int, int] | None]] | None = None,
    expected_managed_minor: tuple[int, int] | None = None,
) -> DiscoveredBinary | None:
    """Locate the local `boardproof` CLI binary in deterministic spec priority order.

    Priority:
      1. `BOARDPROOF_BIN` environment variable.
      2. Explicit `binary_path` saved in `${KICAD_CONFIG_HOME}/boardproof/settings.json`.
      3. Managed cached binary in `${KICAD_CACHE_HOME}/boardproof/bin/boardproof[.exe]`
         (verified against the packaged manifest before the version probe).
      4. System `PATH` lookup (`shutil.which("boardproof")`).
      5. macOS Homebrew prefixes, native architecture first.

    Never triggers any network access.
    """
    e = env if env is not None else os.environ
    cfg = settings if settings is not None else PluginSettings.load(e)
    probe = probe_fn or probe_binary_version

    # 1. Explicit BOARDPROOF_BIN env override
    env_bin = e.get("BOARDPROOF_BIN", "").strip()
    if env_bin:
        candidate = Path(env_bin).expanduser()
        if candidate.is_file():
            verify_managed_binary(candidate, e)
            v_text, v_tuple = probe(candidate)
            return DiscoveredBinary(candidate.resolve(), "env", v_text, v_tuple)

    # 2. Explicit user settings path
    if cfg.binary_path:
        candidate = Path(cfg.binary_path).expanduser()
        if candidate.is_file():
            verify_managed_binary(candidate, e)
            v_text, v_tuple = probe(candidate)
            return DiscoveredBinary(candidate.resolve(), "settings", v_text, v_tuple)

    # 3. Managed cached binary
    managed = get_managed_binary_path(e)
    if managed.is_file():
        verify_managed_binary(managed, e)
        v_text, v_tuple = probe(managed)
        if is_compatible_version(v_tuple, expected_managed_minor):
            return DiscoveredBinary(managed.resolve(), "managed_cache", v_text, v_tuple)

    # Finder may omit Homebrew from PATH. Skip stale automatic discoveries,
    # but never treat a managed checksum failure as a recoverable probe error.
    found = which_fn("boardproof")
    candidates = [(Path(found), "path")] if found else []
    candidates.extend((path, "homebrew") for path in _homebrew_candidates()
                      if os.access(path, os.X_OK))
    seen: set[Path] = set()
    for candidate, source in candidates:
        if not candidate.is_file() or candidate.resolve() in seen:
            continue
        seen.add(candidate.resolve())
        verify_managed_binary(candidate, e)
        try:
            v_text, v_tuple = probe(candidate)
        except BoardProofCliError:
            continue
        if is_compatible_version(v_tuple):
            return DiscoveredBinary(candidate.resolve(), source, v_text, v_tuple)

    return None


class _HttpsOnlyRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not newurl.lower().startswith("https://"):
            raise BoardProofCliError("Refusing a redirect to a non-HTTPS download.")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _download_context() -> ssl.SSLContext:
    """Keep system trust and add Mozilla roots for KiCad's bundled macOS Python."""
    try:
        context = ssl.create_default_context()
        if platform.system() == "Darwin":
            import certifi

            context.load_verify_locations(cafile=certifi.where())
        return context
    except (ImportError, OSError) as exc:
        raise BoardProofCliError(f"Cannot load HTTPS trust roots: {exc}") from exc


def _download_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(
        urllib.request.HTTPSHandler(context=_download_context()), _HttpsOnlyRedirects()
    )


def _default_fetch_bytes(url: str, timeout: float = 60.0) -> bytes:
    if not url.startswith("https://"):
        raise BoardProofCliError(f"Refusing non-HTTPS download URL: {url}")
    req = urllib.request.Request(
        url,
        headers={"User-Agent": "boardproof-kicad-ipc-plugin/1.0"},
    )
    try:
        with _download_opener().open(req, timeout=timeout) as resp:
            return resp.read()
    except urllib.error.URLError as exc:
        raise BoardProofCliError(f"Failed to download {url}: {exc}") from exc


def download_and_install_binary(
    *,
    version: str = "v1",
    env: Mapping[str, str] | None = None,
    manifest: Mapping[str, Any] | None = None,
    manifest_path: Path | None = None,
    system: str | None = None,
    machine: str | None = None,
    fetch_fn: Callable[[str], bytes] | None = None,
    base_url_override: str | None = None,
) -> Path:
    """Download and install the official Apache-2.0 CLI release binary after user consent.

    Strictly verifies the downloaded archive against the pinned SHA-256 hash
    embedded in `release_manifest.json` BEFORE extracting or placing the binary.
    """
    loaded_manifest = manifest if manifest is not None else load_release_manifest(manifest_path)
    target = resolve_platform_target(system=system, machine=machine)
    release = pinned_release(loaded_manifest, target, version)
    resolved_version = release.version

    repo = str(loaded_manifest.get("default_repository") or "tymm0/boardproof").strip()
    base_url = (
        base_url_override
        or f"https://github.com/{repo}/releases/download/{resolved_version}"
    ).rstrip("/")
    asset_name = target.archive_name(resolved_version)
    archive_url = f"{base_url}/{asset_name}"

    fetcher = fetch_fn or _default_fetch_bytes
    archive_bytes = fetcher(archive_url)

    managed_path = get_managed_binary_path(env, exe_name=target.exe)
    with tempfile.TemporaryDirectory(prefix="boardproof-install-") as tmp_str:
        tmp_dir = Path(tmp_str)
        archive_path = tmp_dir / asset_name
        archive_path.write_bytes(archive_bytes)

        # Verify archive SHA-256 strictly against the embedded pinned digest BEFORE extraction!
        verify_file_sha256(archive_path, release.archive_sha256, asset_name)

        extract_dir = tmp_dir / "extracted"
        extract_archive_safely(archive_path, extract_dir, target.ext)

        extracted_bin = _find_binary_recursive(extract_dir, target.exe)
        if extracted_bin is None:
            raise BoardProofCliError(
                f"Expected executable '{target.exe}' not found inside {asset_name}"
            )

        managed_path.parent.mkdir(parents=True, exist_ok=True)
        # Stage on the cache volume so a failed or concurrent install cannot publish partial bytes.
        with tempfile.TemporaryDirectory(dir=managed_path.parent) as stage:
            staging = Path(stage) / target.exe
            shutil.copyfile(extracted_bin, staging)
            verify_file_sha256(staging, release.binary_sha256)
            if target.ext != "zip":
                staging.chmod(0o755)
            staging.replace(managed_path)

    return managed_path


# ---------------------------------------------------------------------------
# Typed `boardproof.report.v1` Data Model
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class LocationInfo:
    file: str
    line: int | None
    scope: str
    x_mm: float | None
    y_mm: float | None


@dataclass(frozen=True)
class RelatedLocationInfo:
    label: str
    location: LocationInfo


@dataclass(frozen=True)
class WaiverInfo:
    source: str
    reason: str
    author: str | None = None
    expires: str | None = None


@dataclass(frozen=True)
class DiagnosticItem:
    fingerprint: str
    rule_id: str
    subtype: str
    engine: str
    severity: str
    confidence: str
    title: str
    message: str
    remediation: str
    location: LocationInfo
    related_locations: tuple[RelatedLocationInfo, ...] = ()
    overlay_geometry: tuple[dict[str, Any], ...] = ()
    kicad_uuids: tuple[str, ...] = ()
    metrics: Mapping[str, Any] = field(default_factory=dict)
    refs: tuple[str, ...] = ()
    nets: tuple[str, ...] = ()
    waiver: WaiverInfo | None = None

    @property
    def is_waived(self) -> bool:
        return self.waiver is not None

    @property
    def is_schematic_only(self) -> bool:
        lower_file = self.location.file.lower()
        if lower_file.endswith(".kicad_sch"):
            return (
                not self.kicad_uuids
                and self.location.x_mm is None
                and self.location.y_mm is None
            )
        return False

    def location_display(self) -> str:
        scope = self.location.scope or "-"
        if self.location.x_mm is not None and self.location.y_mm is not None:
            return f"{scope} @ ({self.location.x_mm:.2f}, {self.location.y_mm:.2f}) mm"
        if self.location.line is not None:
            return f"{scope} (line {self.location.line})"
        return scope


@dataclass(frozen=True)
class ProjectInfo:
    entry: str
    kicad_version_detected: str
    variant: str
    copper_layers: int
    fab_profiles: tuple[str, ...]
    stackup_inferred: bool
    unfilled_zones: tuple[str, ...]
    stale_zones: tuple[str, ...]
    zone_fills_cached_unverified: bool
    fab: str | None = None
    silkscreen: str | None = None
    fab_note: str | None = None
    return_path_skip_reason: str | None = None
    engine_coverage: Mapping[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class EngineCountInfo:
    errors: int = 0
    warnings: int = 0
    info: int = 0


@dataclass(frozen=True)
class SummaryInfo:
    status: str
    errors: int
    warnings: int
    info: int
    waived: int
    by_engine: Mapping[str, EngineCountInfo]


@dataclass(frozen=True)
class BoardProofReport:
    schema: str
    tool_name: str
    tool_version: str
    project: ProjectInfo
    summary: SummaryInfo
    diagnostics: tuple[DiagnosticItem, ...]
    waived_diagnostics: tuple[DiagnosticItem, ...]
    disclaimer: str

    @property
    def all_diagnostics(self) -> tuple[DiagnosticItem, ...]:
        return self.diagnostics + self.waived_diagnostics


def _parse_location(raw: Any) -> LocationInfo:
    if not isinstance(raw, Mapping):
        return LocationInfo(file="", line=None, scope="", x_mm=None, y_mm=None)
    line = raw.get("line")
    x_mm = raw.get("x_mm")
    y_mm = raw.get("y_mm")
    return LocationInfo(
        file=str(raw.get("file") or ""),
        line=int(line) if isinstance(line, int) else None,
        scope=str(raw.get("scope") or ""),
        x_mm=float(x_mm) if isinstance(x_mm, (int, float)) else None,
        y_mm=float(y_mm) if isinstance(y_mm, (int, float)) else None,
    )


def _parse_waiver(raw: Any) -> WaiverInfo | None:
    if not isinstance(raw, Mapping):
        return None
    return WaiverInfo(
        source=str(raw.get("source") or "config_file"),
        reason=str(raw.get("reason") or ""),
        author=str(raw["author"]) if raw.get("author") is not None else None,
        expires=str(raw["expires"]) if raw.get("expires") is not None else None,
    )


def _parse_diagnostic(raw: Any) -> DiagnosticItem:
    if not isinstance(raw, Mapping):
        raise ReportSchemaError("Diagnostic entry must be a JSON object.")
    related: list[RelatedLocationInfo] = []
    for item in raw.get("related_locations") or ():
        if isinstance(item, Mapping):
            related.append(
                RelatedLocationInfo(
                    label=str(item.get("label") or ""),
                    location=_parse_location(item.get("location")),
                )
            )
    overlays = tuple(
        dict(p) for p in (raw.get("overlay_geometry") or ()) if isinstance(p, Mapping)
    )
    metrics_raw = raw.get("metrics")
    metrics = dict(metrics_raw) if isinstance(metrics_raw, Mapping) else {}
    return DiagnosticItem(
        fingerprint=str(raw.get("fingerprint") or ""),
        rule_id=str(raw.get("rule_id") or ""),
        subtype=str(raw.get("subtype") or ""),
        engine=str(raw.get("engine") or "").lower(),
        severity=str(raw.get("severity") or "info").lower(),
        confidence=str(raw.get("confidence") or ""),
        title=str(raw.get("title") or ""),
        message=str(raw.get("message") or ""),
        remediation=str(raw.get("remediation") or ""),
        location=_parse_location(raw.get("location")),
        related_locations=tuple(related),
        overlay_geometry=overlays,
        kicad_uuids=tuple(str(u) for u in (raw.get("kicad_uuids") or ()) if u),
        metrics=metrics,
        refs=tuple(str(r) for r in (raw.get("refs") or ()) if r),
        nets=tuple(str(n) for n in (raw.get("nets") or ()) if n),
        waiver=_parse_waiver(raw.get("waiver")),
    )


def parse_report_v1(raw_json: str) -> BoardProofReport:
    """Parse and validate a `boardproof.report.v1` JSON string.

    Unknown additive fields are tolerated for forward compatibility within v1.
    """
    try:
        data = json.loads(raw_json)
    except json.JSONDecodeError as exc:
        raise ReportSchemaError(f"Malformed JSON output from boardproof CLI: {exc}") from exc

    if not isinstance(data, Mapping):
        raise ReportSchemaError("BoardProof report root must be a JSON object.")

    schema = str(data.get("schema") or "")
    if schema != REPORT_SCHEMA_V1:
        raise ReportSchemaError(
            f"Unsupported BoardProof report schema {schema!r}; expected {REPORT_SCHEMA_V1!r}. "
            "Please update the BoardProof KiCad plugin or CLI binary."
        )

    tool = data.get("tool") if isinstance(data.get("tool"), Mapping) else {}
    proj = data.get("project") if isinstance(data.get("project"), Mapping) else {}
    summ = data.get("summary") if isinstance(data.get("summary"), Mapping) else {}

    by_engine_raw = summ.get("by_engine") if isinstance(summ.get("by_engine"), Mapping) else {}
    by_engine: dict[str, EngineCountInfo] = {}
    for eng, counts in by_engine_raw.items():
        if isinstance(counts, Mapping):
            by_engine[str(eng).lower()] = EngineCountInfo(
                errors=int(counts.get("errors") or 0),
                warnings=int(counts.get("warnings") or 0),
                info=int(counts.get("info") or 0),
            )

    diagnostics_raw = data.get("diagnostics")
    waived_raw = data.get("waived_diagnostics")
    if not isinstance(diagnostics_raw, list) or not isinstance(waived_raw, list):
        raise ReportSchemaError("Report must contain `diagnostics` and `waived_diagnostics` arrays.")

    return BoardProofReport(
        schema=schema,
        tool_name=str(tool.get("name") or "boardproof"),
        tool_version=str(tool.get("version") or "unknown"),
        project=ProjectInfo(
            entry=str(proj.get("entry") or ""),
            kicad_version_detected=str(proj.get("kicad_version_detected") or "unknown"),
            variant=str(proj.get("variant") or "default"),
            copper_layers=int(proj.get("copper_layers") or 0),
            fab_profiles=tuple(str(p) for p in (proj.get("fab_profiles") or ())),
            stackup_inferred=bool(proj.get("stackup_inferred", False)),
            unfilled_zones=tuple(str(z) for z in (proj.get("unfilled_zones") or ())),
            stale_zones=tuple(str(z) for z in (proj.get("stale_zones") or ())),
            zone_fills_cached_unverified=bool(proj.get("zone_fills_cached_unverified", False)),
            fab=str(proj["fab"]) if proj.get("fab") is not None else None,
            silkscreen=str(proj["silkscreen"]) if proj.get("silkscreen") is not None else None,
            fab_note=str(proj["fab_note"]) if proj.get("fab_note") is not None else None,
            engine_coverage=dict(proj.get("engine_coverage") or {}),
            return_path_skip_reason=(
                str(proj["return_path_skip_reason"])
                if proj.get("return_path_skip_reason") is not None
                else None
            ),
        ),
        summary=SummaryInfo(
            status=str(summ.get("status") or "pass").lower(),
            errors=int(summ.get("errors") or 0),
            warnings=int(summ.get("warnings") or 0),
            info=int(summ.get("info") or 0),
            waived=int(summ.get("waived") or len(waived_raw)),
            by_engine=by_engine,
        ),
        diagnostics=tuple(_parse_diagnostic(d) for d in diagnostics_raw),
        waived_diagnostics=tuple(_parse_diagnostic(d) for d in waived_raw),
        disclaimer=str(data.get("disclaimer") or ENGINEERING_DISCLAIMER),
    )


# ---------------------------------------------------------------------------
# Temporary HTML Report Lifecycle & Subprocess Execution
# ---------------------------------------------------------------------------


class TempReportSession:
    """User-private temporary directory holding the generated offline HTML/SVG report."""

    def __init__(self, prefix: str = "boardproof-kicad-") -> None:
        self._dir = Path(tempfile.mkdtemp(prefix=prefix))
        if os.name != "nt":
            try:
                self._dir.chmod(0o700)
            except OSError:
                pass
        self._closed = False

    @property
    def directory(self) -> Path:
        return self._dir

    @property
    def html_path(self) -> Path:
        return self._dir / "report.html"

    def cleanup(self) -> None:
        if not self._closed:
            self._closed = True
            shutil.rmtree(self._dir, ignore_errors=True)

    def __enter__(self) -> TempReportSession:
        return self

    def __exit__(self, *_exc: object) -> None:
        self.cleanup()


@dataclass(frozen=True)
class CheckExecutionResult:
    """Outcome of executing `boardproof check` locally."""

    report: BoardProofReport
    exit_code: int
    html_report_path: Path | None
    command: tuple[str, ...]


def build_check_command(
    binary_path: Path,
    board_path: Path,
    *,
    html_out: Path | None = None,
    fab_profile: str | None = None,
    fab: str | None = None,
    silkscreen: str | None = None,
    config_path: Path | None = None,
    variant: str | None = None,
    engines: Sequence[str] | None = None,
) -> list[str]:
    """Construct an exact argument list (never via shell) for `boardproof check`."""
    cmd = [str(binary_path), "check", str(board_path), "--format", "json"]
    if html_out is not None:
        cmd.extend(["--html-out", str(html_out)])
    if fab_profile:
        cmd.extend(["--fab-profile", fab_profile])
    elif fab:
        cmd.extend(["--fab", fab])
    if silkscreen:
        cmd.extend(["--silkscreen", silkscreen])
    if config_path is not None:
        cmd.extend(["--config", str(config_path)])
    if variant:
        cmd.extend(["--variant", variant])
    if engines:
        cmd.extend(["--engines", ",".join(engines)])
    return cmd


def _truncate_text(text: str, limit: int = MAX_ERROR_OUTPUT_CHARS) -> str:
    stripped = (text or "").strip()
    if len(stripped) <= limit:
        return stripped
    return stripped[:limit] + "\n... (truncated)"


def run_boardproof_check(
    binary_path: Path,
    board_path: Path,
    *,
    html_out: Path | None = None,
    fab_profile: str | None = None,
    fab: str | None = None,
    silkscreen: str | None = None,
    config_path: Path | None = None,
    variant: str | None = None,
    engines: Sequence[str] | None = None,
    timeout: float = DEFAULT_CLI_TIMEOUT_SECONDS,
    run_fn: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
) -> CheckExecutionResult:
    """Execute `boardproof check` safely and parse the resulting `boardproof.report.v1` JSON.

    Exit code contract:
      - `0`: verification passed -> parse JSON report.
      - `1`: verification completed with failing diagnostics -> parse JSON report.
      - `2`: invalid CLI usage or `boardproof.toml` configuration error -> raise CliExecutionError.
      - `3`: I/O error, parse error, or unsupported legacy KiCad format -> raise CliExecutionError.
    """
    verify_managed_binary(binary_path)
    cmd = build_check_command(
        binary_path,
        board_path,
        html_out=html_out,
        fab_profile=fab_profile,
        fab=fab,
        silkscreen=silkscreen,
        config_path=config_path,
        variant=variant,
        engines=engines,
    )

    try:
        proc = run_fn(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise CliExecutionError(
            f"BoardProof check timed out after {timeout:.0f}s.",
            exit_code=None,
            stderr=_truncate_text(str(exc.stderr or "")),
            stdout=_truncate_text(str(exc.stdout or "")),
        ) from exc
    except OSError as exc:
        raise CliExecutionError(
            f"Failed to launch BoardProof binary '{binary_path}': {exc}",
            exit_code=None,
        ) from exc

    if proc.returncode in (0, 1):
        report = parse_report_v1(proc.stdout)
        resolved_html = html_out if (html_out is not None and html_out.is_file()) else None
        return CheckExecutionResult(
            report=report,
            exit_code=proc.returncode,
            html_report_path=resolved_html,
            command=tuple(cmd),
        )

    err_detail = _truncate_text(proc.stderr or proc.stdout)
    if proc.returncode == 2:
        raise CliExecutionError(
            f"BoardProof configuration or usage error (exit 2): {err_detail or 'check boardproof.toml'}",
            exit_code=2,
            stderr=err_detail,
        )
    if proc.returncode == 3:
        raise CliExecutionError(
            f"BoardProof failed to read or parse KiCad design files (exit 3): {err_detail or 'check file paths'}",
            exit_code=3,
            stderr=err_detail,
        )
    raise CliExecutionError(
        f"BoardProof exited unexpectedly with code {proc.returncode}: {err_detail}",
        exit_code=proc.returncode,
        stderr=err_detail,
    )
