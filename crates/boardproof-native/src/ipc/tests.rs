//! Exercise the actual NNG request/reply transport against a scripted local PCB Editor.
//! The server speaks a minimal projection of the common protobuf wire protocol.

use super::*;
use boardproof_rules::{Confidence, Location, Severity};
use nng::{
    Protocol, Socket,
    options::{Options, RecvTimeout},
};
use prost::{Message, encoding};
use prost_types::Any;

const TOKEN: &str = "fixture-session";
const TRACK: &str = "c6472e4f-8b0a-45b5-a115-5ab168118d0a";
const FILE: &str = "Plant1337.kicad_pcb";

#[derive(Clone, Message)]
struct Request {
    #[prost(message, required, tag = "1")]
    header: Header,
    #[prost(message, required, tag = "2")]
    command: Any,
}
#[derive(Clone, Message)]
struct Header {
    #[prost(string, tag = "1")]
    token: String,
}
#[derive(Clone, Message)]
struct GetItems {
    #[prost(int32, repeated, tag = "2")]
    types: Vec<i32>,
}

fn bytes(tag: u32, value: impl AsRef<[u8]>) -> Vec<u8> {
    let mut buf = Vec::new();
    encoding::bytes::encode(tag, &value.as_ref().to_vec(), &mut buf);
    buf
}

fn number(tag: u32, value: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    encoding::uint32::encode(tag, &value, &mut buf);
    buf
}

fn pack(name: &str, payload: Vec<u8>) -> Vec<u8> {
    Any {
        type_url: format!("type.googleapis.com/{name}"),
        value: payload,
    }
    .encode_to_vec()
}

fn board() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/smoke/plant133")
        .join(FILE)
        .canonicalize()
        .unwrap()
}

fn document(filename: &str) -> Vec<u8> {
    let project = [
        bytes(1, "Plant1337"),
        bytes(2, board().parent().unwrap().to_str().unwrap()),
    ]
    .concat();
    bytes(
        1,
        [number(1, 3), bytes(4, filename), bytes(5, project)].concat(),
    )
}

fn track(id: &str) -> Vec<u8> {
    pack("kiapi.board.types.Track", bytes(1, bytes(1, id)))
}

fn ok(reply: &str, payload: Vec<u8>) -> Vec<u8> {
    let name = if reply == "Empty" {
        "google.protobuf.Empty".into()
    } else {
        format!("kiapi.common.commands.{reply}")
    };
    [
        bytes(1, bytes(1, TOKEN)),
        bytes(2, number(1, 1)),
        bytes(3, pack(&name, payload)),
    ]
    .concat()
}

fn failed(status: u32) -> Vec<u8> {
    [
        bytes(1, bytes(1, TOKEN)),
        bytes(2, [number(1, status), bytes(2, TOKEN)].concat()),
    ]
    .concat()
}

fn fixture(
    major: u32,
    respond: impl FnMut(&str, &[u8]) -> Vec<u8> + Send + 'static,
    test: impl FnOnce(&mut Editor),
) {
    with_editor(major, respond, |mut editor| test(&mut editor));
}

fn with_editor(
    major: u32,
    mut respond: impl FnMut(&str, &[u8]) -> Vec<u8> + Send + 'static,
    test: impl FnOnce(Editor),
) {
    // Exercise the same named pipe or local socket that a toolbar launch uses.
    #[cfg(windows)]
    let directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    #[cfg(windows)]
    let address = format!(
        "ipc://boardproof-{}",
        directory.path().file_name().unwrap().to_string_lossy()
    );
    #[cfg(unix)]
    let address = format!("ipc://{}/board proof.sock", directory.path().display());
    let socket = Socket::new(Protocol::Rep0).unwrap();
    socket
        .set_opt::<RecvTimeout>(Some(Duration::from_secs(4)))
        .unwrap();
    socket.listen(&address).unwrap();
    let peer = socket.clone();
    let listener = std::thread::spawn(move || {
        while let Ok(message) = peer.recv() {
            let request = Request::decode(message.as_slice()).unwrap();
            assert_eq!(request.header.token, TOKEN);
            let name = request
                .command
                .type_url
                .strip_prefix("type.googleapis.com/kiapi.common.commands.")
                .unwrap();
            let response = if name == "GetVersion" {
                let patch = if major == 9 { 9 } else { 8 };
                ok(
                    "GetVersionResponse",
                    bytes(1, [number(1, major), number(3, patch)].concat()),
                )
            } else {
                respond(name, &request.command.value)
            };
            peer.send(response.as_slice()).unwrap();
        }
    });
    let editor = Editor::open(&address, TOKEN.into(), Duration::from_secs(2)).unwrap();
    test(editor);
    socket.close();
    listener.join().unwrap();
}

pub(crate) fn with_unsaved_changes(test: impl FnOnce(Editor)) {
    let mut requested = false;
    with_editor(
        10,
        move |name, body| match name {
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "SaveDocumentToString" => ok("SavedDocumentResponse", bytes(2, "unsaved edits")),
            "SaveDocument" => {
                assert!(!requested, "the same save must never be retried");
                assert_eq!(body, document(FILE));
                requested = true;
                ok("Empty", vec![])
            }
            _ => panic!("Unexpected command {name}"),
        },
        test,
    );
}

fn finding() -> Diagnostic {
    Diagnostic {
        rule_id: "DFM-005".into(),
        engine: "dfm".into(),
        subtype: "board_edge_clearance".into(),
        severity: Severity::Error,
        confidence: Confidence::Exact,
        fingerprint: "6e24751b1ea95c29".into(),
        title: String::new(),
        message: String::new(),
        remediation: String::new(),
        location: Location::from_nm(FILE, Some(16627), "B.Cu", None, None),
        related_locations: Vec::new(),
        overlay_geometry: Vec::new(),
        kicad_uuids: vec![TRACK.into()],
        metrics: Default::default(),
        refs: vec![],
        nets: vec!["SDA1".into()],
        waiver: None,
    }
}

#[test]
fn only_authenticated_local_sessions_and_conservative_disk_comparison() {
    for socket in [
        "",
        "ipc://",
        "tcp://localhost:9000",
        "ws://host",
        "ipc://tcp://host",
    ] {
        assert!(validate_launch(socket, TOKEN).is_err());
    }
    assert!(validate_launch("ipc:///tmp/kicad/api.sock", "").is_err());
    assert!(validate_launch("ipc:///tmp/with spaces/kicad/api.sock", TOKEN).is_ok());
    assert!(same_board_text("a\r\nb\r\n", "a\nb\n"));
    assert!(!same_board_text("a\nb", "a\nc"));
    assert!(!same_board_text("", " "));
}

#[test]
fn acknowledged_save_requires_matching_live_contents() {
    let mut saved = false;
    fixture(
        10,
        move |name, body| match name {
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "SaveDocumentToString" if saved => ok(
                "SavedDocumentResponse",
                bytes(2, std::fs::read(board()).unwrap()),
            ),
            "SaveDocumentToString" => ok("SavedDocumentResponse", bytes(2, "changed")),
            "SaveDocument" => {
                assert_eq!(body, document(FILE));
                saved = true;
                ok("Empty", vec![])
            }
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            let snapshot = editor.snapshot().unwrap();
            assert_eq!(snapshot.path, board());
            assert!(snapshot.dirty);
            assert_eq!(snapshot.version, "10.0.8");
            let confirmed = editor.save(&snapshot.path).unwrap();
            assert_eq!(confirmed.path, snapshot.path);
            assert!(!confirmed.dirty);
            assert_eq!(confirmed.digest, snapshot.digest);
        },
    );
}

#[test]
fn refuse_stale_save_and_ambiguous_boards() {
    fixture(
        9,
        |name, _| {
            assert_eq!(name, "GetOpenDocuments");
            ok("GetOpenDocumentsResponse", document(FILE))
        },
        |editor| {
            assert_eq!(editor.active_path().unwrap(), board());
            assert_eq!(
                editor.save(Path::new("other.kicad_pcb")).unwrap_err(),
                CHANGED
            );
        },
    );
    fixture(
        10,
        |name, _| {
            assert_eq!(name, "GetOpenDocuments");
            ok(
                "GetOpenDocumentsResponse",
                [document(FILE), document("other.kicad_pcb")].concat(),
            )
        },
        |editor| {
            assert!(editor.snapshot().is_err());
        },
    );
}

#[test]
fn unknown_dirty_state_prompts_and_a_healthy_editor_stays_connected() {
    fixture(
        9,
        |name, _| match name {
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "SaveDocumentToString" => failed(8),
            "SaveDocument" => ok("Empty", vec![]),
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            assert!(editor.snapshot().unwrap().dirty);
            assert!(editor.save(&board()).unwrap().dirty);
            assert_eq!(editor.active_path().unwrap(), board());
        },
    );
}

#[test]
fn only_select_matching_footprints_and_report_incomplete_readback() {
    fn footprint(id: &str, reference: &str) -> Vec<u8> {
        let field = bytes(7, bytes(3, bytes(2, bytes(5, reference))));
        pack(
            "kiapi.board.types.FootprintInstance",
            [bytes(1, bytes(1, id)), field].concat(),
        )
    }
    fixture(
        9,
        |name, body| match name {
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "GetItemsById" => failed(3),
            "GetItems" => {
                let types = GetItems::decode(body).unwrap().types;
                if types != [FOOTPRINT] {
                    assert!(types.contains(&TRACE));
                    return ok("GetItemsResponse", number(2, 1));
                }
                ok(
                    "GetItemsResponse",
                    [
                        number(2, 1),
                        bytes(3, footprint("target", "R_cc2")),
                        bytes(3, footprint("unrelated", "R_cc1")),
                    ]
                    .concat(),
                )
            }
            "ClearSelection" => ok("Empty", vec![]),
            "AddToSelection" => {
                assert_eq!(
                    body,
                    [bytes(1, document(FILE)), bytes(2, bytes(1, "target"))].concat()
                );
                ok("Empty", vec![])
            }
            "GetSelection" => ok("SelectionResponse", vec![]),
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            let mut diag = finding();
            diag.refs = vec!["R_cc2".into()];
            assert!(
                editor
                    .highlight(&board(), &diag)
                    .unwrap()
                    .contains("differs")
            );
            diag.refs = vec!["J1".into()];
            assert!(
                editor
                    .highlight(&board(), &diag)
                    .unwrap()
                    .contains("No matching")
            );
            assert_eq!(editor.active_path().unwrap(), board());
            diag.kicad_uuids.clear();
            assert!(
                editor
                    .highlight(&board(), &diag)
                    .unwrap()
                    .contains("No matching")
            );
        },
    );
}

#[test]
fn disconnect_never_reuses_client_or_discloses_server_message() {
    fixture(
        10,
        |name, _| {
            assert_eq!(name, "GetOpenDocuments");
            failed(6)
        },
        |editor| {
            assert!(!editor.snapshot().unwrap_err().contains(TOKEN));
            assert_eq!(editor.snapshot().unwrap_err(), RECONNECT);
        },
    );
}

#[test]
fn missing_uuid_revalidates_the_document_before_fallback() {
    let mut changed = false;
    fixture(
        10,
        move |name, _| match name {
            "GetOpenDocuments" if changed => ok("GetOpenDocumentsResponse", vec![]),
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "GetItemsById" => {
                changed = true;
                failed(3)
            }
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            assert_eq!(
                editor.highlight(&board(), &finding()).unwrap_err(),
                SAVE_FIRST
            );
        },
    );
}

#[test]
fn changed_document_after_lookup_does_not_clear_or_select() {
    let mut changed = false;
    fixture(
        10,
        move |name, _| match name {
            "GetOpenDocuments" if changed => ok("GetOpenDocumentsResponse", vec![]),
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "GetItemsById" => {
                changed = true;
                ok(
                    "GetItemsResponse",
                    [number(2, 1), bytes(3, track(TRACK))].concat(),
                )
            }
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            assert_eq!(
                editor.highlight(&board(), &finding()).unwrap_err(),
                SAVE_FIRST
            );
        },
    );
}

#[test]
fn schematic_only_never_touches_pcb() {
    fixture(
        10,
        |name, _| panic!("Unexpected command {name}"),
        |editor| {
            let mut diag = finding();
            diag.location = Location::from_nm("cl33mos.kicad_sch", None, "/USB", None, None);
            diag.kicad_uuids.clear();
            diag.refs = vec!["J1".into()];
            assert!(editor.highlight(&board(), &diag).unwrap().contains("/USB"));
        },
    );
}

#[test]
fn replies_from_a_different_session_are_rejected_even_with_ok_status() {
    fixture(
        9,
        |_, _| {
            [
                bytes(1, bytes(1, "other-session")),
                bytes(2, number(1, 1)),
                bytes(
                    3,
                    pack(
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                        document(FILE),
                    ),
                ),
            ]
            .concat()
        },
        |editor| {
            assert_eq!(
                editor.active_path().unwrap_err(),
                Failure::Session.to_string()
            );
            assert_eq!(editor.active_path().unwrap_err(), RECONNECT);
        },
    );
}

#[test]
fn silent_responder_cannot_stall_a_request() {
    let address = "inproc://boardproof-timeout";
    let peer = Socket::new(Protocol::Rep0).unwrap();
    peer.listen(address).unwrap();
    let client = Client::dial(address, TOKEN.into(), Duration::from_millis(100)).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(client.version().unwrap_err(), Failure::Timeout);
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[test]
fn a_partial_match_selects_the_valid_items_and_warns_about_staleness() {
    fixture(
        10,
        |name, body| match name {
            "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
            "GetItemsById" => ok(
                "GetItemsResponse",
                [number(2, 1), bytes(3, track(TRACK))].concat(),
            ),
            "ClearSelection" => ok("Empty", vec![]),
            "AddToSelection" => {
                assert_eq!(
                    body,
                    [bytes(1, document(FILE)), bytes(2, bytes(1, TRACK))].concat()
                );
                ok("Empty", vec![])
            }
            "GetSelection" => ok("SelectionResponse", bytes(1, track(TRACK))),
            _ => panic!("Unexpected command {name}"),
        },
        |editor| {
            let mut diag = finding();
            diag.kicad_uuids.push("unavailable".into());
            let message = editor.highlight(&board(), &diag).unwrap();
            assert!(message.contains("1 of 2"));
            assert!(message.contains("stale"));
        },
    );
}

#[test]
fn scope_v9_lookup_use_v10_uuid_and_verify_selection_even_after_fallback() {
    for (major, fallback) in [(9, None), (10, None), (10, Some(8)), (10, Some(3))] {
        let mut phase = 0;
        fixture(
            major,
            move |name, body| {
                let items = || {
                    ok(
                        "GetItemsResponse",
                        [
                            number(2, 1),
                            bytes(3, track(TRACK)),
                            bytes(3, track("other")),
                        ]
                        .concat(),
                    )
                };
                let header = bytes(1, document(FILE));
                let select = [header.clone(), bytes(2, bytes(1, TRACK))].concat();
                match name {
                    "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
                    "GetItemsById" if major == 10 && phase == 0 => {
                        assert_eq!(body, select);
                        if let Some(code) = fallback {
                            phase = 1;
                            failed(code)
                        } else {
                            phase = 2;
                            items()
                        }
                    }
                    "GetItems" if major == 9 || phase == 1 => {
                        let kinds = GetItems::decode(body).unwrap().types;
                        assert!(kinds.contains(&11));
                        assert!(!kinds.contains(&7));
                        phase = 2;
                        items()
                    }
                    "ClearSelection" if phase == 2 => {
                        assert_eq!(body, header);
                        phase = 3;
                        ok("Empty", vec![])
                    }
                    "AddToSelection" if phase == 3 => {
                        assert_eq!(body, select);
                        phase = 4;
                        ok("SelectionResponse", vec![])
                    }
                    "GetSelection" if phase == 4 => ok("SelectionResponse", bytes(1, track(TRACK))),
                    _ => panic!("Unexpected command {name} in phase {phase}"),
                }
            },
            |editor| {
                let status = editor.highlight(&board(), &finding()).unwrap();
                assert_eq!(status, "Selected 1 item(s) for DFM-005.");
            },
        );
    }
}

#[test]
fn external_engine_diagnostics_use_generic_pcb_primitive_fallback() {
    let mut ext = finding();
    ext.engine = "alpha".into();
    ext.rule_id = "ALP-001".into();
    let types = candidate_types(&ext);
    assert!(types.contains(&FOOTPRINT));
    assert!(types.contains(&PAD));
    assert!(types.contains(&TRACE));
    assert!(types.contains(&ARC));
    assert!(types.contains(&VIA));
    assert!(types.contains(&ZONE));
    assert!(types.contains(&SHAPE));

    let mut phase = 0;
    fixture(
        9,
        move |name, body| {
            let header = bytes(1, document(FILE));
            let select = [header.clone(), bytes(2, bytes(1, TRACK))].concat();
            match name {
                "GetOpenDocuments" => ok("GetOpenDocumentsResponse", document(FILE)),
                "GetItems" if phase == 0 => {
                    let kinds = GetItems::decode(body).unwrap().types;
                    assert!(kinds.contains(&TRACE));
                    assert!(kinds.contains(&ZONE));
                    phase = 1;
                    ok(
                        "GetItemsResponse",
                        [number(2, 1), bytes(3, track(TRACK))].concat(),
                    )
                }
                "ClearSelection" if phase == 1 => {
                    phase = 2;
                    ok("Empty", vec![])
                }
                "AddToSelection" if phase == 2 => {
                    assert_eq!(body, select);
                    phase = 3;
                    ok("SelectionResponse", vec![])
                }
                "GetSelection" if phase == 3 => ok("SelectionResponse", bytes(1, track(TRACK))),
                _ => panic!("Unexpected command {name} in phase {phase}"),
            }
        },
        |editor| {
            let status = editor.highlight(&board(), &ext).unwrap();
            assert_eq!(status, "Selected 1 item(s) for ALP-001.");
        },
    );
}
