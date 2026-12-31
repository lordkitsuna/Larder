//! The live session's messages (D-110).

use larder_odf::Bytes;
use larder_odf::LiveMessageError;
use larder_odf::LiveOps;
use larder_odf::MAX_LIVE_MESSAGE;
use larder_odf::PlacedOp;
use larder_odf::Position;
use larder_odf::Selection;
use larder_odf::TextOp;
use larder_odf::ToClient;
use larder_odf::ToServer;
use larder_odf::decode_live;
use larder_odf::encode_live;

#[test]
fn messages_round_trip_and_documents_go_as_bytes() {
    let document = vec![7_u8; 100_000];
    let welcome = ToClient::Welcome {
        you: 3,
        revision: 12,
        version: 44,
        document: Bytes(document),
    };
    let bytes = encode_live(&welcome).expect("written");
    // A byte string, not a list of numbers.
    assert!(bytes.len() < 100_100, "{} bytes", bytes.len());
    assert_eq!(decode_live::<ToClient>(&bytes), Ok(welcome));
    let change = ToServer::Change {
        revision: 12,
        ops: LiveOps::Text(vec![PlacedOp::from(TextOp::Split {
            at: Selection::caret(Position::new(0, 1)),
        })]),
        now: 46_000.25,
    };
    let bytes = encode_live(&change).expect("written");
    assert_eq!(decode_live::<ToServer>(&bytes), Ok(change));
}

#[test]
fn unreadable_and_oversized_messages_are_refused() {
    assert_eq!(
        decode_live::<ToServer>(b"not cbor at all"),
        Err(LiveMessageError::Unreadable)
    );
    // A welcome is not something a browser sends.
    let welcome = encode_live(&ToClient::Refused {
        reason: larder_odf::LiveRefusal::Bad,
    })
    .expect("written");
    assert_eq!(
        decode_live::<ToServer>(&welcome),
        Err(LiveMessageError::Unreadable)
    );
    assert_eq!(
        decode_live::<ToServer>(&vec![0; MAX_LIVE_MESSAGE + 1]),
        Err(LiveMessageError::TooLarge)
    );
    // Deep nesting stops at the reader's limit instead of the stack.
    let deep = vec![0x81_u8; 100_000];
    assert_eq!(
        decode_live::<ToServer>(&deep),
        Err(LiveMessageError::Unreadable)
    );
}
