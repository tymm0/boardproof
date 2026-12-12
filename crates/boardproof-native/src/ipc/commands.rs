//! Minimal wire projections for the KiCad 9 and 10 common IPC commands.
//! Each operation names its target document explicitly. Unrelated geometry,
//! graphics and metadata stay opaque, even when enumerating a KiCad 9 board.

use super::transport::{Client, Failure, PREFIX};
use prost::Message;
use prost_types::Any;
use std::collections::BTreeSet;

pub(super) const PCB: i32 = 3;

#[derive(Clone, Message)]
pub(super) struct Version {
    #[prost(uint32, tag = "1")]
    pub major: u32,
    #[prost(uint32, tag = "2")]
    pub minor: u32,
    #[prost(uint32, tag = "3")]
    pub patch: u32,
}

#[derive(Clone, Message)]
struct VersionReply {
    #[prost(message, required, tag = "1")]
    version: Version,
}

#[derive(Clone, Message)]
pub(super) struct Project {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    pub path: String,
}

#[derive(Clone, Message)]
pub(super) struct Board {
    #[prost(int32, tag = "1")]
    pub kind: i32,
    #[prost(string, tag = "4")]
    pub filename: String,
    #[prost(message, optional, tag = "5")]
    pub project: Option<Project>,
}

#[derive(Clone, Message)]
struct ListBoards {
    #[prost(int32, tag = "1")]
    kind: i32,
}

#[derive(Clone, Message)]
struct Boards {
    #[prost(message, repeated, tag = "1")]
    boards: Vec<Board>,
}

#[derive(Clone, Message)]
struct Document {
    #[prost(message, required, tag = "1")]
    board: Board,
}

#[derive(Clone, Message)]
struct SerializedBoard {
    #[prost(string, tag = "2")]
    contents: String,
}

#[derive(Clone, Message)]
struct ByType {
    #[prost(message, required, tag = "1")]
    header: Document,
    #[prost(int32, repeated, tag = "2")]
    types: Vec<i32>,
}

#[derive(Clone, Message)]
struct Id {
    #[prost(string, tag = "1")]
    value: String,
}

#[derive(Clone, Message)]
struct ById {
    #[prost(message, required, tag = "1")]
    header: Document,
    #[prost(message, repeated, tag = "2")]
    ids: Vec<Id>,
}

#[derive(Clone, Message)]
struct Items {
    #[prost(int32, tag = "2")]
    status: i32,
    #[prost(message, repeated, tag = "3")]
    data: Vec<Any>,
}

#[derive(Clone, Message)]
struct Selection {
    #[prost(message, repeated, tag = "1")]
    data: Vec<Any>,
}

// Most supported PCB objects store a KIID in field 1. Shapes use field 4.
// A footprint's reference is a Field containing a board text and a text value.
#[derive(Clone, Message)]
struct Object {
    #[prost(message, optional, tag = "1")]
    id: Option<Id>,
}

#[derive(Clone, Message)]
struct Shape {
    #[prost(message, optional, tag = "4")]
    id: Option<Id>,
}

#[derive(Clone, Message)]
struct Footprint {
    #[prost(message, optional, tag = "7")]
    reference: Option<Field>,
}

#[derive(Clone, Message)]
struct Field {
    #[prost(message, optional, tag = "3")]
    text: Option<BoardText>,
}

#[derive(Clone, Message)]
struct BoardText {
    #[prost(message, optional, tag = "2")]
    text: Option<Text>,
}

#[derive(Clone, Message)]
struct Text {
    #[prost(string, tag = "5")]
    value: String,
}

fn decode<T: Message + Default>(raw: &Any) -> Result<T, Failure> {
    T::decode(raw.value.as_slice()).map_err(|_| Failure::Protocol)
}

pub(super) struct Item {
    pub id: Option<String>,
    pub reference: Option<String>,
}

impl Item {
    fn read(raw: &Any) -> Result<Self, Failure> {
        let kind = raw
            .type_url
            .strip_prefix("type.googleapis.com/kiapi.board.types.");
        let id = match kind {
            Some("BoardGraphicShape") => decode::<Shape>(raw)?.id,
            Some(
                "Track" | "Arc" | "Via" | "Pad" | "FootprintInstance" | "Zone" | "BoardText"
                | "BoardTextBox" | "Dimension" | "Group" | "Barcode" | "ReferenceImage",
            ) => decode::<Object>(raw)?.id,
            _ => None,
        };
        let reference = if kind == Some("FootprintInstance") {
            decode::<Footprint>(raw)?
                .reference
                .and_then(|field| field.text)
                .and_then(|text| text.text)
                .map(|text| text.value)
        } else {
            None
        };
        Ok(Self {
            id: id
                .map(|id| id.value.to_ascii_lowercase())
                .filter(|id| !id.is_empty()),
            reference,
        })
    }
}

impl Client {
    pub(super) fn version(&self) -> Result<Version, Failure> {
        self.query::<VersionReply>("GetVersion", (), "GetVersionResponse")
            .map(|r| r.version)
    }

    pub(super) fn boards(&self) -> Result<Vec<Board>, Failure> {
        self.query::<Boards>(
            "GetOpenDocuments",
            ListBoards { kind: PCB },
            "GetOpenDocumentsResponse",
        )
        .map(|r| r.boards)
    }

    pub(super) fn serialized(&self, board: &Board) -> Result<String, Failure> {
        self.query::<SerializedBoard>(
            "SaveDocumentToString",
            board.document(),
            "SavedDocumentResponse",
        )
        .map(|r| r.contents)
    }

    pub(super) fn save(&self, board: &Board) -> Result<(), Failure> {
        let reply = self.request("SaveDocument", board.document())?;
        if reply.type_url != "type.googleapis.com/google.protobuf.Empty" {
            return Err(Failure::Protocol);
        }
        Ok(())
    }

    pub(super) fn lookup(
        &self,
        board: &Board,
        ids: &BTreeSet<String>,
    ) -> Result<Vec<Item>, Failure> {
        self.items("GetItemsById", board.by_id(ids))
    }

    pub(super) fn enumerate(&self, board: &Board, types: &[i32]) -> Result<Vec<Item>, Failure> {
        self.items(
            "GetItems",
            ByType {
                header: board.document(),
                types: types.to_vec(),
            },
        )
    }

    fn items(&self, name: &str, body: impl Message) -> Result<Vec<Item>, Failure> {
        let reply: Items = self.query(name, body, "GetItemsResponse")?;
        if reply.status != 1 {
            return Err(Failure::Rejected);
        }
        reply.data.iter().map(Item::read).collect()
    }

    pub(super) fn selection(&self, board: &Board) -> Result<Vec<Item>, Failure> {
        let request = ByType {
            header: board.document(),
            types: Vec::new(),
        };
        let reply: Selection = self.query("GetSelection", request, "SelectionResponse")?;
        reply.data.iter().map(Item::read).collect()
    }

    pub(super) fn set_selection(
        &self,
        board: &Board,
        ids: &BTreeSet<String>,
    ) -> Result<(), Failure> {
        let command = if ids.is_empty() {
            "ClearSelection"
        } else {
            "AddToSelection"
        };
        let reply = self.request(command, board.by_id(ids))?;
        if reply.type_url == "type.googleapis.com/google.protobuf.Empty"
            || reply.type_url.strip_prefix(PREFIX) == Some("SelectionResponse")
        {
            return Ok(());
        }
        Err(Failure::Protocol)
    }
}

impl Board {
    fn document(&self) -> Document {
        Document {
            board: self.clone(),
        }
    }

    fn by_id(&self, ids: &BTreeSet<String>) -> ById {
        ById {
            header: self.document(),
            ids: ids.iter().cloned().map(|value| Id { value }).collect(),
        }
    }
}
