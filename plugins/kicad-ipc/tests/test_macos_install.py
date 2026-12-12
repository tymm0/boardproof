"""Offline checks for Finder launches and the KiCad HTTPS client."""

import ssl
import urllib.request
from pathlib import Path

import certifi
import pytest

from boardproof_kicad import cli_bridge as cli


@pytest.mark.parametrize("machine", ["arm64", "x86_64"])
def test_homebrew_order_and_restricted_path(machine, tmp_path, monkeypatch):
    monkeypatch.setattr(cli.platform, "system", lambda: "Darwin")
    monkeypatch.setattr(cli.platform, "machine", lambda: machine)
    paths = (Path("/opt/homebrew/bin/boardproof"), Path("/usr/local/bin/boardproof"))
    assert cli._homebrew_candidates() == (paths if machine == "arm64" else paths[::-1])

    native, other = tmp_path / "native", tmp_path / "other"
    for path in (native, other):
        path.touch(mode=0o755)
    monkeypatch.setattr(cli, "_homebrew_candidates", lambda: (native, other))
    env = {"KICAD_CACHE_HOME": str(tmp_path)}
    kwargs = dict(env=env, settings=cli.PluginSettings(), which_fn=lambda _: None,
                  probe_fn=lambda _: ("1.0.0", (1, 0, 0)))
    assert cli.discover_binary(**kwargs).path == native.resolve()
    assert cli.discover_binary(**{**kwargs, "which_fn": lambda _: str(other)}).source == "path"
    native.unlink()
    found = cli.discover_binary(**kwargs)
    assert found.source == "homebrew" and found.path == other.resolve()


@pytest.mark.parametrize("bad_version", ["broken", "unknown", "2.0.0"])
def test_automatic_discovery_recovers_from_bad_install(tmp_path, monkeypatch, bad_version):
    bad, good = tmp_path / "broken", tmp_path / "good"
    for path in (bad, good):
        path.touch(mode=0o755)
    monkeypatch.setattr(cli, "_homebrew_candidates", lambda: (bad, good))

    def probe(path):
        if path == good:
            return "boardproof 1.0.0", (1, 0, 0)
        if bad_version == "broken":
            raise cli.BoardProofCliError("wrong architecture")
        return bad_version, cli.parse_version_tuple(bad_version)

    kwargs = dict(env={"KICAD_CACHE_HOME": str(tmp_path)}, settings=cli.PluginSettings(),
                  which_fn=lambda _: None, probe_fn=probe)
    assert cli.discover_binary(**kwargs).path == good.resolve()
    assert cli.discover_binary(**{**kwargs, "which_fn": lambda _: str(bad)}).path == good.resolve()
    good.unlink()
    assert cli.discover_binary(**kwargs) is None
    if bad_version == "broken":
        with pytest.raises(cli.BoardProofCliError, match="wrong architecture"):
            cli.discover_binary(**{**kwargs, "settings": cli.PluginSettings(binary_path=str(bad))})


def test_mac_trust_roots_fail_closed(monkeypatch, tmp_path):
    monkeypatch.setattr(cli.platform, "system", lambda: "Darwin")
    context = cli._download_context()
    assert context.check_hostname and context.verify_mode == ssl.CERT_REQUIRED
    assert context.get_ca_certs()
    monkeypatch.setattr(certifi, "where", lambda: str(tmp_path / "missing"))
    with pytest.raises(cli.BoardProofCliError, match="trust roots"):
        cli._default_fetch_bytes("https://example.invalid")
    monkeypatch.setattr(cli.platform, "system", lambda: "Linux")
    assert cli._download_context().check_hostname
    assert cli._homebrew_candidates() == ()


def test_redirect_cannot_downgrade_https():
    req = urllib.request.Request("https://github.com/release")
    handler = cli._HttpsOnlyRedirects()
    with pytest.raises(cli.BoardProofCliError, match="redirect"):
        handler.redirect_request(req, None, 302, "", {}, "http://example.invalid")
    url = "https://release-assets.githubusercontent.com/asset"
    assert handler.redirect_request(req, None, 302, "", {}, url).full_url == url
