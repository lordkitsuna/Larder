//! Spreadsheet operations for editing together (D-108): what each does
//! and undoes, how places move, and copies ending the same.

use std::collections::VecDeque;

use larder_odf::Bands;
use larder_odf::CellFormat;
use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Confirmed;
use larder_odf::Fill;
use larder_odf::Limits;
use larder_odf::MAX_BAND_RUNS;
use larder_odf::MAX_RANGE_EDIT_CELLS;
use larder_odf::NumberFormat;
use larder_odf::Pasted;
use larder_odf::Received;
use larder_odf::Refusal;
use larder_odf::SharedBand;
use larder_odf::SharedClip;
use larder_odf::SheetAuthority;
use larder_odf::SheetOp;
use larder_odf::SheetReplica;
use larder_odf::SortOrder;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::Step;
use larder_odf::ops_after;

const BUDGET: &[u8] = include_bytes!("fixtures/libreoffice-budget.ods");

/// Now, as the copies work formulas out.
const NOW: f64 = 45_000.5;

fn budget() -> Spreadsheet {
    Spreadsheet::open(BUDGET, &Limits::default()).expect("the fixture opens")
}

fn range(row: u32, column: u32, rows: u32, columns: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

/// What a cell holds and shows, its formats by value.
type Seen = (
    u32,
    u32,
    CellValue,
    Option<String>,
    CellFormat,
    Option<NumberFormat>,
);

/// Each sheet's name, merges and what its used cells hold.
fn seen(book: &Spreadsheet) -> Vec<(String, Vec<CellRange>, Vec<Seen>)> {
    book.sheets()
        .enumerate()
        .map(|(index, sheet)| {
            let used = sheet.used();
            let mut cells = Vec::new();
            for row in 0..used.rows.max(8) {
                for column in 0..used.columns.max(6) {
                    let cell = sheet.cell(row, column);
                    let mut format = book.cell_format(index, row, column);
                    format.cell.data_style = None;
                    cells.push((
                        row,
                        column,
                        cell.value,
                        cell.formula,
                        format,
                        book.number_format(index, row, column).cloned(),
                    ));
                }
            }
            (sheet.name().to_owned(), sheet.merges(), cells)
        })
        .collect()
}

/// The cells where `left` and `right` differ, to read.
fn differences(left: &Spreadsheet, right: &Spreadsheet) -> Vec<String> {
    let (left, right) = (seen(left), seen(right));
    if left.len() != right.len() {
        return vec![format!("{} sheets, {} sheets", left.len(), right.len())];
    }
    let mut found = Vec::new();
    for ((left_name, left_merges, left_cells), (right_name, right_merges, right_cells)) in
        left.iter().zip(&right)
    {
        if left_name != right_name {
            found.push(format!("sheet {left_name} / {right_name}"));
        }
        if left_merges != right_merges {
            found.push(format!(
                "{left_name}: merges {left_merges:?} / {right_merges:?}"
            ));
        }
        for (one, other) in left_cells.iter().zip(right_cells) {
            if one != other {
                found.push(format!("{one:?}\n   {other:?}"));
            }
        }
        if left_cells.len() != right_cells.len() {
            found.push(format!(
                "{left_name}: {} cells, {}",
                left_cells.len(),
                right_cells.len()
            ));
        }
    }
    found.truncate(4);
    found
}

#[test]
fn each_operation_is_undone_by_what_it_gives_back() {
    let start = budget();
    let number = start
        .number_format(0, 1, 1)
        .expect("the cost has a format")
        .clone();
    let mut bold = CellFormat::default();
    bold.text.bold = Some(true);
    let clip = start
        .share_range(0, range(0, 0, 2, 3), Pasted::All)
        .expect("copied");
    let ops = [
        SheetOp::Enter {
            sheet: 0,
            row: 1,
            column: 1,
            text: "99".to_owned(),
        },
        SheetOp::PasteText {
            sheet: 0,
            row: 5,
            column: 0,
            rows: vec![vec!["a".to_owned(), "=1+1".to_owned()]],
        },
        SheetOp::Paste {
            sheet: 0,
            row: 6,
            column: 2,
            clip,
        },
        SheetOp::Fill {
            sheet: 0,
            range: range(1, 1, 3, 1),
            fill: Fill::Down,
        },
        SheetOp::Clear {
            sheet: 0,
            range: range(0, 0, 3, 2),
        },
        SheetOp::Sort {
            sheet: 0,
            range: range(1, 0, 2, 4),
            key: 1,
            order: SortOrder::Descending,
        },
        SheetOp::Format {
            sheet: 0,
            range: range(0, 0, 2, 2),
            format: bold,
        },
        SheetOp::NumberFormat {
            sheet: 0,
            range: range(1, 3, 2, 1),
            format: number,
        },
        SheetOp::Merge {
            sheet: 0,
            range: range(6, 0, 2, 2),
        },
        SheetOp::Unmerge {
            sheet: 0,
            row: 3,
            column: 1,
        },
        SheetOp::InsertBands {
            sheet: 0,
            bands: Bands::Rows,
            at: 1,
            count: 2,
        },
        SheetOp::DeleteBands {
            sheet: 0,
            bands: Bands::Rows,
            at: 1,
            count: 2,
        },
        SheetOp::DeleteBands {
            sheet: 0,
            bands: Bands::Columns,
            at: 1,
            count: 1,
        },
        SheetOp::AddSheet {
            index: 1,
            name: "Plans".to_owned(),
        },
        SheetOp::RenameSheet {
            index: 1,
            name: "Thoughts".to_owned(),
        },
        SheetOp::MoveSheet { from: 0, to: 1 },
        SheetOp::DeleteSheet { index: 1 },
    ];
    for op in ops {
        let mut book = budget();
        let undo = book
            .apply(std::slice::from_ref(&op), NOW)
            .unwrap_or_else(|error| panic!("{op:?}: {error}"))
            .unwrap_or_else(|| panic!("{op:?} can be undone"));
        assert_ne!(seen(&book), seen(&start), "{op:?} changes something");
        book.apply(&undo, NOW)
            .unwrap_or_else(|error| panic!("{op:?} undone: {error}"));
        assert_eq!(
            differences(&book, &start),
            Vec::<String>::new(),
            "{op:?} undone"
        );
    }
    // A delete's undo carries the sheet back where it was (D-111
    // amends D-108).
    let mut book = budget();
    let undo = book
        .apply(&[SheetOp::DeleteSheet { index: 1 }], NOW)
        .expect("deleted")
        .expect("a delete can be undone");
    assert!(
        undo.first()
            .is_some_and(|op| matches!(op, SheetOp::RestoreSheet { index: 1, .. })),
        "{undo:?} restores the sheet"
    );
    // A sheet too big to carry: its delete can't be undone, as before.
    // Two columns of the most a fill takes, past the most a copy takes.
    let mut big = budget();
    big.apply(
        &[
            SheetOp::Enter {
                sheet: 1,
                row: 0,
                column: 0,
                text: "x".to_owned(),
            },
            SheetOp::Fill {
                sheet: 1,
                range: range(0, 0, MAX_RANGE_EDIT_CELLS as u32, 1),
                fill: Fill::Down,
            },
            SheetOp::Enter {
                sheet: 1,
                row: 0,
                column: 1,
                text: "y".to_owned(),
            },
            SheetOp::Fill {
                sheet: 1,
                range: range(0, 1, MAX_RANGE_EDIT_CELLS as u32, 1),
                fill: Fill::Down,
            },
        ],
        NOW,
    )
    .expect("filled");
    assert_eq!(
        big.apply(&[SheetOp::DeleteSheet { index: 1 }], NOW),
        Ok(None)
    );
}

#[test]
fn a_restore_too_big_to_carry_is_refused() {
    let empty = SharedClip {
        row: 0,
        column: 0,
        what: Pasted::All,
        cells: vec![],
    };
    let restore = |rows: Vec<SharedBand>, merges: Vec<CellRange>| SheetOp::RestoreSheet {
        index: 0,
        name: "Back".to_owned(),
        cells: empty.clone(),
        rows,
        columns: vec![],
        merges,
    };
    let mut server = SheetAuthority::new(budget());
    // More runs than bands hold.
    let runs = (0..=MAX_BAND_RUNS)
        .map(|_| SharedBand {
            count: 0,
            size: None,
            cell: None,
        })
        .collect();
    assert!(matches!(
        server.receive(0, vec![restore(runs, vec![])], NOW),
        Err(Refusal::Failed(_))
    ));
    // More merges than the cells a restore carries allow: every merge
    // covers at least two of them.
    let most = u32::try_from(MAX_RANGE_EDIT_CELLS / 2).expect("small");
    let merges = (0..=most).map(|row| range(row, 0, 2, 1)).collect();
    assert!(matches!(
        server.receive(0, vec![restore(vec![], merges)], NOW),
        Err(Refusal::Failed(_))
    ));
}

#[test]
fn a_change_is_made_whole_or_not_at_all() {
    let mut book = budget();
    let ops = [
        SheetOp::Enter {
            sheet: 0,
            row: 0,
            column: 0,
            text: "changed".to_owned(),
        },
        SheetOp::RenameSheet {
            index: 7,
            name: "Nowhere".to_owned(),
        },
    ];
    assert!(book.apply(&ops, NOW).is_err());
    assert_eq!(seen(&book), seen(&budget()));
}

#[test]
fn places_follow_rows_columns_and_sheets() {
    let enter = |sheet, row, column| SheetOp::Enter {
        sheet,
        row,
        column,
        text: "x".to_owned(),
    };
    let rows = |shift: fn(usize, u32, u32) -> SheetOp, at, count| shift(0, at, count);
    let insert = |sheet, at, count| SheetOp::InsertBands {
        sheet,
        bands: Bands::Rows,
        at,
        count,
    };
    let delete = |sheet, at, count| SheetOp::DeleteBands {
        sheet,
        bands: Bands::Rows,
        at,
        count,
    };
    // Rows inserted above push a cell down; deleted ones pull it up or
    // take it away.
    assert_eq!(enter(0, 5, 2).after(&rows(insert, 2, 3)), [enter(0, 8, 2)]);
    assert_eq!(enter(0, 5, 2).after(&rows(insert, 6, 3)), [enter(0, 5, 2)]);
    assert_eq!(enter(0, 5, 2).after(&rows(delete, 1, 2)), [enter(0, 3, 2)]);
    assert!(enter(0, 5, 2).after(&rows(delete, 4, 2)).is_empty());
    // Another sheet's rows change nothing here.
    assert_eq!(enter(1, 5, 2).after(&insert(0, 0, 3)), [enter(1, 5, 2)]);
    // A range grows by rows inserted inside it, shrinks by those deleted.
    let clear = |row, rows| SheetOp::Clear {
        sheet: 0,
        range: range(row, 0, rows, 2),
    };
    assert_eq!(clear(2, 4).after(&insert(0, 3, 2)), [clear(2, 6)]);
    assert_eq!(clear(2, 4).after(&delete(0, 1, 2)), [clear(1, 3)]);
    assert!(clear(2, 4).after(&delete(0, 0, 10)).is_empty());
    // Rows deleted around new ones leave the new ones.
    assert_eq!(
        delete(0, 2, 4).after(&insert(0, 4, 3)),
        [delete(0, 7, 2), delete(0, 2, 2)]
    );
    // Two deletes over the same rows delete them once.
    assert_eq!(delete(0, 2, 4).after(&delete(0, 4, 4)), [delete(0, 2, 2)]);
    // Sheets: added before, deleted, moved.
    let add = SheetOp::AddSheet {
        index: 0,
        name: "New".to_owned(),
    };
    assert_eq!(enter(1, 0, 0).after(&add), [enter(2, 0, 0)]);
    assert!(
        enter(1, 0, 0)
            .after(&SheetOp::DeleteSheet { index: 1 })
            .is_empty()
    );
    assert_eq!(
        enter(2, 0, 0).after(&SheetOp::DeleteSheet { index: 1 }),
        [enter(1, 0, 0)]
    );
    assert_eq!(
        enter(0, 0, 0).after(&SheetOp::MoveSheet { from: 0, to: 2 }),
        [enter(2, 0, 0)]
    );
    assert_eq!(
        enter(1, 0, 0).after(&SheetOp::MoveSheet { from: 0, to: 2 }),
        [enter(0, 0, 0)]
    );
    // A restore waits for its gap: it moves with the sheets around it,
    // and a delete never takes it away.
    let restore = |index: usize| SheetOp::RestoreSheet {
        index,
        name: "Old".to_owned(),
        cells: SharedClip {
            row: 0,
            column: 0,
            what: Pasted::All,
            cells: vec![],
        },
        rows: vec![],
        columns: vec![],
        merges: vec![],
    };
    assert_eq!(restore(2).after(&add), [restore(3)]);
    assert_eq!(
        restore(2).after(&SheetOp::DeleteSheet { index: 0 }),
        [restore(1)]
    );
    assert_eq!(
        restore(2).after(&SheetOp::DeleteSheet { index: 2 }),
        [restore(2)]
    );
    assert_eq!(
        restore(2).after(&SheetOp::MoveSheet { from: 0, to: 2 }),
        [restore(1)]
    );
    // Through several, in order.
    assert_eq!(
        ops_after(vec![enter(0, 5, 0)], &[insert(0, 0, 1), delete(0, 0, 3)]),
        [enter(0, 3, 0)]
    );
}

#[test]
fn operations_round_trip_as_cbor() {
    let book = budget();
    let clip = book
        .share_range(0, range(0, 0, 4, 4), Pasted::All)
        .expect("copied");
    let mut ops = vec![
        SheetOp::Paste {
            sheet: 0,
            row: 3,
            column: 1,
            clip,
        },
        SheetOp::NumberFormat {
            sheet: 0,
            range: range(0, 0, 1, 1),
            format: book.number_format(0, 1, 1).expect("formatted").clone(),
        },
        SheetOp::DeleteBands {
            sheet: 1,
            bands: Bands::Columns,
            at: 0,
            count: 2,
        },
    ];
    // A delete's undo, carrying the sheet back with everything it held.
    let mut gone = budget();
    let undo = gone
        .apply(&[SheetOp::DeleteSheet { index: 1 }], NOW)
        .expect("deleted")
        .expect("a delete can be undone");
    ops.extend(undo);
    let mut bytes = Vec::new();
    ciborium::into_writer(&ops, &mut bytes).expect("written");
    let back: Vec<SheetOp> = ciborium::from_reader(bytes.as_slice()).expect("read");
    assert_eq!(back, ops);
}

#[test]
fn a_paste_carries_its_formats_whatever_the_styles_are_called() {
    let mut source = budget();
    let mut bold = CellFormat::default();
    bold.text.bold = Some(true);
    bold.cell.background = Some("#ffee00".to_owned());
    source
        .format_range(0, range(0, 0, 1, 1), &bold)
        .expect("formatted");
    let clip = source
        .share_range(0, range(0, 0, 2, 2), Pasted::All)
        .expect("copied");
    // A copy whose styles were made in another order.
    let mut other = budget();
    let mut italic = CellFormat::default();
    italic.text.italic = Some(true);
    other
        .format_range(0, range(5, 5, 1, 1), &italic)
        .expect("formatted");
    other
        .apply(
            &[SheetOp::Paste {
                sheet: 0,
                row: 8,
                column: 0,
                clip,
            }],
            NOW,
        )
        .expect("pasted");
    let format = other.cell_format(0, 8, 0);
    assert_eq!(format.text.bold, Some(true));
    assert_eq!(format.cell.background.as_deref(), Some("#ffee00"));
    assert_ne!(format.text.italic, Some(true));
    assert_eq!(
        other.sheets().next().expect("a sheet").cell(8, 0).value,
        CellValue::Text("Item".to_owned())
    );
    let cost = other
        .number_format(0, 9, 1)
        .expect("the cost's format came");
    assert_eq!(Some(cost), source.number_format(0, 1, 1));
}

#[test]
fn the_server_moves_late_changes_and_refuses_lost_ones() {
    let mut server = SheetAuthority::new(budget());
    let insert = SheetOp::InsertBands {
        sheet: 0,
        bands: Bands::Rows,
        at: 0,
        count: 1,
    };
    let first = server.receive(0, vec![insert], NOW).expect("made");
    assert_eq!(first.revision, 1);
    // Made on revision 0: its cell moved down by the row inserted.
    let late = server
        .receive(
            0,
            vec![SheetOp::Enter {
                sheet: 0,
                row: 1,
                column: 1,
                text: "7".to_owned(),
            }],
            NOW,
        )
        .expect("made");
    assert_eq!(
        late.ops,
        [SheetOp::Enter {
            sheet: 0,
            row: 2,
            column: 1,
            text: "7".to_owned()
        }]
    );
    assert_eq!(
        server
            .spreadsheet()
            .sheets()
            .next()
            .expect("a sheet")
            .cell(2, 1)
            .value,
        CellValue::Number(7.0)
    );
    assert_eq!(server.receive(5, Vec::new(), NOW), Err(Refusal::BadChange));
    let enter = SheetOp::Enter {
        sheet: 0,
        row: 0,
        column: 0,
        text: "x".to_owned(),
    };
    assert_eq!(server.receive(9, vec![enter], NOW), Err(Refusal::Behind));
    assert!(matches!(
        server.receive(
            2,
            vec![SheetOp::RenameSheet {
                index: 0,
                name: "Notes".to_owned()
            }],
            NOW
        ),
        Err(Refusal::Failed(_))
    ));
    assert_eq!(server.since(0).map(|missed| missed.len()), Some(2));
    assert_eq!(server.revision(), 2);
}

/// A small random number source, the same each run for a seed.
struct Random(u64);

impl Random {
    fn below(&mut self, most: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from(self.0 % u64::from(most.max(1))).expect("below a u32")
    }

    fn index(&mut self, most: usize) -> usize {
        let most = u32::try_from(most).expect("few");
        usize::try_from(self.below(most)).expect("small")
    }
}

/// A change someone might make on `view`.
fn random_change(random: &mut Random, view: &Spreadsheet, number: &NumberFormat) -> Vec<SheetOp> {
    let sheets = view.sheets().count();
    let sheet = random.index(sheets);
    let row = random.below(10);
    let column = random.below(6);
    let cells = range(row, column, 1 + random.below(3), 1 + random.below(3));
    let bands = if random.below(2) == 0 {
        Bands::Rows
    } else {
        Bands::Columns
    };
    let text = match random.below(4) {
        0 => random.below(1000).to_string(),
        1 => format!("word{}", random.below(50)),
        2 => "=SUM(A1:B3)".to_owned(),
        _ => format!("=A{}*2", 1 + random.below(6)),
    };
    let op = match random.below(18) {
        0..=3 => SheetOp::Enter {
            sheet,
            row,
            column,
            text,
        },
        4 => SheetOp::Clear {
            sheet,
            range: cells,
        },
        5 => SheetOp::Fill {
            sheet,
            range: cells,
            fill: Fill::Down,
        },
        6 => {
            let mut format = CellFormat::default();
            format.text.bold = Some(random.below(2) == 0);
            format.cell.background = Some(format!("#00{:02x}00", random.below(255)));
            SheetOp::Format {
                sheet,
                range: cells,
                format,
            }
        }
        7 => SheetOp::NumberFormat {
            sheet,
            range: cells,
            format: number.clone(),
        },
        8 => SheetOp::InsertBands {
            sheet,
            bands,
            at: random.below(8),
            count: 1 + random.below(2),
        },
        9 => SheetOp::DeleteBands {
            sheet,
            bands,
            at: random.below(8),
            count: 1 + random.below(2),
        },
        10 => SheetOp::Sort {
            sheet,
            range: cells,
            key: cells.column,
            order: SortOrder::Descending,
        },
        11 => SheetOp::Merge {
            sheet,
            range: range(row, column, 2, 2),
        },
        12 => SheetOp::Unmerge { sheet, row, column },
        13 => SheetOp::AddSheet {
            index: random.index(sheets + 1),
            name: format!("Sheet{}", random.below(1000)),
        },
        14 => SheetOp::RenameSheet {
            index: sheet,
            name: format!("Named{}", random.below(1000)),
        },
        15 => SheetOp::MoveSheet {
            from: sheet,
            to: random.index(sheets),
        },
        16 if sheets > 1 => SheetOp::DeleteSheet { index: sheet },
        _ => match view.share_range(sheet, cells, Pasted::All) {
            Ok(clip) => SheetOp::Paste {
                sheet,
                row: random.below(10),
                column: random.below(6),
                clip,
            },
            Err(_) => SheetOp::PasteText {
                sheet,
                row,
                column,
                rows: vec![vec!["pasted".to_owned(), "=1+2".to_owned()]],
            },
        },
    };
    vec![op]
}

/// What reaches a browser.
enum Message {
    Confirmed(Confirmed, usize),
    Refused,
}

/// One browser: its copy and what reaches it, in order.
struct Browser {
    replica: SheetReplica,
    inbox: VecDeque<Message>,
}

/// Several browsers and the server, changes and messages crossing in
/// any order a network allows; at the end every copy is the server's.
fn edit_together(seed: u64, browsers: usize, steps: u32) {
    let start = budget();
    let number = start.number_format(0, 1, 1).expect("formatted").clone();
    let mut random = Random(seed);
    let mut server = SheetAuthority::new(start.clone());
    let mut people: Vec<Browser> = (0..browsers)
        .map(|_| Browser {
            replica: SheetReplica::new(start.clone(), 0),
            inbox: VecDeque::new(),
        })
        .collect();
    let mut to_server: VecDeque<(usize, u64, Vec<SheetOp>)> = VecDeque::new();
    let send = |people: &mut Vec<Browser>, to_server: &mut VecDeque<_>, who: usize| {
        if let Some((revision, ops)) = people[who].replica.outgoing() {
            to_server.push_back((who, revision, ops));
        }
    };
    let serve = |server: &mut SheetAuthority,
                 people: &mut Vec<Browser>,
                 to_server: &mut VecDeque<(usize, u64, Vec<SheetOp>)>| {
        let Some((who, revision, ops)) = to_server.pop_front() else {
            return;
        };
        match server.receive(revision, ops, NOW) {
            Ok(confirmed) => {
                for person in people.iter_mut() {
                    person
                        .inbox
                        .push_back(Message::Confirmed(confirmed.clone(), who));
                }
            }
            Err(Refusal::Behind) => panic!("the log keeps enough"),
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
                    .unwrap_or_else(|error| panic!("seed {seed}: a copy can't follow: {error}"));
            }
            Message::Refused => replica.refused(NOW),
        }
    };
    for step in 0..steps {
        if step == steps / 2 {
            // Someone joins from the server's copy as saved.
            people.push(Browser {
                replica: SheetReplica::new(
                    Spreadsheet::open(
                        &server.spreadsheet().to_bytes().expect("saved"),
                        &Limits::default(),
                    )
                    .expect("opens"),
                    server.revision(),
                ),
                inbox: VecDeque::new(),
            });
        }
        let who = random.index(people.len());
        match random.below(10) {
            0..=3 => {
                let replica = &mut people[who].replica;
                match random.below(10) {
                    // An undo or redo that can't be made isn't.
                    0 => {
                        let _ = replica.undo(NOW);
                    }
                    1 => {
                        let _ = replica.redo(NOW);
                    }
                    _ => {
                        let ops = random_change(&mut random, replica.view(), &number);
                        // A change the copy can't make isn't made.
                        let _ = replica.edit(ops, NOW, Step::New);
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
    let expected = server.spreadsheet().to_bytes().expect("written");
    assert!(server.revision() > 10, "seed {seed}: changes were made");
    for (who, person) in people.iter().enumerate() {
        assert!(!person.replica.unconfirmed(), "seed {seed}: {who} is done");
        assert_eq!(
            person.replica.revision(),
            server.revision(),
            "seed {seed}: {who} saw every change"
        );
        assert!(
            person.replica.confirmed().to_bytes().expect("written") == expected,
            "seed {seed}: browser {who} ends as the server"
        );
        assert_eq!(
            seen(person.replica.view()),
            seen(server.spreadsheet()),
            "seed {seed}: {who} shows the server's"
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
fn hostile_changes_are_refused_not_followed() {
    let mut server = SheetAuthority::new(budget());
    let enter = SheetOp::Enter {
        sheet: 0,
        row: 0,
        column: 0,
        text: "x".to_owned(),
    };
    server.receive(0, vec![enter], NOW).expect("made");
    // An empty sort, made on an older revision: refused, not moved.
    let empty_sort = SheetOp::Sort {
        sheet: 0,
        range: range(0, 5, 3, 0),
        key: 5,
        order: SortOrder::Ascending,
    };
    assert!(matches!(
        server.receive(0, vec![empty_sort], NOW),
        Err(Refusal::Failed(_))
    ));
    let past_the_edge = SheetOp::Clear {
        sheet: 0,
        range: range(u32::MAX - 1, 0, 4, 1),
    };
    assert!(matches!(
        server.receive(0, vec![past_the_edge], NOW),
        Err(Refusal::Failed(_))
    ));
    let too_much = SheetOp::PasteText {
        sheet: 0,
        row: 0,
        column: 0,
        rows: vec![vec![String::new(); 1000]; 100],
    };
    assert!(matches!(
        server.receive(0, vec![too_much], NOW),
        Err(Refusal::Failed(_))
    ));
    // Rows pushed off the sheet's end are dropped.
    let at_the_end = SheetOp::InsertBands {
        sheet: 0,
        bands: Bands::Rows,
        at: larder_odf::MAX_ROWS - 1,
        count: 1,
    };
    let below = SheetOp::InsertBands {
        sheet: 0,
        bands: Bands::Rows,
        at: 0,
        count: 2,
    };
    assert!(at_the_end.after(&below).is_empty());
    assert_eq!(server.revision(), 1, "nothing else was made");
}

#[test]
fn a_browsers_later_edits_follow_others_past_its_own() {
    let mut replica = SheetReplica::new(budget(), 0);
    let insert = SheetOp::InsertBands {
        sheet: 0,
        bands: Bands::Rows,
        at: 0,
        count: 5,
    };
    replica.edit(vec![insert], NOW, Step::New).expect("made");
    let sent = replica.outgoing().expect("sent");
    assert_eq!(sent.0, 0);
    let enter = SheetOp::Enter {
        sheet: 0,
        row: 10,
        column: 0,
        text: "mine".to_owned(),
    };
    replica.edit(vec![enter], NOW, Step::New).expect("made");
    // Someone else deleted row 7 of the spreadsheet as it was: past the
    // five rows this copy inserted, that is row 12, below row 10.
    let theirs = Confirmed {
        revision: 1,
        ops: vec![SheetOp::DeleteBands {
            sheet: 0,
            bands: Bands::Rows,
            at: 7,
            count: 1,
        }],
        now: NOW,
    };
    replica
        .confirm(&theirs, Received::Others)
        .expect("followed");
    let cell = replica.view().sheets().next().expect("a sheet").cell(10, 0);
    assert_eq!(cell.value, CellValue::Text("mine".to_owned()));
}

#[test]
fn a_merge_whose_first_row_is_deleted_comes_back_whole() {
    let mut book = budget();
    book.apply(
        &[SheetOp::Merge {
            sheet: 0,
            range: range(6, 0, 3, 2),
        }],
        NOW,
    )
    .expect("merged");
    let start = book.clone();
    let undo = book
        .apply(
            &[SheetOp::DeleteBands {
                sheet: 0,
                bands: Bands::Rows,
                at: 6,
                count: 1,
            }],
            NOW,
        )
        .expect("deleted")
        .expect("undoable");
    book.apply(&undo, NOW).expect("undone");
    assert_eq!(differences(&book, &start), Vec::<String>::new());
}

#[test]
fn undo_keeps_the_last_hundred_changes() {
    let mut replica = SheetReplica::new(budget(), 0);
    let steps = u32::try_from(larder_odf::MAX_LIVE_UNDO).expect("small") + 20;
    for row in 0..steps {
        let enter = SheetOp::Enter {
            sheet: 0,
            row,
            column: 5,
            text: format!("{row}"),
        };
        replica.edit(vec![enter], NOW, Step::New).expect("made");
    }
    let mut undone = 0;
    while replica.undo(NOW) {
        undone += 1;
    }
    assert_eq!(undone, larder_odf::MAX_LIVE_UNDO);
    let sheet = replica.view().sheets().next().expect("a sheet");
    assert_eq!(
        sheet.cell(19, 5).value,
        CellValue::Number(19.0),
        "the oldest stay"
    );
    assert_eq!(
        sheet.cell(20, 5).value,
        CellValue::Empty,
        "the newest are undone"
    );
}

#[test]
fn a_refused_undo_keeps_its_step() {
    let mut replica = SheetReplica::new(budget(), 0);
    // Fill the changes waiting to their cap, one cell each.
    let rows = u32::try_from(larder_odf::MAX_WAITING_OPS).expect("small");
    for row in 0..rows {
        let enter = SheetOp::Enter {
            sheet: 0,
            row,
            column: 5,
            text: format!("{row}"),
        };
        replica.edit(vec![enter], NOW, Step::New).expect("made");
    }
    // The waiting changes are at the cap: the undo can't be made. Its
    // step stays, not lost.
    assert!(!replica.undo(NOW));
    // Drain the waiting changes, as the server confirms them one batch
    // at a time.
    while let Some((revision, ops)) = replica.outgoing() {
        let change = Confirmed {
            revision: revision + 1,
            ops,
            now: NOW,
        };
        replica.confirm(&change, Received::Own).expect("confirmed");
    }
    // The step is still there and now it is made: the last cell filled
    // is empty again, the ones before stay.
    assert!(replica.undo(NOW));
    let sheet = replica.view().sheets().next().expect("a sheet");
    assert_eq!(
        sheet.cell(rows - 1, 5).value,
        CellValue::Empty,
        "the last change is undone"
    );
    assert_eq!(
        sheet.cell(rows - 2, 5).value,
        CellValue::Number(f64::from(rows - 2)),
        "the ones before stay"
    );
}
