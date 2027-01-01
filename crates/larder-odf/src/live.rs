//! The messages of a live editing session (D-110), as CBOR, shared by
//! the server and the browser.

use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;

use crate::CellRange;
use crate::Confirmed;
use crate::PlacedOp;
use crate::Selection;
use crate::SheetOp;
use crate::TextChange;

/// The largest message either side takes, in bytes: a document as it
/// stands, or a change ([`crate::MAX_CHANGE_BYTES`]) with room to spare.
pub const MAX_LIVE_MESSAGE: usize = crate::MAX_DOCUMENT_BYTES + (1 << 20);

/// A change a browser sends, of its kind of document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "ops", rename_all = "snake_case")]
pub enum LiveOps {
    /// A spreadsheet's operations ([`crate::SheetReplica::outgoing`]).
    Sheet(Vec<SheetOp>),
    /// A text document's ([`crate::TextReplica::outgoing`]).
    Text(Vec<PlacedOp>),
}

/// A change the server made, of its kind of document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "change", rename_all = "snake_case")]
pub enum LiveChange {
    /// A spreadsheet's.
    Sheet(Confirmed),
    /// A text document's.
    Text(TextChange),
}

/// What a browser sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case")]
pub enum ToServer {
    /// A change made on `revision`.
    Change {
        /// The last revision the browser had confirmed.
        revision: u64,
        /// The operations.
        ops: LiveOps,
        /// Now where the browser is, as a spreadsheet counts days: what
        /// `NOW()` and `TODAY()` take. The server keeps it within a time
        /// zone of its own clock.
        now: f64,
    },
    /// Where the browser's selection is now, for the others to see.
    Cursor {
        /// The selection.
        at: LiveCursor,
    },
}

/// Where someone's selection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LiveCursor {
    /// Cells of a spreadsheet.
    Sheet {
        /// The sheet, from 0.
        sheet: usize,
        /// The cells.
        range: CellRange,
    },
    /// Text of a document.
    Text {
        /// The selection.
        selection: Selection,
    },
}

/// Someone in a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePerson {
    /// Their connection's number in the session.
    pub id: u64,
    /// Their name to show.
    pub name: String,
    /// Whether they can change the document, or only watch.
    pub access: LiveAccess,
}

/// What someone in a session can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveAccess {
    /// Change the document.
    Edit,
    /// Watch it change.
    Watch,
}

/// Why the server refused a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveRefusal {
    /// Made on a revision too old: the browser must load again.
    Behind,
    /// Not a change the document takes, or past a limit.
    Bad,
    /// The person may only watch.
    ReadOnly,
}

/// Why the server ends a session for a browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveEnd {
    /// The file changed outside the session (a save from elsewhere, a
    /// restore): the browser must load it again.
    Replaced,
    /// The file is gone, or the person's access to it.
    Gone,
    /// The browser fell too far behind to catch up.
    Behind,
}

/// What the server sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case")]
pub enum ToClient {
    /// The first message: the document as it stands.
    Welcome {
        /// The browser's number in the session.
        you: u64,
        /// The revision the document is at.
        revision: u64,
        /// The file's version the session last saved, or opened.
        version: i64,
        /// The document's file (`.ods` or `.odt`) at `revision`.
        document: Bytes,
    },
    /// A change made, by the browser numbered `author`.
    Confirmed {
        /// The change.
        change: LiveChange,
        /// Who made it.
        author: u64,
    },
    /// This browser's change sent last was refused.
    Refused {
        /// Why.
        reason: LiveRefusal,
    },
    /// Who is in the session now.
    People {
        /// Everyone, this browser too.
        people: Vec<LivePerson>,
    },
    /// Where someone else's selection is now.
    Cursor {
        /// Their number in the session.
        id: u64,
        /// The selection.
        at: LiveCursor,
    },
    /// The document was saved as a new version of the file.
    Saved {
        /// The version.
        version: i64,
        /// The revision it holds.
        revision: u64,
    },
    /// The session ends for this browser.
    End {
        /// Why.
        reason: LiveEnd,
    },
}

/// Bytes, written as one CBOR byte string rather than a list of numbers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Takes a byte string.
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Bytes;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a byte string")
            }

            fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes(bytes.to_vec()))
            }

            fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<Bytes, E> {
                Ok(Bytes(bytes))
            }
        }

        deserializer.deserialize_byte_buf(Visitor)
    }
}

/// A message that can't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveMessageError {
    /// Larger than [`MAX_LIVE_MESSAGE`].
    TooLarge,
    /// Not a message of this protocol.
    Unreadable,
}

/// `message` as CBOR.
///
/// # Errors
/// [`LiveMessageError::Unreadable`] if it can't be written (it always
/// can).
pub fn encode_live<T: Serialize>(message: &T) -> Result<Vec<u8>, LiveMessageError> {
    let mut bytes = Vec::new();
    ciborium::into_writer(message, &mut bytes).map_err(|_| LiveMessageError::Unreadable)?;
    Ok(bytes)
}

/// The message in `bytes`, CBOR, at most [`MAX_LIVE_MESSAGE`] long.
///
/// # Errors
/// [`LiveMessageError`].
pub fn decode_live<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, LiveMessageError> {
    if bytes.len() > MAX_LIVE_MESSAGE {
        return Err(LiveMessageError::TooLarge);
    }
    ciborium::from_reader(bytes).map_err(|_| LiveMessageError::Unreadable)
}
