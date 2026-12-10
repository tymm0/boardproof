"""Valid TOML waiver template generation for `boardproof.toml`."""

from __future__ import annotations

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .cli_bridge import DiagnosticItem


def format_toml_string(value: str) -> str:
    """Serialize a string as a valid TOML v1.0 basic string literal."""
    out: list[str] = ['"']
    for ch in value:
        code = ord(ch)
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\b":
            out.append("\\b")
        elif ch == "\t":
            out.append("\\t")
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\f":
            out.append("\\f")
        elif ch == "\r":
            out.append("\\r")
        elif code < 0x20 or code == 0x7F:
            out.append(f"\\u{code:04x}")
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def _format_toml_string_array(values: list[str] | tuple[str, ...]) -> str:
    return "[" + ", ".join(format_toml_string(v) for v in values) + "]"


def build_waiver_snippet(
    diagnostic: DiagnosticItem,
    *,
    reason_placeholder: str = "TODO: explain engineering justification for waiving this finding",
    variant: str | None = None,
) -> str:
    """Generate a syntactically valid `[[waivers]]` TOML snippet for a diagnostic.

    Every string field is escaped according to TOML v1.0 basic-string rules so
    component references, net names, layer names, or reasons containing quotes,
    backslashes, or control characters always round-trip cleanly through a TOML
    parser.
    """
    lines: list[str] = [
        "[[waivers]]",
        f"rule = {format_toml_string(diagnostic.rule_id)}",
    ]
    if diagnostic.refs:
        lines.append(f"refs = {_format_toml_string_array(diagnostic.refs)}")
    if diagnostic.nets:
        lines.append(f"nets = {_format_toml_string_array(diagnostic.nets)}")
    if diagnostic.fingerprint:
        lines.append(f"fingerprint = {format_toml_string(diagnostic.fingerprint)}")

    scope = diagnostic.location.scope
    if scope and not diagnostic.is_schematic_only and scope != "board":
        lines.append(f"layer = {format_toml_string(scope)}")

    if variant and variant != "default":
        lines.append(f"variants = {_format_toml_string_array([variant])}")

    lines.append(f"reason = {format_toml_string(reason_placeholder)}")
    lines.append('# expires = "2027-12-31"  # Optional ISO-8601 expiration date')
    return "\n".join(lines) + "\n"
