"""BoardProof Verification — Apache-2.0 KiCad 9/10 Python IPC API Plugin."""

from __future__ import annotations

__all__ = [
    "ENGINEERING_DISCLAIMER",
    "PLUGIN_IDENTIFIER",
    "PLUGIN_VERSION",
]

PLUGIN_IDENTIFIER = "org.boardproof.kicad-ipc"
PLUGIN_VERSION = "1.0.0"

ENGINEERING_DISCLAIMER = (
    "BoardProof is a deterministic engineering verification aid. It helps surface "
    "common electrical, thermal, return-path, and manufacturing hazards early, but "
    "does not guarantee regulatory compliance or replace qualified engineering review "
    "and accredited lab testing (UL, IEC, FCC, CE)."
)
