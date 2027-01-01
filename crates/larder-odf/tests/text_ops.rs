//! Text document operations for editing together (D-109).

use std::collections::VecDeque;

use larder_odf::Align;
use larder_odf::Applied;
use larder_odf::Bias;
use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::ListKind;
use larder_odf::ParagraphKind;
use larder_odf::PlacedOp;
use larder_odf::Position;
use larder_odf::Received;
use larder_odf::Region;
use larder_odf::Selection;
use larder_odf::Step;
use larder_odf::TextAuthority;
use larder_odf::TextChange;
use larder_odf::TextError;
use larder_odf::TextOp;
use larder_odf::TextProperties;
use larder_odf::TextRefusal;
use larder_odf::TextReplica;
use larder_odf::Undo;
use larder_odf::text_ops_after;

/// Changes made with their undo.
trait Make {
    fn apply_ops(&mut self, ops: &[TextOp]) -> Result<Applied, TextError>;
}

impl Make for Editor {
    fn apply_ops(&mut self, ops: &[TextOp]) -> Result<Applied, TextError> {
        self.apply(ops, Undo::Build)
    }
}

/// Changes sent without regions: one operation each, or ones that don't
/// move each other.
trait Take {
    fn take(&mut self, revision: u64, ops: Vec<TextOp>) -> Result<TextChange, TextRefusal>;
}

impl Take for TextAuthority {
    fn take(&mut self, revision: u64, ops: Vec<TextOp>) -> Result<TextChange, TextRefusal> {
        self.receive(revision, ops.into_iter().map(PlacedOp::from).collect())
    }
}

fn at(paragraph: usize, offset: usize) -> Position {
    Position::new(paragraph, offset)
}

fn caret(paragraph: usize, offset: usize) -> Selection {
    Selection::caret(at(paragraph, offset))
}

fn span(from: Position, to: Position) -> Selection {
    Selection {
        anchor: from,
        focus: to,
    }
}

fn bold() -> TextProperties {
    TextProperties {
        bold: Some(true),
        ..TextProperties::default()
    }
}

/// Four paragraphs: a heading, one with bold text and a link, two list
/// items.
fn letter() -> Editor {
    let mut editor = Editor::blank();
    editor.forget_history();
    editor
        .apply_ops(&[
            TextOp::Lines {
                at: caret(0, 0),
                text: "Dear friend\nThe plan is simple.\nFirst item\nSecond item".to_owned(),
            },
            TextOp::Kind {
                at: caret(0, 0),
                kind: ParagraphKind::Heading(1),
            },
            TextOp::Format {
                at: span(at(1, 4), at(1, 8)),
                change: bold(),
            },
            TextOp::Link {
                at: span(at(1, 12), at(1, 18)),
                href: Some("https://example.org/".to_owned()),
            },
            TextOp::List {
                at: span(at(2, 0), at(3, 0)),
                kind: ListKind::Bulleted,
            },
        ])
        .expect("written");
    editor
}

/// What the document shows: each paragraph's text, kind, alignment and
/// list, and each character's formatting and link.
fn seen(editor: &Editor) -> Vec<String> {
    (0..editor.paragraph_count())
        .map(|index| {
            let here = caret(index, 0);
            let mut line = format!(
                "{:?} {:?} {:?} {:?} {} |",
                editor.paragraph_text(index),
                editor.paragraph_kind(here),
                // No alignment shows as the start.
                editor.align_at(here).unwrap_or(Align::Start),
                editor.list_at(here),
                editor.list_depth(index),
            );
            for offset in 0..editor.paragraph_len(index) {
                let unit = span(at(index, offset), at(index, offset + 1));
                line.push_str(&format!(
                    " {:?}/{:?}",
                    editor.format_at(unit).bold,
                    editor.link_at(unit)
                ));
            }
            line
        })
        .collect()
}

#[test]
fn where_text_changed_is_found_and_followed() {
    let texts = |lines: &[&str]| {
        lines
            .iter()
            .map(|&line| line.to_owned())
            .collect::<Vec<_>>()
    };
    let before = texts(&["abc", "defg", "hi"]);
    assert_eq!(Region::between(&before, &before), None);
    // Typing.
    let typed = Region::between(&before, &texts(&["abc", "deXfg", "hi"])).expect("changed");
    assert_eq!(
        (typed.start, typed.removed, typed.made),
        (at(1, 2), at(1, 2), at(1, 3))
    );
    assert_eq!(typed.map(at(1, 4), Bias::Before), at(1, 5));
    assert_eq!(typed.map(at(1, 1), Bias::Before), at(1, 1));
    assert_eq!(typed.map(at(1, 2), Bias::Before), at(1, 2));
    assert_eq!(typed.map(at(1, 2), Bias::After), at(1, 3));
    assert_eq!(typed.map(at(2, 1), Bias::Before), at(2, 1));
    // Enter.
    let split = Region::between(&before, &texts(&["abc", "de", "fg", "hi"])).expect("changed");
    assert_eq!(split.map(at(1, 3), Bias::Before), at(2, 1));
    assert_eq!(split.map(at(2, 2), Bias::Before), at(3, 2));
    // Paragraphs joined, and a place in what went.
    let joined = Region::between(&before, &texts(&["abfg", "hi"])).expect("changed");
    assert_eq!(
        (joined.start, joined.removed, joined.made),
        (at(0, 2), at(1, 2), at(0, 2))
    );
    assert_eq!(joined.map(at(1, 0), Bias::Before), at(0, 2));
    assert_eq!(joined.map(at(1, 3), Bias::Before), at(0, 3));
    assert_eq!(joined.map(at(2, 1), Bias::Before), at(1, 1));
    // A new empty paragraph at the end.
    let added = Region::between(&before, &texts(&["abc", "defg", "hi", ""])).expect("changed");
    assert_eq!(added.map(at(2, 2), Bias::Before), at(2, 2));
    // UTF-16 units, as the editor counts.
    let wide = Region::between(&texts(&["a😀b"]), &texts(&["a😀Xb"])).expect("changed");
    assert_eq!(wide.start, at(0, 3));
}

#[test]
fn each_operation_is_undone_by_what_it_gives_back() {
    let tail = at(1, 19);
    let ops = [
        TextOp::Insert {
            at: caret(1, 6),
            text: "new ".to_owned(),
            format: Some(bold()),
        },
        TextOp::Insert {
            at: span(at(1, 2), at(1, 10)),
            text: "x\ny".to_owned(),
            format: None,
        },
        TextOp::Delete {
            at: span(at(0, 3), at(2, 2)),
        },
        TextOp::Delete {
            at: span(tail, at(1, 4)),
        },
        TextOp::Split { at: caret(1, 5) },
        TextOp::Split { at: caret(3, 0) },
        TextOp::Lines {
            at: span(at(1, 0), at(1, 3)),
            text: "one\ntwo\nthree".to_owned(),
        },
        TextOp::Format {
            at: span(at(0, 2), at(2, 3)),
            change: bold(),
        },
        TextOp::ClearFormat {
            at: span(at(1, 0), at(1, 19)),
        },
        TextOp::Link {
            at: span(at(1, 10), at(1, 15)),
            href: None,
        },
        TextOp::Kind {
            at: span(at(0, 0), at(1, 1)),
            kind: ParagraphKind::Quote,
        },
        TextOp::Align {
            at: caret(1, 0),
            align: Align::Center,
        },
        TextOp::List {
            at: span(at(1, 0), at(3, 0)),
            kind: ListKind::Numbered,
        },
        TextOp::Indent { at: caret(3, 0) },
        TextOp::Outdent { at: caret(2, 0) },
    ];
    for op in ops {
        let mut editor = letter();
        let start = seen(&editor);
        let paste = editor
            .copy_out(at(1, 0), at(2, 5))
            .expect("plain text copies");
        for op in [
            op.clone(),
            TextOp::Paste {
                at: caret(0, 4),
                paragraphs: paste,
            },
        ] {
            let mut editor = letter();
            let applied = editor
                .apply(std::slice::from_ref(&op), Undo::Build)
                .expect("made");
            assert_ne!(seen(&editor), start, "{op:?} changed something");
            let undo = applied.undo.expect("undoable");
            let undo: Vec<TextOp> = undo.into_iter().map(|placed| placed.op).collect();
            editor.apply(&undo, Undo::Skip).expect("undone");
            assert_eq!(seen(&editor), start, "{op:?} undone");
        }
        editor.apply_ops(&[op]).expect("made");
    }
}

#[test]
fn a_change_is_made_whole_or_not_at_all() {
    let mut editor = letter();
    let start = seen(&editor);
    let refused = editor.apply_ops(&[
        TextOp::Insert {
            at: caret(0, 0),
            text: "made first".to_owned(),
            format: None,
        },
        TextOp::Kind {
            at: caret(0, 0),
            kind: ParagraphKind::Heading(9),
        },
    ]);
    assert_eq!(refused, Err(TextError::BadOp));
    assert_eq!(seen(&editor), start);
    let tables = editor.apply_ops(&[TextOp::Table {
        at: caret(0, 0),
        rows: 2,
        columns: 2,
    }]);
    assert_eq!(tables.expect("made").undo, None, "a table isn't undone");
}

#[test]
fn operations_round_trip_as_cbor() {
    let editor = letter();
    let ops = vec![
        TextOp::Insert {
            at: caret(0, 1),
            text: "é😀".to_owned(),
            format: Some(bold()),
        },
        TextOp::Paste {
            at: span(at(1, 0), at(2, 2)),
            paragraphs: editor.copy_out(at(1, 0), at(3, 4)).expect("copied"),
        },
        TextOp::Kind {
            at: caret(0, 0),
            kind: ParagraphKind::Heading(2),
        },
    ];
    let mut bytes = Vec::new();
    ciborium::into_writer(&ops, &mut bytes).expect("written");
    let back: Vec<TextOp> = ciborium::from_reader(bytes.as_slice()).expect("read");
    assert_eq!(back, ops);
}

#[test]
fn the_server_moves_late_changes_and_refuses_lost_ones() {
    let mut server = TextAuthority::new(letter());
    let first = server
        .take(
            0,
            vec![TextOp::Insert {
                at: caret(1, 0),
                text: "Well. ".to_owned(),
                format: None,
            }],
        )
        .expect("made");
    assert_eq!(first.revision, 1);
    // Made on revision 0, after "The": moved past what came before it.
    let late = server
        .take(
            0,
            vec![TextOp::Insert {
                at: caret(1, 3),
                text: "!".to_owned(),
                format: None,
            }],
        )
        .expect("moved");
    assert_eq!(
        late.ops,
        [TextOp::Insert {
            at: caret(1, 9),
            text: "!".to_owned(),
            format: None,
        }]
    );
    assert_eq!(
        server.editor().paragraph_text(1),
        "Well. The! plan is simple."
    );
    assert_eq!(server.since(0).map(|changes| changes.len()), Some(2));
    assert_eq!(
        server.take(9, vec![TextOp::Split { at: caret(0, 0) }]),
        Err(TextRefusal::Behind)
    );
    assert_eq!(server.take(2, Vec::new()), Err(TextRefusal::BadChange));
    let huge = TextOp::Insert {
        at: caret(0, 0),
        text: "x".repeat(2 << 20),
        format: None,
    };
    assert_eq!(
        server.take(2, vec![huge]),
        Err(TextRefusal::Failed(TextError::TooLarge))
    );
    assert_eq!(server.revision(), 2);
}

#[test]
fn a_browsers_later_edits_follow_others_past_its_own() {
    let mut replica = TextReplica::new(letter(), 0);
    replica
        .edit(vec![TextOp::Split { at: caret(1, 4) }], Step::New)
        .expect("made");
    let sent = replica.outgoing().expect("sent");
    assert_eq!(sent.0, 0);
    // "plan" is now at the start of paragraph 2.
    replica
        .edit(
            vec![TextOp::Insert {
                at: caret(2, 4),
                text: "s".to_owned(),
                format: None,
            }],
            Step::New,
        )
        .expect("made");
    // Someone else typed at the start of "The plan…", before the split.
    let theirs = TextChange {
        revision: 1,
        ops: vec![TextOp::Insert {
            at: caret(1, 0),
            text: "So: ".to_owned(),
            format: None,
        }],
    };
    replica
        .confirm(&theirs, Received::Others)
        .expect("followed");
    assert_eq!(replica.view().paragraph_text(1), "So: The ");
    assert_eq!(replica.view().paragraph_text(2), "plans is simple.");
}

#[test]
fn own_undo_leaves_others_edits() {
    let mut server = TextAuthority::new(letter());
    let mut mine = TextReplica::new(letter(), 0);
    mine.edit(
        vec![TextOp::Insert {
            at: caret(1, 19),
            text: " Mine.".to_owned(),
            format: None,
        }],
        Step::New,
    )
    .expect("made");
    let (revision, ops) = mine.outgoing().expect("sent");
    let own = server.receive(revision, ops).expect("made");
    mine.confirm(&own, Received::Own).expect("confirmed");
    let theirs = server
        .take(
            0,
            vec![TextOp::Insert {
                at: caret(1, 0),
                text: "Theirs. ".to_owned(),
                format: None,
            }],
        )
        .expect("made");
    mine.confirm(&theirs, Received::Others).expect("followed");
    assert!(mine.undo());
    let (revision, ops) = mine.outgoing().expect("sent");
    let undo = server.receive(revision, ops).expect("made");
    mine.confirm(&undo, Received::Own).expect("confirmed");
    assert_eq!(
        server.editor().paragraph_text(1),
        "Theirs. The plan is simple."
    );
    assert_eq!(
        mine.view().paragraph_texts(),
        server.editor().paragraph_texts()
    );
}

struct Random(u64);

impl Random {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(most.max(1)).expect("small")).expect("small")
    }

    fn place(&mut self, view: &Editor) -> Position {
        let paragraph = self.below(view.paragraph_count());
        at(paragraph, self.below(view.paragraph_len(paragraph) + 1))
    }
}

/// A change someone might make on `view`.
fn random_change(random: &mut Random, view: &Editor) -> Vec<TextOp> {
    let here = Selection::caret(random.place(view));
    let range = span(random.place(view), random.place(view));
    let op = match random.below(15) {
        0..=3 => TextOp::Insert {
            at: here,
            text: ["a", "bc", "é😀", "x y"][random.below(4)].to_owned(),
            format: (random.below(3) == 0).then(bold),
        },
        4 | 5 => TextOp::Delete { at: range },
        6 => TextOp::Split { at: here },
        7 => TextOp::Format {
            at: range,
            change: bold(),
        },
        8 => TextOp::Kind {
            at: range,
            kind: [
                ParagraphKind::Normal,
                ParagraphKind::Heading(2),
                ParagraphKind::Quote,
            ][random.below(3)],
        },
        9 => TextOp::List {
            at: range,
            kind: ListKind::Bulleted,
        },
        10 => TextOp::Indent { at: here },
        11 => TextOp::Align {
            at: range,
            align: Align::Center,
        },
        12 => TextOp::Lines {
            at: range,
            text: "one\ntwo".to_owned(),
        },
        14 => TextOp::Picture {
            at: range,
            bytes: png(40),
            title: "A box".to_owned(),
        },
        _ => {
            let (start, end) = range.ordered();
            match view.copy_out(start, end) {
                Some(paragraphs) => TextOp::Paste {
                    at: here,
                    paragraphs,
                },
                None => TextOp::Split { at: here },
            }
        }
    };
    vec![op]
}

/// What reaches a browser.
enum Message {
    Confirmed(TextChange, usize),
    Refused,
}

/// One browser: its copy and what reaches it, in order.
struct Browser {
    replica: TextReplica,
    inbox: VecDeque<Message>,
}

/// Several browsers and the server, changes and messages crossing in
/// any order a network allows; at the end every copy is the server's.
fn edit_together(seed: u64, browsers: usize, steps: u32) {
    let start = letter();
    let mut random = Random(seed);
    let mut server = TextAuthority::new(start.clone());
    let mut people: Vec<Browser> = (0..browsers)
        .map(|_| Browser {
            replica: TextReplica::new(start.clone(), 0),
            inbox: VecDeque::new(),
        })
        .collect();
    let mut to_server: VecDeque<(usize, u64, Vec<PlacedOp>)> = VecDeque::new();
    let send = |people: &mut Vec<Browser>, to_server: &mut VecDeque<_>, who: usize| {
        if let Some((revision, ops)) = people[who].replica.outgoing() {
            to_server.push_back((who, revision, ops));
        }
    };
    let serve = |server: &mut TextAuthority,
                 people: &mut Vec<Browser>,
                 to_server: &mut VecDeque<(usize, u64, Vec<PlacedOp>)>| {
        let Some((who, revision, ops)) = to_server.pop_front() else {
            return;
        };
        match server.receive(revision, ops) {
            Ok(change) => {
                for person in people.iter_mut() {
                    person
                        .inbox
                        .push_back(Message::Confirmed(change.clone(), who));
                }
            }
            Err(TextRefusal::Behind) => panic!("the log keeps enough"),
            Err(_) => people[who].inbox.push_back(Message::Refused),
        }
    };
    let deliver = |people: &mut Vec<Browser>, who: usize| {
        let Some(message) = people[who].inbox.pop_front() else {
            return;
        };
        let replica = &mut people[who].replica;
        match message {
            Message::Confirmed(change, author) => {
                let whose = if author == who {
                    Received::Own
                } else {
                    Received::Others
                };
                replica
                    .confirm(&change, whose)
                    .unwrap_or_else(|error| panic!("seed {seed}: a copy can't follow: {error:?}"));
            }
            Message::Refused => replica.refused(),
        }
    };
    for step in 0..steps {
        if step == steps / 2 {
            // Someone joins from the server's copy as saved.
            people.push(Browser {
                replica: TextReplica::new(
                    Editor::open(
                        &server.editor().to_bytes().expect("saved"),
                        &Limits::default(),
                    )
                    .expect("opens"),
                    server.revision(),
                ),
                inbox: VecDeque::new(),
            });
        }
        let who = random.below(people.len());
        match random.below(10) {
            0..=3 => {
                let replica = &mut people[who].replica;
                match random.below(10) {
                    // An undo or redo that can't be made isn't.
                    0 => {
                        let _ = replica.undo();
                    }
                    1 => {
                        let _ = replica.redo();
                    }
                    _ => {
                        let ops = random_change(&mut random, replica.view());
                        // A change the copy can't make isn't made.
                        let _ = replica.edit(ops, Step::New);
                    }
                }
                send(&mut people, &mut to_server, who);
            }
            4..=6 => serve(&mut server, &mut people, &mut to_server),
            _ => {
                deliver(&mut people, who);
                send(&mut people, &mut to_server, who);
            }
        }
    }
    // Everything still on its way arrives.
    loop {
        let quiet = to_server.is_empty() && people.iter().all(|person| person.inbox.is_empty());
        if quiet {
            break;
        }
        serve(&mut server, &mut people, &mut to_server);
        for who in 0..people.len() {
            while !people[who].inbox.is_empty() {
                deliver(&mut people, who);
            }
            send(&mut people, &mut to_server, who);
        }
    }
    let expected = server.editor().to_bytes().expect("written");
    assert!(server.revision() > 10, "seed {seed}: changes were made");
    for (who, person) in people.iter().enumerate() {
        assert!(!person.replica.unconfirmed(), "seed {seed}: {who} is done");
        assert_eq!(person.replica.revision(), server.revision(), "seed {seed}");
        assert_eq!(
            person.replica.confirmed().paragraph_texts(),
            server.editor().paragraph_texts(),
            "seed {seed}: {who}'s text"
        );
        assert!(
            person.replica.confirmed().to_bytes().expect("written") == expected,
            "seed {seed}: {who}'s copy is the server's"
        );
    }
}

#[test]
fn copies_edited_together_end_the_same() {
    for seed in 1..=12 {
        edit_together(seed * 7919, 3, 300);
    }
}

#[test]
fn places_follow_every_region_in_turn() {
    let mut editor = letter();
    let applied = editor
        .apply_ops(&[
            TextOp::Split { at: caret(0, 4) },
            TextOp::Insert {
                at: caret(2, 0),
                text: "Hello. ".to_owned(),
                format: None,
            },
        ])
        .expect("made");
    assert_eq!(applied.regions.len(), 2);
    let regions: Vec<Region> = applied.regions.into_iter().flatten().collect();
    let moved = text_ops_after(
        vec![PlacedOp::from(TextOp::Delete {
            at: span(at(1, 4), at(1, 8)),
        })],
        &regions,
    );
    assert_eq!(
        moved,
        [PlacedOp::from(TextOp::Delete {
            at: span(at(2, 11), at(2, 15)),
        })]
    );
}

fn typed(paragraph: usize, offset: usize, text: &str) -> TextOp {
    TextOp::Insert {
        at: caret(paragraph, offset),
        text: text.to_owned(),
        format: None,
    }
}

#[test]
fn keys_typed_in_one_change_stay_together() {
    // Each key is made after the one before it: moved through another's
    // typing, all three move alike.
    let mut start = Editor::blank();
    start
        .apply_ops(&[typed(0, 0, "0123456789XYZ")])
        .expect("written");
    let mut server = TextAuthority::new(start.clone());
    let mut mine = TextReplica::new(start, 0);
    mine.edit(vec![typed(0, 10, "a")], Step::New)
        .expect("typed");
    mine.edit(vec![typed(0, 11, "b"), typed(0, 12, "c")], Step::New)
        .expect("typed");
    let (revision, ops) = mine.outgoing().expect("sent");
    let theirs = server.take(0, vec![typed(0, 11, "QQ")]).expect("made");
    mine.confirm(&theirs, Received::Others).expect("followed");
    assert_eq!(mine.view().paragraph_text(0), "0123456789abcXQQYZ");
    let own = server.receive(revision, ops).expect("made");
    mine.confirm(&own, Received::Own).expect("confirmed");
    assert_eq!(server.editor().paragraph_text(0), "0123456789abcXQQYZ");
    assert_eq!(mine.confirmed().paragraph_text(0), "0123456789abcXQQYZ");
}

#[test]
fn unsafe_links_and_endless_lines_are_refused() {
    let mut editor = letter();
    for op in [
        TextOp::Link {
            at: span(at(1, 0), at(1, 3)),
            href: Some("javascript:alert(1)".to_owned()),
        },
        TextOp::Lines {
            at: caret(0, 0),
            text: "\n".repeat(20_000),
        },
    ] {
        assert!(editor.apply_ops(&[op]).is_err());
    }
    let many: Vec<TextOp> = (0..2)
        .map(|_| TextOp::Lines {
            at: caret(0, 0),
            text: "\n".repeat(6_000),
        })
        .collect();
    assert_eq!(
        editor.apply_ops(&many).map(|_| ()),
        Err(TextError::TooLarge)
    );
    let lists: Vec<TextOp> = (0..2)
        .map(|_| TextOp::Lines {
            at: caret(0, 0),
            text: "\n".repeat(1_500),
        })
        .chain([TextOp::List {
            at: span(at(0, 0), at(2_900, 0)),
            kind: ListKind::Bulleted,
        }])
        .collect();
    assert_eq!(
        editor.apply_ops(&lists).map(|_| ()),
        Err(TextError::TooLarge)
    );
    assert_eq!(editor.paragraph_count(), 4, "nothing was made");
}

#[test]
fn the_server_keeps_a_bounded_log() {
    let mut server = TextAuthority::new(letter());
    let big = "x".repeat(1 << 20);
    for _ in 0..70 {
        server
            .take(
                server.revision(),
                vec![
                    typed(0, 0, &big),
                    TextOp::Delete {
                        at: span(at(0, 0), at(0, 1 << 20)),
                    },
                ],
            )
            .expect("made");
    }
    assert_eq!(server.editor().paragraph_text(0), "Dear friend");
    assert!(server.since(server.revision() - 1).is_some());
    assert!(server.since(0).is_none(), "the oldest went");
}

#[test]
fn regions_end_between_characters() {
    let texts = |line: &str| vec![line.to_owned()];
    let changed = Region::between(&texts("a😀b"), &texts("a😁b")).expect("changed");
    assert_eq!(
        (changed.start, changed.removed, changed.made),
        (at(0, 1), at(0, 3), at(0, 3))
    );
}

#[test]
fn undo_goes_back_a_hundred_changes() {
    let mut replica = TextReplica::new(letter(), 0);
    for _ in 0..150 {
        replica
            .edit(vec![typed(0, 0, "x")], Step::New)
            .expect("typed");
    }
    let mut undone = 0;
    while replica.undo() {
        undone += 1;
    }
    assert_eq!(undone, 100);
}

#[test]
fn places_past_the_end_keep_their_order() {
    // Without the clamp keeping order, (9, 3) went after (12, 0) and
    // formatting panicked: any writer could stop the server.
    let mut server = TextAuthority::new(letter());
    for op in [
        TextOp::Format {
            at: span(at(9, 3), at(12, 0)),
            change: bold(),
        },
        TextOp::Delete {
            at: span(at(3, 99), at(40, 0)),
        },
        TextOp::Link {
            at: span(at(12, 0), at(9, 3)),
            href: Some("https://example.org/".to_owned()),
        },
    ] {
        server.take(server.revision(), vec![op]).expect("made");
    }
    assert_eq!(server.editor().paragraph_count(), 4);
}

/// The 40 × 20 PNG of the picture fixture, and the same claiming to be
/// `width` pixels wide (only its header is read for its size).
fn png(width: u32) -> Vec<u8> {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-picture.odt"
    ))
    .expect("the fixture reads");
    let mut png = larder_odf::Package::read_entry(
        &bytes,
        &Limits::default(),
        "Pictures/100000000000002800000014E8C38C47.png",
    )
    .expect("it reads")
    .expect("the picture is there");
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png
}

#[test]
fn a_picture_goes_in_place_and_clears_the_undo_steps() {
    let mut editor = letter();
    let applied = editor
        .apply_ops(&[TextOp::Picture {
            at: span(at(1, 0), at(1, 4)),
            bytes: png(40),
            title: "A box".to_owned(),
        }])
        .expect("made");
    // The covered text is gone; the picture takes its place, as the
    // object replacement character, and the paragraph keeps its rest.
    assert_eq!(editor.paragraph_text(1), "￼plan is simple.");
    // The region takes in the operation's selection, so the places
    // after it shift on every copy.
    assert!(applied.regions[0].is_some());
    // Like a table, it is not undone: the undo steps before it go.
    assert!(applied.undo.is_none());
    let replica = TextReplica::new(editor, 0);
    assert!(!replica.can_undo());
}

#[test]
fn pictures_that_are_not_pictures_or_too_big_are_refused() {
    let mut editor = letter();
    assert_eq!(
        editor
            .apply_ops(&[TextOp::Picture {
                at: caret(0, 0),
                bytes: b"<svg/>".to_vec(),
                title: String::new(),
            }])
            .map(|_| ()),
        Err(TextError::BadOp)
    );
    let too_big: Vec<u8> = png(40)
        .into_iter()
        .cycle()
        .take(larder_odf::MAX_PICTURE_BYTES + 1)
        .collect();
    assert_eq!(
        editor
            .apply_ops(&[TextOp::Picture {
                at: caret(0, 0),
                bytes: too_big,
                title: String::new(),
            }])
            .map(|_| ()),
        Err(TextError::TooLarge)
    );
    assert_eq!(editor.paragraph_count(), 4, "nothing was made");
}

#[test]
fn a_refused_undo_keeps_its_step() {
    let mut replica = TextReplica::new(letter(), 0);
    // Fill the changes waiting to their cap, one character each, at the
    // end of the last paragraph.
    let chars: Vec<String> = (0..larder_odf::MAX_WAITING_OPS)
        .map(|i| {
            char::from_u32(0x4E00 + i as u32)
                .expect("a character")
                .to_string()
        })
        .collect();
    for ch in &chars {
        let last = replica.view().paragraph_count() - 1;
        let end = replica.view().paragraph_text(last).chars().count();
        replica
            .edit(
                vec![TextOp::Insert {
                    at: caret(last, end),
                    text: ch.clone(),
                    format: None,
                }],
                Step::New,
            )
            .expect("made");
    }
    // The waiting changes are at the cap: the undo can't be made. Its
    // step stays, not lost.
    assert!(!replica.undo());
    // Drain the waiting changes, as the server confirms them one batch
    // at a time.
    while let Some((revision, ops)) = replica.outgoing() {
        let change = TextChange {
            revision: revision + 1,
            ops: ops.into_iter().map(|placed| placed.op).collect(),
        };
        replica.confirm(&change, Received::Own).expect("confirmed");
    }
    // The step is still there and now it is made: the last character
    // inserted is gone, the others stay.
    assert!(replica.undo());
    let last = replica.view().paragraph_count() - 1;
    let mut expected = String::from("Second item");
    for ch in &chars[..chars.len() - 1] {
        expected.push_str(ch);
    }
    assert_eq!(
        replica.view().paragraph_text(last),
        expected,
        "the last character is undone, the others stay"
    );
}
