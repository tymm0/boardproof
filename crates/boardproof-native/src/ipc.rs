//! Synchronous KiCad IPC adapter. Only the editor worker owns a connection.
//! Neither supported API offers both marker creation and ownership-safe removal,
//! so the only canvas operations exposed here are selection and readback.

mod commands;
#[cfg(test)]
mod live;
#[cfg(test)]
pub(crate) mod tests;
mod transport;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use boardproof_rules::Diagnostic;
use commands::{Board, Version};
use sha2::{Digest, Sha256};
use transport::{Client, Failure};

const ENABLE_IPC: &str = "Enable KiCad API in Preferences → Plugins, open a saved board, and launch BoardProof from the PCB Editor toolbar.";
const RECONNECT: &str =
    "KiCad IPC disconnected. Reconnect or launch BoardProof from the PCB Editor toolbar.";
const CHANGED: &str = "The active PCB changed. Run the check again before using these results.";
const SAVE_FIRST: &str = "Open a saved .kicad_pcb in the PCB Editor and retry.";

pub struct Editor {
    client: Option<Client>,
    version: Version,
}

#[derive(Debug)]
pub struct Snapshot {
    pub path: PathBuf,
    pub digest: [u8; 32],
    pub dirty: bool,
    pub version: String,
}

impl Editor {
    pub fn connect() -> Result<Self, String> {
        // Never discover a default socket, or authenticate to whichever KiCad is running.
        let socket = std::env::var("KICAD_API_SOCKET").map_err(|_| ENABLE_IPC)?;
        let token = std::env::var("KICAD_API_TOKEN").map_err(|_| ENABLE_IPC)?;
        Self::open(&socket, token, Duration::from_secs(8))
    }

    fn open(socket: &str, token: String, timeout: Duration) -> Result<Self, String> {
        validate_launch(socket, &token)?;
        let local = socket.strip_prefix("ipc://").unwrap_or(socket);
        let client = Client::dial(&format!("ipc://{local}"), token, timeout)?;
        let version = client.version()?;
        if !matches!(version.major, 9 | 10) {
            return Err("Live checks require the KiCad 9 or 10 PCB Editor. Use the standalone CLI for KiCad 8.".into());
        }
        Ok(Self {
            client: Some(client),
            version,
        })
    }

    fn session<T>(
        &mut self,
        f: impl FnOnce(&Client, &Version) -> Result<T, String>,
    ) -> Result<T, String> {
        let result = f(self.client.as_ref().ok_or(RECONNECT)?, &self.version);
        // Never repeat an uncertain save or canvas operation automatically.
        if result.is_err() {
            self.client = None;
        }
        result
    }

    /// Revalidate a result without serializing the entire PCB for every row click.
    pub fn active_path(&mut self) -> Result<PathBuf, String> {
        self.session(|client, _| current(client).map(|(_, path)| path))
    }

    pub fn snapshot(&mut self) -> Result<Snapshot, String> {
        self.snapshot_of(None)
    }

    fn snapshot_of(&mut self, expected: Option<&Path>) -> Result<Snapshot, String> {
        self.session(|client, version| {
            let (doc, path) = current(client)?;
            if expected.is_some_and(|expected| path != expected) {
                return Err(CHANGED.into());
            }
            // The server has no reliable modified flag. Format upgrades can also change
            // serialization, so require an explicit decision whenever equality is uncertain.
            let live = match client.serialized(&doc) {
                Ok(live) => Some(live),
                Err(Failure::Unsupported) => None,
                Err(err) => return Err(err.into()),
            };
            // Bind the digest to the very bytes compared with KiCad. Reopening the
            // file for the initial hash could accept an intervening external write.
            let disk = std::fs::read(&path).map_err(|e| format!("Cannot read saved board: {e}"))?;
            let dirty = !live.as_deref().is_some_and(|live| {
                std::str::from_utf8(&disk).is_ok_and(|disk| same_board_text(disk, live))
            });
            require_current(client, &path)?;
            Ok(Snapshot {
                path,
                digest: Sha256::digest(disk).into(),
                dirty,
                version: format!("{}.{}.{}", version.major, version.minor, version.patch),
            })
        })
    }

    /// Only call following the user's explicit Save and Run decision.
    pub fn save(&mut self, expected: &Path) -> Result<Snapshot, String> {
        self.session(|client, _| {
            let doc = require_current(client, expected)?;
            client.save(&doc)?;
            Ok(())
        })?;
        // Both editor versions can acknowledge a failed write with Empty.
        // Re-check live state before authorizing analysis of the saved file.
        self.snapshot_of(Some(expected))
    }

    pub fn highlight(
        &mut self,
        expected: &Path,
        diagnostic: &Diagnostic,
    ) -> Result<String, String> {
        if diagnostic
            .location
            .file
            .to_ascii_lowercase()
            .ends_with(".kicad_sch")
            && diagnostic.kicad_uuids.is_empty()
            && diagnostic.location.x_mm.is_none()
            && diagnostic.location.y_mm.is_none()
        {
            return Ok(format!(
                "Schematic-only finding on sheet {}. See the details or the HTML report.",
                diagnostic.location.scope
            ));
        }
        self.session(|client, version| {
            let doc = require_current(client, expected)?;
            let Targets { ids, requested, matched } = targets(client, &doc, expected, version.major, diagnostic)?;
            if ids.is_empty() {
                return Ok(format!(
                    "No matching PCB items found for {}. See the HTML report.",
                    diagnostic.rule_id
                ));
            }
            let doc = require_current(client, expected)?;
            client.set_selection(&doc, &BTreeSet::new())?;
            let doc = require_current(client, expected)?;
            client.set_selection(&doc, &ids)?;
            let readback = client.selection(&doc)?;
            require_current(client, expected)?;
            let actual = readback
                .into_iter()
                .map(|item| item.id)
                .collect::<Option<BTreeSet<_>>>();
            if actual.as_ref() != Some(&ids) {
                return Ok(format!(
                    "KiCad selection differs from the {} targets. Run the check again.",
                    diagnostic.rule_id
                ));
            }
            if matched < requested {
                let fallback = if matched == 0 { " Used footprint references instead." } else { "" };
                return Ok(format!(
                    "Matched {matched} of {requested} UUIDs for {}.{fallback} Results may be stale. Run the check again.",
                    diagnostic.rule_id
                ));
            }
            Ok(format!(
                "Selected {} item(s) for {}.",
                ids.len(),
                diagnostic.rule_id
            ))
        })
    }
}

fn validate_launch(socket: &str, token: &str) -> Result<(), String> {
    // KiCad passes either a local path/pipe name or its ipc:// URI. NNG also
    // supports remote transports, which must never receive the launch token.
    let local = socket.strip_prefix("ipc://").unwrap_or(socket);
    if local.trim().is_empty() || local.contains("://") || token.trim().is_empty() {
        return Err(ENABLE_IPC.into());
    }
    Ok(())
}

fn same_board_text(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && a.trim().lines().eq(b.trim().lines())
}

fn current(client: &Client) -> Result<(Board, PathBuf), String> {
    let mut docs = client.boards()?;
    if docs.len() > 1 {
        return Err(
            "More than one PCB is open on this KiCad connection. Close the other boards and retry."
                .into(),
        );
    }
    let doc = docs.pop().ok_or(SAVE_FIRST)?;
    let filename = Path::new(&doc.filename);
    if doc.kind != commands::PCB
        || !filename
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("kicad_pcb"))
    {
        return Err(SAVE_FIRST.into());
    }
    let path = if filename.is_absolute() {
        filename.to_owned()
    } else {
        let project = doc
            .project
            .as_ref()
            .map(|project| Path::new(&project.path))
            .filter(|path| path.is_absolute())
            .ok_or(SAVE_FIRST)?;
        project.join(filename)
    };
    let path = path.canonicalize().map_err(|_| SAVE_FIRST)?;
    if !path.is_file() {
        return Err(SAVE_FIRST.into());
    }
    Ok((doc, path))
}

fn require_current(client: &Client, expected: &Path) -> Result<Board, String> {
    let (doc, path) = current(client)?;
    if path != expected {
        return Err(CHANGED.into());
    }
    Ok(doc)
}

struct Targets {
    ids: BTreeSet<String>,
    requested: usize,
    matched: usize,
}

fn targets(
    client: &Client,
    doc: &Board,
    expected: &Path,
    major: u32,
    d: &Diagnostic,
) -> Result<Targets, String> {
    let wanted: BTreeSet<_> = d
        .kicad_uuids
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    let requested = wanted.len();
    if requested != 0 {
        let items = if major == 10 {
            match client.lookup(doc, &wanted) {
                // KiCad 10 returns AS_BAD_REQUEST when no supplied ID resolves.
                // Only fall back for this lookup. Other bad requests still fail.
                Err(Failure::Unsupported | Failure::BadRequest) => {
                    let current_doc = require_current(client, expected)?;
                    client.enumerate(&current_doc, candidate_types(d))
                }
                result => result,
            }
        } else {
            client.enumerate(doc, candidate_types(d))
        }?;
        let ids: BTreeSet<_> = items
            .into_iter()
            .filter_map(|item| item.id)
            .filter(|id| wanted.contains(id))
            .collect();
        if !ids.is_empty() {
            return Ok(Targets {
                matched: ids.len(),
                requested,
                ids,
            });
        }
    }
    let refs: BTreeSet<_> = d
        .refs
        .iter()
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
        .collect();
    let mut ids = BTreeSet::new();
    if !refs.is_empty() {
        let footprints = client.enumerate(doc, &[FOOTPRINT])?;
        ids.extend(
            footprints
                .into_iter()
                .filter(|fp| {
                    fp.reference
                        .as_deref()
                        .is_some_and(|r| refs.contains(r.trim()))
                })
                .filter_map(|fp| fp.id),
        );
    }
    Ok(Targets {
        ids,
        requested,
        matched: 0,
    })
}

// Common KiCad object codes shared by the 9.0.9 and 10.0.8 APIs.
const FOOTPRINT: i32 = 1;
const PAD: i32 = 2;
const SHAPE: i32 = 3;
const TEXT: i32 = 7;
const TEXT_BOX: i32 = 8;
const TRACE: i32 = 11;
const VIA: i32 = 12;
const ARC: i32 = 13;
const ZONE: i32 = 16;

fn candidate_types(d: &Diagnostic) -> &'static [i32] {
    match d.rule_id.as_str() {
        "DFM-003" | "DFM-004" | "DFM-006" | "DFM-011" => &[PAD, VIA, FOOTPRINT],
        "DFM-007" | "DFM-010" => &[PAD, FOOTPRINT, ZONE],
        "DFM-008" => &[FOOTPRINT, PAD, TEXT, TEXT_BOX, SHAPE],
        "DFM-012" => &[SHAPE, FOOTPRINT],
        "THM-004" => &[VIA, PAD, TRACE],
        _ if d.engine == "thm" => &[TRACE, ARC, VIA, PAD, ZONE],
        _ if d.engine == "rp" => &[TRACE, ARC, ZONE, VIA, PAD, FOOTPRINT],
        _ if d.engine == "ee" => {
            if d.subtype.contains("trace")
                || d.subtype.contains("length")
                || matches!(d.rule_id.as_str(), "EE-002" | "EE-008")
            {
                &[FOOTPRINT, PAD, TRACE, ARC, VIA]
            } else {
                &[FOOTPRINT, PAD]
            }
        }
        _ => &[FOOTPRINT, PAD, TRACE, ARC, VIA, ZONE, SHAPE],
    }
}
