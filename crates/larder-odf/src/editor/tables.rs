//! Tables in the editor (D-080): a new table, and rows and columns added
//! or taken away.
//!
//! Only tables of plain cells change shape: no merged cells, no rows or
//! cells written once for several (`number-*-repeated`), and columns
//! described directly in the table. Others keep their shape; their text
//! is still edited as everywhere else.

use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;

use super::ChangeKind;
use super::Editor;
use super::Position;
use super::Selection;
use crate::Attribute;
use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::Element;
use crate::Node;
use crate::Paragraph;
use crate::Wrapper;
use crate::namespace;

/// The most rows, or columns, a new table has.
pub const MAX_TABLE_SIDE: usize = 50;

/// A change to the table around the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableChange {
    /// An empty row above the caret's.
    RowAbove,
    /// An empty row below the caret's.
    RowBelow,
    /// An empty column left of the caret's.
    ColumnLeft,
    /// An empty column right of the caret's.
    ColumnRight,
    /// The caret's row deleted (the table, if it is the last).
    RemoveRow,
    /// The caret's column deleted (the table, if it is the last).
    RemoveColumn,
    /// The whole table deleted.
    RemoveTable,
}

/// Where a paragraph is in a table, as paths.
struct Place {
    table: Vec<usize>,
    row: Vec<usize>,
    /// The cell's position in its row: its column.
    column: usize,
}

/// A table of plain cells, every row as wide.
struct Shape {
    /// The rows, as paths from the table.
    rows: Vec<Vec<usize>>,
    columns: usize,
    /// Whether the table's own `table:table-column` elements describe
    /// exactly `columns` columns, so a column can be added or taken.
    columns_described: bool,
}

impl Editor {
    /// Whether the selection starts in a table.
    #[must_use]
    pub fn in_table(&self, selection: Selection) -> bool {
        let (start, _) = selection.ordered();
        self.place(self.clamp(start).paragraph).is_some()
    }

    /// Puts a new table of `rows` by `columns` empty cells (each at most
    /// [`MAX_TABLE_SIDE`]) after the paragraph at the selection, or after
    /// the list it is in, which can't hold a table. An empty paragraph
    /// follows the table unless the next block holds one, to type after
    /// it. The caret in its first cell.
    pub fn insert_table(&mut self, selection: Selection, rows: usize, columns: usize) -> Position {
        let rows = rows.clamp(1, MAX_TABLE_SIDE);
        let columns = columns.clamp(1, MAX_TABLE_SIDE);
        self.record(ChangeKind::Other, selection);
        let at = self.delete_range(selection);
        let Some(path) = self.paths.get(at.paragraph).cloned() else {
            return at;
        };
        let anchor = self.outside_lists(&path);
        let table = self.new_table(rows, columns);
        super::insert_after(&mut self.blocks, &anchor, Block::Container(table));
        let mut table_path = anchor;
        let last = table_path.len() - 1;
        table_path[last] += 1;
        // Somewhere to type after it: a paragraph next, or a list or
        // section holding one (not another table's cells).
        let typeable_after = super::siblings_mut(&mut self.blocks, &table_path)
            .and_then(|(siblings, index)| siblings.get(index + 1))
            .is_some_and(|next| match next {
                Block::Paragraph(_) => true,
                Block::Container(container) => {
                    container.kind != ContainerKind::Table
                        && !super::paragraph_paths(std::slice::from_ref(next)).is_empty()
                }
                Block::Other(_) => false,
            });
        if !typeable_after {
            let text = self.text_prefix.clone();
            let after = Block::Paragraph(Paragraph::new(&text, None));
            super::insert_after(&mut self.blocks, &table_path, after);
        }
        self.after_structure();
        let first = self.first_paragraph_in(&table_path).unwrap_or(at.paragraph);
        Position::new(first, 0)
    }

    /// Changes the table the selection starts in: a row or column more or
    /// less, or the table gone. The caret after it; `None`, with nothing
    /// changed, outside a table or in one that can't take the change
    /// (see the module's note).
    pub fn change_table(&mut self, selection: Selection, change: TableChange) -> Option<Position> {
        let (start, _) = selection.ordered();
        let place = self.place(self.clamp(start).paragraph)?;
        let Some(Block::Container(table)) = super::block_at(&self.blocks, &place.table) else {
            return None;
        };
        let change = match (change, shape(table)) {
            (TableChange::RemoveTable, _) => TableChange::RemoveTable,
            (_, None) => return None,
            (TableChange::RemoveRow, Some(shape)) if shape.rows.len() == 1 => {
                TableChange::RemoveTable
            }
            (TableChange::RemoveColumn, Some(shape)) if shape.columns == 1 => {
                TableChange::RemoveTable
            }
            (
                TableChange::ColumnLeft | TableChange::ColumnRight | TableChange::RemoveColumn,
                Some(shape),
            ) if !shape.columns_described => return None,
            (change, Some(_)) => change,
        };
        self.record(ChangeKind::Other, selection);
        let caret = match change {
            TableChange::RowAbove | TableChange::RowBelow => self.add_row(&place, change),
            TableChange::RemoveRow => self.remove_row(&place),
            TableChange::ColumnLeft | TableChange::ColumnRight => self.add_column(&place, change),
            TableChange::RemoveColumn => self.remove_column(&place),
            TableChange::RemoveTable => Some(self.remove_table(&place)),
        };
        self.after_structure();
        Some(caret.unwrap_or_else(|| self.clamp(start)))
    }

    /// The table cell paragraph `index` is in, directly or in its blocks.
    fn place(&self, index: usize) -> Option<Place> {
        let path = self.paths.get(index)?;
        let cell = super::cell_of(&self.blocks, path)?;
        let row = cell[..cell.len() - 1].to_vec();
        let table = super::innermost(&self.blocks, &cell, |kind| kind == ContainerKind::Table)?;
        let is_row = matches!(
            super::block_at(&self.blocks, &row),
            Some(Block::Container(row)) if row.kind == ContainerKind::TableRow
        );
        is_row.then(|| Place {
            table,
            column: cell[cell.len() - 1],
            row,
        })
    }

    /// Where a table goes for the paragraph at `path`: after it, or after
    /// the outermost list (or numbered paragraph) holding it inside its
    /// cell, if any.
    fn outside_lists(&self, path: &[usize]) -> Vec<usize> {
        let cell_depth = super::cell_of(&self.blocks, path).map_or(0, |cell| cell.len());
        for depth in cell_depth..path.len().saturating_sub(1) {
            if let Some(Block::Container(container)) =
                super::block_at(&self.blocks, &path[..=depth])
                && matches!(
                    container.kind,
                    ContainerKind::List | ContainerKind::NumberedParagraph
                )
            {
                return path[..=depth].to_vec();
            }
        }
        path.to_vec()
    }

    /// A new table of empty cells, its styles added to the document.
    fn new_table(&mut self, rows: usize, columns: usize) -> Container {
        let table_prefix = self.document.prefix(namespace::TABLE, "table");
        let table_style = self.document.table_style();
        let cell_style = self.document.table_cell_style();
        let contents = self
            .document
            .style_sheet()
            .has("paragraph", "Table_20_Contents")
            .then_some("Table_20_Contents");
        let name = self.free_table_name();
        let attribute = |local: &str, value: String| Attribute {
            name: format!("{table_prefix}:{local}"),
            namespace: Some(Arc::from(namespace::TABLE)),
            value,
        };
        let mut table = Container::new(ContainerKind::Table, &table_prefix);
        table.wrapper.attributes = vec![
            attribute("name", name),
            attribute("style-name", table_style),
        ];
        table.children.push(Block::Other(Node::Element(Element {
            name: format!("{table_prefix}:table-column"),
            namespace: Some(Arc::from(namespace::TABLE)),
            attributes: vec![attribute("number-columns-repeated", columns.to_string())],
            children: Vec::new(),
        })));
        for _ in 0..rows {
            let mut row = Container::new(ContainerKind::TableRow, &table_prefix);
            for _ in 0..columns {
                let mut cell = Container::new(ContainerKind::TableCell, &table_prefix);
                cell.wrapper.attributes = vec![attribute("style-name", cell_style.clone())];
                cell.children.push(Block::Paragraph(Paragraph::new(
                    &self.text_prefix,
                    contents,
                )));
                row.children.push(Block::Container(cell));
            }
            table.children.push(Block::Container(row));
        }
        table
    }

    /// "Table" and the first number no table in the document is named
    /// with.
    fn free_table_name(&self) -> String {
        fn names(blocks: &[Block], out: &mut Vec<String>) {
            for block in blocks {
                if let Block::Container(container) = block {
                    if container.kind == ContainerKind::Table
                        && let Some(name) = container.wrapper.attribute(namespace::TABLE, "name")
                    {
                        out.push(name.to_owned());
                    }
                    names(&container.children, out);
                }
            }
        }
        let mut taken = Vec::new();
        names(&self.blocks, &mut taken);
        let mut number = 1;
        while taken.contains(&format!("Table{number}")) {
            number += 1;
        }
        format!("Table{number}")
    }

    /// The first paragraph inside the block at `path`.
    fn first_paragraph_in(&self, path: &[usize]) -> Option<usize> {
        self.paths.iter().position(|each| each.starts_with(path))
    }

    /// The first paragraph of the cell in `column` of the row at `row`
    /// (counted from the table at `table`), once the paths are current.
    fn caret_in(&mut self, table: &[usize], row: usize, column: usize) -> Option<Position> {
        self.after_structure();
        let Some(Block::Container(container)) = super::block_at(&self.blocks, table) else {
            return None;
        };
        let shape = shape(container)?;
        let row = shape
            .rows
            .get(row.min(shape.rows.len().saturating_sub(1)))?;
        let mut cell = [table, row.as_slice()].concat();
        cell.push(column.min(shape.columns.saturating_sub(1)));
        Some(Position::new(self.first_paragraph_in(&cell)?, 0))
    }

    /// The row index (in reading order) of `place`'s row.
    fn row_index(&self, place: &Place) -> Option<usize> {
        let Some(Block::Container(table)) = super::block_at(&self.blocks, &place.table) else {
            return None;
        };
        let relative = &place.row[place.table.len()..];
        shape(table)?.rows.iter().position(|row| row == relative)
    }

    fn add_row(&mut self, place: &Place, change: TableChange) -> Option<Position> {
        let index = self.row_index(place)?;
        let Some(Block::Container(row)) = super::block_at(&self.blocks, &place.row) else {
            return None;
        };
        let text = self.text_prefix.clone();
        let new_row = Container {
            kind: ContainerKind::TableRow,
            wrapper: super::without_ids(&row.wrapper),
            children: row
                .children
                .iter()
                .filter_map(|cell| match cell {
                    Block::Container(cell) => Some(empty_cell(cell, &text)),
                    Block::Paragraph(_) | Block::Other(_) => None,
                })
                .collect(),
        };
        let below = change == TableChange::RowBelow;
        if below {
            super::insert_after(&mut self.blocks, &place.row, Block::Container(new_row));
        } else {
            super::insert_at(&mut self.blocks, &place.row, Block::Container(new_row));
        }
        self.caret_in(&place.table, index + usize::from(below), place.column)
    }

    fn remove_row(&mut self, place: &Place) -> Option<Position> {
        let index = self.row_index(place)?;
        let _row = super::take(&mut self.blocks, &place.row);
        // A row group left without rows goes too (a page break it held
        // with it): a group must hold a row.
        let mut parent = place.row[..place.row.len() - 1].to_vec();
        while parent.len() > place.table.len() {
            let empty = matches!(
                super::block_at(&self.blocks, &parent),
                Some(Block::Container(group))
                    if !group.children.iter().any(|child| matches!(child, Block::Container(_)))
            );
            if !empty {
                break;
            }
            let _group = super::take(&mut self.blocks, &parent);
            parent.pop();
        }
        self.caret_in(&place.table, index, place.column)
    }

    fn add_column(&mut self, place: &Place, change: TableChange) -> Option<Position> {
        let index = self.row_index(place)?;
        let right = change == TableChange::ColumnRight;
        let at = place.column + usize::from(right);
        let text = self.text_prefix.clone();
        let Some(Block::Container(table)) = super::block_at_mut(&mut self.blocks, &place.table)
        else {
            return None;
        };
        let rows = shape(table)?.rows;
        for row in rows {
            let Some(Block::Container(row)) = super::block_at_mut(&mut table.children, &row) else {
                continue;
            };
            let Some(Block::Container(like)) = row.children.get(place.column) else {
                continue;
            };
            let cell = empty_cell(like, &text);
            row.children.insert(at.min(row.children.len()), cell);
        }
        resize_column(table, place.column, Resize::Add);
        self.caret_in(&place.table, index, at)
    }

    fn remove_column(&mut self, place: &Place) -> Option<Position> {
        let index = self.row_index(place)?;
        let Some(Block::Container(table)) = super::block_at_mut(&mut self.blocks, &place.table)
        else {
            return None;
        };
        let rows = shape(table)?.rows;
        for row in rows {
            if let Some(Block::Container(row)) = super::block_at_mut(&mut table.children, &row)
                && place.column < row.children.len()
            {
                let _cell = row.children.remove(place.column);
            }
        }
        resize_column(table, place.column, Resize::Remove);
        self.caret_in(&place.table, index, place.column)
    }

    fn remove_table(&mut self, place: &Place) -> Position {
        let first = self.first_paragraph_in(&place.table).unwrap_or_default();
        let text = self.text_prefix.clone();
        let alone_in_section = place.table.len() > 1
            && matches!(
                super::block_at(&self.blocks, &place.table[..place.table.len() - 1]),
                Some(Block::Container(section))
                    if section.kind == ContainerKind::Section && section.children.len() == 1
            );
        if alone_in_section {
            // The section stays, with its name and settings, and an empty
            // paragraph, as LibreOffice keeps it.
            let _table = super::take(&mut self.blocks, &place.table);
            super::insert_at(
                &mut self.blocks,
                &place.table,
                Block::Paragraph(Paragraph::new(&text, None)),
            );
        } else {
            super::remove_and_prune(&mut self.blocks, &place.table, &text);
        }
        super::keep_a_paragraph(&mut self.blocks, &text);
        self.after_structure();
        let last = self.paths.len().saturating_sub(1);
        Position::new(first.min(last), 0)
    }
}

/// An empty cell like `like`: its style, one empty paragraph in the
/// style of its first.
fn empty_cell(like: &Container, text: &str) -> Block {
    let wrapper = Wrapper {
        attributes: like
            .wrapper
            .attributes
            .iter()
            .filter(|attribute| {
                attribute.declared_prefix().is_some()
                    || attribute.is(namespace::TABLE, "style-name")
            })
            .cloned()
            .collect(),
        ..like.wrapper.clone()
    };
    let paragraph = like
        .children
        .iter()
        .find_map(|block| match block {
            Block::Paragraph(paragraph) => {
                let mut empty = paragraph.sibling();
                empty.set_runs(Vec::new());
                Some(empty)
            }
            Block::Container(_) | Block::Other(_) => None,
        })
        .unwrap_or_else(|| Paragraph::new(text, None));
    Block::Container(Container {
        kind: ContainerKind::TableCell,
        wrapper,
        children: vec![Block::Paragraph(paragraph)],
    })
}

/// The shape of `table`, if it is a table of plain cells with rows all
/// as wide.
fn shape(table: &Container) -> Option<Shape> {
    fn rows(blocks: &[Block], prefix: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) -> bool {
        for (index, block) in blocks.iter().enumerate() {
            let Block::Container(container) = block else {
                continue;
            };
            prefix.push(index);
            let plain = match container.kind {
                ContainerKind::TableRow => {
                    out.push(prefix.clone());
                    plain_row(container)
                }
                ContainerKind::TableHeaderRows
                | ContainerKind::TableRows
                | ContainerKind::TableRowGroup => rows(&container.children, prefix, out),
                _ => true,
            };
            prefix.pop();
            if !plain {
                return false;
            }
        }
        true
    }
    let mut found = Vec::new();
    if !rows(&table.children, &mut Vec::new(), &mut found) {
        return None;
    }
    let widths: Vec<usize> = found
        .iter()
        .map(|row| match super::block_at(&table.children, row) {
            Some(Block::Container(row)) => row.children.len(),
            _ => 0,
        })
        .collect();
    let columns = *widths.first()?;
    if columns == 0 || widths.iter().any(|&width| width != columns) {
        return None;
    }
    let mut described = 0usize;
    let mut grouped = false;
    for block in &table.children {
        if let Block::Other(Node::Element(element)) = block
            && element.namespace.as_deref() == Some(namespace::TABLE)
        {
            match element.local_name() {
                "table-column" => described = described.saturating_add(repeated(element)),
                "table-columns" | "table-header-columns" | "table-column-group" => grouped = true,
                _ => {}
            }
        }
    }
    Some(Shape {
        rows: found,
        columns,
        columns_described: !grouped && described == columns,
    })
}

/// Whether `row` is written plainly: cells only, each standing for one
/// cell, none merged.
fn plain_row(row: &Container) -> bool {
    let once = |wrapper: &Wrapper, local: &str| {
        wrapper
            .attribute(namespace::TABLE, local)
            .is_none_or(|value| value == "1")
    };
    once(&row.wrapper, "number-rows-repeated")
        && row.children.iter().all(|cell| match cell {
            Block::Container(cell) => {
                cell.kind == ContainerKind::TableCell
                    && once(&cell.wrapper, "number-columns-repeated")
                    && once(&cell.wrapper, "number-columns-spanned")
                    && once(&cell.wrapper, "number-rows-spanned")
            }
            Block::Paragraph(_) | Block::Other(_) => false,
        })
}

/// How many columns a `table:table-column` describes.
fn repeated(element: &Element) -> usize {
    element
        .attribute(namespace::TABLE, "number-columns-repeated")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
}

/// Which way a column changes.
#[derive(Clone, Copy)]
enum Resize {
    Add,
    Remove,
}

/// Describes one column more or less at `column` in `table`'s
/// `table:table-column` elements: the one describing it counts one more
/// (the new column takes its width) or one less.
fn resize_column(table: &mut Container, column: usize, resize: Resize) {
    let mut start = 0usize;
    let mut found = None;
    for (index, block) in table.children.iter().enumerate() {
        if let Block::Other(Node::Element(element)) = block
            && element.is(namespace::TABLE, "table-column")
        {
            let count = repeated(element);
            if column < start.saturating_add(count) {
                found = Some((index, count));
                break;
            }
            start = start.saturating_add(count);
        }
    }
    let Some((index, count)) = found else {
        return;
    };
    let count = match resize {
        Resize::Add => count.saturating_add(1),
        Resize::Remove if count == 1 => {
            let _column = table.children.remove(index);
            return;
        }
        Resize::Remove => count - 1,
    };
    let Some(Block::Other(Node::Element(element))) = table.children.get_mut(index) else {
        return;
    };
    element
        .attributes
        .retain(|attribute| !attribute.is(namespace::TABLE, "number-columns-repeated"));
    if count > 1 {
        let prefix = element
            .name
            .split_once(':')
            .map_or("table", |(prefix, _)| prefix)
            .to_owned();
        element.attributes.push(Attribute {
            name: format!("{prefix}:number-columns-repeated"),
            namespace: Some(Arc::from(namespace::TABLE)),
            value: count.to_string(),
        });
    }
}
