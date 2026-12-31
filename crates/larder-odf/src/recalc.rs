//! Recalculating a spreadsheet (D-098): every formula worked out once,
//! each after the formulas it refers to, by a topological order of the
//! references written in it. Formulas on a cycle give `Err:522`, and
//! those using them read it, as in LibreOffice; a formula this doesn't
//! read or work out keeps the result the file saved, and formulas using
//! it take that result.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use crate::CalcSettings;
use crate::Cell;
use crate::CellSource;
use crate::CellValue;
use crate::Expr;
use crate::Formula;
use crate::FormulaError;
use crate::Value;
use crate::data_style;
use crate::formula_eval;
use crate::numbers::CivilDate;
use crate::sheet::Sheet;

/// The most formula cells a spreadsheet is recalculated with.
pub const MAX_FORMULA_CELLS: usize = 1 << 18;

/// The most work one recalculation's formulas may do: cells read, bytes
/// of text copied and steps of matching patterns. Past it nothing is
/// recalculated.
pub const MAX_RECALCULATION_WORK: u64 = 1 << 27;

/// The most references between formula cells a recalculation follows,
/// each column a range is looked through for them counted too.
pub const MAX_DEPENDENCIES: usize = 1 << 24;

/// What a recalculation did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recalculated {
    /// Formulas worked out.
    pub computed: usize,
    /// Formulas keeping their saved result: ones this doesn't read, or
    /// using a function it doesn't know.
    pub kept: usize,
    /// Formulas on a cycle.
    pub circular: usize,
}

/// A formula cell's result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outcome {
    /// The sheet's index.
    pub(crate) sheet: usize,
    /// Its row.
    pub(crate) row: u32,
    /// Its column.
    pub(crate) column: u32,
    /// Its formula as written.
    pub(crate) formula: String,
    /// What it worked out to.
    pub(crate) value: Value,
    /// The value it had.
    pub(crate) saved: CellValue,
    /// The text it showed.
    pub(crate) text: String,
    /// Its style: its own, else its row's or its column's default.
    pub(crate) style: Option<String>,
}

/// One sheet's cells as runs, for quick lookups.
struct Grid {
    rows: Vec<RowRun>,
    cells: Vec<Cell>,
    used: (u32, u32),
    /// The columns' default cell styles.
    columns: Vec<(Range<u32>, Option<String>)>,
}

/// Rows written as one, and their cells' runs.
struct RowRun {
    rows: Range<u32>,
    cells: Vec<(Range<u32>, usize)>,
    /// The rows' default cell style.
    style: Option<String>,
}

impl Grid {
    fn of(sheet: &Sheet) -> Self {
        let mut rows: Vec<RowRun> = Vec::new();
        let mut cells = Vec::new();
        sheet.for_each_cell_run(&mut |row_range, columns, cell, style| {
            let index = cells.len();
            cells.push(cell);
            match rows.last_mut() {
                Some(last) if last.rows == row_range => last.cells.push((columns, index)),
                _ => rows.push(RowRun {
                    rows: row_range,
                    cells: vec![(columns, index)],
                    style: style.map(str::to_owned),
                }),
            }
        });
        let used = sheet.used();
        Self {
            rows,
            cells,
            used: (used.rows, used.columns),
            columns: sheet.column_cell_styles(),
        }
    }

    /// The default cell style of column `column`.
    fn column_style(&self, column: u32) -> Option<&str> {
        let at = self
            .columns
            .partition_point(|(columns, _)| columns.end <= column);
        self.columns
            .get(at)
            .filter(|(columns, _)| columns.contains(&column))
            .and_then(|(_, style)| style.as_deref())
    }

    fn cell(&self, row: u32, column: u32) -> Option<&Cell> {
        let at = self.rows.partition_point(|run| run.rows.end <= row);
        let run = self.rows.get(at).filter(|run| run.rows.contains(&row))?;
        let at = run
            .cells
            .partition_point(|(columns, _)| columns.end <= column);
        let (columns, index) = run.cells.get(at)?;
        columns.contains(&column).then(|| &self.cells[*index])
    }
}

/// A formula cell.
struct FormulaCell {
    sheet: usize,
    row: u32,
    column: u32,
    text: Arc<str>,
    formula: Option<Arc<Formula>>,
    /// The cell holding it, in its sheet's grid.
    cell: usize,
    /// Its row's default cell style.
    row_style: Option<Arc<str>>,
}

/// Why a spreadsheet isn't recalculated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TooManyFormulas;

/// Works out every formula of `sheets`, `now` the serial date of now.
pub(crate) fn recalculate(
    sheets: &[&Sheet],
    null_date: CivilDate,
    settings: CalcSettings,
    now: f64,
) -> Result<(Vec<Outcome>, Recalculated), TooManyFormulas> {
    let grids: Vec<Grid> = sheets.iter().map(|sheet| Grid::of(sheet)).collect();
    let names: Vec<&str> = sheets.iter().map(|sheet| sheet.name()).collect();
    let formulas = formula_cells(&grids)?;
    let mut index = HashMap::new();
    let mut by_column: Vec<BTreeMap<(u32, u32), usize>> =
        grids.iter().map(|_| BTreeMap::new()).collect();
    for (at, cell) in formulas.iter().enumerate() {
        index.insert((cell.sheet, cell.row, cell.column), at);
        by_column[cell.sheet].insert((cell.column, cell.row), at);
    }
    let Plan { order, circular } = plan(&formulas, &names, &index, &by_column)?;
    let mut results: Vec<Option<Value>> = vec![None; formulas.len()];
    for &at in &circular {
        results[at] = Some(Value::Error(FormulaError::Circular));
    }
    let mut kept = vec![false; formulas.len()];
    let mut done = Recalculated {
        circular: circular.len(),
        ..Recalculated::default()
    };
    let budget = std::cell::Cell::new(MAX_RECALCULATION_WORK);
    for &at in &order {
        let cell = &formulas[at];
        let source = Source {
            budget: &budget,
            grids: &grids,
            names: &names,
            index: &index,
            results: &results,
            sheet: cell.sheet,
            null_date,
            settings,
            now,
        };
        let worked = cell.formula.as_ref().and_then(|formula| {
            formula_eval::evaluate(formula, &source, cell.row, cell.column).ok()
        });
        if budget.get() == 0 {
            return Err(TooManyFormulas);
        }
        results[at] = Some(match worked {
            Some(value) => {
                done.computed += 1;
                value
            }
            None => {
                done.kept += 1;
                kept[at] = true;
                value_of(&grids[cell.sheet].cells[cell.cell].value, null_date)
            }
        });
    }
    let mut outcomes = Vec::new();
    for (at, (cell, result)) in formulas.iter().zip(results).enumerate() {
        if kept[at] {
            continue;
        }
        // Every formula is in the order or on a cycle.
        let value = result.unwrap_or(Value::Error(FormulaError::Circular));
        let grid = &grids[cell.sheet];
        let saved = &grid.cells[cell.cell];
        let style = saved
            .style
            .clone()
            .or_else(|| cell.row_style.as_deref().map(str::to_owned))
            .or_else(|| grid.column_style(cell.column).map(str::to_owned));
        outcomes.push(Outcome {
            sheet: cell.sheet,
            row: cell.row,
            column: cell.column,
            formula: cell.text.to_string(),
            value,
            saved: saved.value.clone(),
            text: saved.text.clone(),
            style,
        });
    }
    Ok((outcomes, done))
}

/// The formula cells of `grids`, at most [`MAX_FORMULA_CELLS`]; each
/// run's formula read once.
fn formula_cells(grids: &[Grid]) -> Result<Vec<FormulaCell>, TooManyFormulas> {
    let mut formulas = Vec::new();
    for (sheet, grid) in grids.iter().enumerate() {
        for run in &grid.rows {
            for (columns, cell_at) in &run.cells {
                let cell = &grid.cells[*cell_at];
                let Some(text) = &cell.formula else {
                    continue;
                };
                let count = u64::from(run.rows.end - run.rows.start)
                    * u64::from(columns.end - columns.start);
                let total = u64::try_from(formulas.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(count);
                if total > u64::try_from(MAX_FORMULA_CELLS).unwrap_or(u64::MAX) {
                    return Err(TooManyFormulas);
                }
                let parsed = Formula::parse(text).ok().map(Arc::new);
                let text: Arc<str> = Arc::from(text.as_str());
                let row_style: Option<Arc<str>> = run.style.as_deref().map(Arc::from);
                for row in run.rows.clone() {
                    for column in columns.clone() {
                        formulas.push(FormulaCell {
                            sheet,
                            row,
                            column,
                            text: Arc::clone(&text),
                            formula: parsed.clone(),
                            cell: *cell_at,
                            row_style: row_style.clone(),
                        });
                    }
                }
            }
        }
    }
    Ok(formulas)
}

/// The index of the sheet `name` among `names`: as written, else
/// ignoring case as LibreOffice does.
fn sheet_index(names: &[&str], name: &str) -> Option<usize> {
    names.iter().position(|other| *other == name).or_else(|| {
        names
            .iter()
            .position(|other| other.to_lowercase() == name.to_lowercase())
    })
}

/// The order formulas are worked out in, and those on a cycle.
struct Plan {
    /// Each after those it refers to, cycles aside.
    order: Vec<usize>,
    /// On a cycle: `Err:522`.
    circular: Vec<usize>,
}

/// The formulas' references to each other: `uses[a]` those `a` refers
/// to, at most [`MAX_DEPENDENCIES`] in all.
fn dependencies(
    formulas: &[FormulaCell],
    names: &[&str],
    index: &HashMap<(usize, u32, u32), usize>,
    by_column: &[BTreeMap<(u32, u32), usize>],
) -> Result<Vec<Vec<usize>>, TooManyFormulas> {
    let mut uses: Vec<Vec<usize>> = vec![Vec::new(); formulas.len()];
    let mut edges = 0_usize;
    for (at, cell) in formulas.iter().enumerate() {
        let Some(formula) = &cell.formula else {
            continue;
        };
        let mut found = Vec::new();
        let mut steps = 0_usize;
        references(&formula.expr, &mut |reference| {
            let sheet = match reference.sheet() {
                Some(name) => match sheet_index(names, name) {
                    Some(sheet) => sheet,
                    None => return,
                },
                None => cell.sheet,
            };
            match reference {
                Reference::Cell(cell) => found.extend(index.get(&(sheet, cell.row, cell.column))),
                Reference::Range(range) => {
                    // The columns holding formulas, then the formulas
                    // within the rows of each: every step counted.
                    let mut columns =
                        by_column[sheet].range((range.left, 0)..=(range.right, u32::MAX));
                    while let Some((&(column, _), _)) = columns.next() {
                        steps += 1;
                        if edges.saturating_add(steps) > MAX_DEPENDENCIES {
                            return;
                        }
                        for (_, on) in
                            by_column[sheet].range((column, range.top)..=(column, range.bottom))
                        {
                            steps += 1;
                            found.push(*on);
                            if edges.saturating_add(steps) > MAX_DEPENDENCIES {
                                return;
                            }
                        }
                        // On to the next column holding formulas, if the
                        // range goes on past this one.
                        if column >= range.right {
                            break;
                        }
                        columns = by_column[sheet].range((column + 1, 0)..=(range.right, u32::MAX));
                    }
                }
            }
        });
        found.sort_unstable();
        found.dedup();
        edges = edges.saturating_add(steps.max(found.len()));
        if edges > MAX_DEPENDENCIES {
            return Err(TooManyFormulas);
        }
        uses[at] = found;
    }
    Ok(uses)
}

/// The formulas in an order each comes after those it refers to, and
/// those on a cycle: Kahn's algorithm, then Tarjan's for the cycles
/// among what is left, then Kahn's again for the rest of it.
fn plan(
    formulas: &[FormulaCell],
    names: &[&str],
    index: &HashMap<(usize, u32, u32), usize>,
    by_column: &[BTreeMap<(u32, u32), usize>],
) -> Result<Plan, TooManyFormulas> {
    let uses = dependencies(formulas, names, index, by_column)?;
    let everything = vec![true; formulas.len()];
    let mut order = topological(&uses, &everything);
    if order.len() == formulas.len() {
        return Ok(Plan {
            order,
            circular: Vec::new(),
        });
    }
    let mut left = vec![true; formulas.len()];
    for &at in &order {
        left[at] = false;
    }
    let circular = on_cycles(&uses, &left);
    for &at in &circular {
        left[at] = false;
    }
    order.extend(topological(&uses, &left));
    Ok(Plan { order, circular })
}

/// The formulas `among` in an order each comes after those it refers to
/// among them; those on or after a cycle left out (Kahn's algorithm).
fn topological(uses: &[Vec<usize>], among: &[bool]) -> Vec<usize> {
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); uses.len()];
    let mut waiting = vec![0_usize; uses.len()];
    for (at, on) in uses.iter().enumerate() {
        if !among[at] {
            continue;
        }
        for &on in on {
            if among[on] {
                users[on].push(at);
                waiting[at] += 1;
            }
        }
    }
    let mut ready: VecDeque<usize> = (0..uses.len())
        .filter(|at| among[*at] && waiting[*at] == 0)
        .collect();
    let mut order = Vec::new();
    while let Some(at) = ready.pop_front() {
        order.push(at);
        for &user in &users[at] {
            waiting[user] -= 1;
            if waiting[user] == 0 {
                ready.push_back(user);
            }
        }
    }
    order
}

/// The formulas `among` that are on a cycle among them: in a strongly
/// connected component of two or more, or referring to themselves
/// (Tarjan's algorithm, without recursion).
fn on_cycles(uses: &[Vec<usize>], among: &[bool]) -> Vec<usize> {
    const UNSEEN: usize = usize::MAX;
    let count = uses.len();
    let mut number = vec![UNSEEN; count];
    let mut low = vec![0_usize; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut next = 0_usize;
    let mut circular = Vec::new();
    for root in 0..count {
        if !among[root] || number[root] != UNSEEN {
            continue;
        }
        // Each frame: a formula and how far through its references.
        let mut frames = vec![(root, 0_usize)];
        number[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (at, ref mut edge)) = frames.last_mut() {
            if let Some(&on) = uses[at].get(*edge) {
                *edge += 1;
                if !among[on] {
                    continue;
                }
                if number[on] == UNSEEN {
                    number[on] = next;
                    low[on] = next;
                    next += 1;
                    stack.push(on);
                    on_stack[on] = true;
                    frames.push((on, 0));
                } else if on_stack[on] {
                    low[at] = low[at].min(number[on]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[at]);
            }
            if low[at] == number[at] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component.push(member);
                    if member == at {
                        break;
                    }
                }
                if component.len() > 1 || uses[at].contains(&at) {
                    circular.extend(component);
                }
            }
        }
    }
    circular
}

/// A reference in a formula.
enum Reference {
    Cell(crate::CellRef),
    Range(crate::RangeRef),
}

impl Reference {
    fn sheet(&self) -> Option<&str> {
        match self {
            Self::Cell(cell) => cell.sheet.as_deref(),
            Self::Range(range) => range.sheet.as_deref(),
        }
    }
}

/// Calls `visit` with each reference in `expr`, as far as it reads: the
/// sum range of `SUMIF` stretched to its tested range's size. Without
/// recursion.
fn references(expr: &Expr, visit: &mut dyn FnMut(Reference)) {
    let mut stack = vec![expr];
    while let Some(expr) = stack.pop() {
        match expr {
            Expr::Cell(cell) => visit(Reference::Cell(cell.clone())),
            Expr::Range(range) => visit(Reference::Range(range.clone())),
            Expr::Negate(inner) | Expr::Percent(inner) => stack.push(inner),
            Expr::Binary { left, right, .. } => {
                stack.push(left);
                stack.push(right);
            }
            Expr::Call { name, arguments } => {
                if name == "SUMIF"
                    && let [tested, _, summed] = arguments.as_slice()
                    && let (Some(tested), Some(summed)) = (
                        formula_eval::range_of(tested),
                        formula_eval::range_of(summed),
                    )
                {
                    visit(Reference::Range(crate::RangeRef {
                        bottom: summed
                            .top
                            .saturating_add(tested.bottom - tested.top)
                            .min(crate::MAX_ROWS - 1),
                        right: summed
                            .left
                            .saturating_add(tested.right - tested.left)
                            .min(crate::MAX_COLUMNS - 1),
                        ..summed
                    }));
                }
                stack.extend(arguments.iter());
            }
            Expr::Number(_) | Expr::Text(_) | Expr::Error(_) | Expr::Missing => {}
        }
    }
}

/// A cell's value as formulas take it: dates and times as days.
pub(crate) fn value_of(value: &CellValue, null_date: CivilDate) -> Value {
    match value {
        CellValue::Empty => Value::Empty,
        CellValue::Number(n) | CellValue::Percentage(n) => Value::Number(*n),
        CellValue::Currency { amount, .. } => Value::Number(*amount),
        CellValue::Date(text) => data_style::date_serial(text, null_date)
            .map_or_else(|| Value::Text(text.clone()), Value::Number),
        CellValue::Time(text) => {
            data_style::duration_days(text).map_or_else(|| Value::Text(text.clone()), Value::Number)
        }
        CellValue::Boolean(yes) => Value::Boolean(*yes),
        CellValue::Text(text) => Value::Text(text.clone()),
        CellValue::Error(text) => {
            Value::Error(FormulaError::of_text(text).unwrap_or(FormulaError::Value))
        }
    }
}

/// The spreadsheet as formulas see it during a recalculation.
struct Source<'s> {
    grids: &'s [Grid],
    names: &'s [&'s str],
    index: &'s HashMap<(usize, u32, u32), usize>,
    results: &'s [Option<Value>],
    sheet: usize,
    null_date: CivilDate,
    settings: CalcSettings,
    now: f64,
    /// What is left of [`MAX_RECALCULATION_WORK`]; 0 once spent.
    budget: &'s std::cell::Cell<u64>,
}

/// The bytes of text `value` holds.
fn text_bytes(value: &CellValue) -> usize {
    match value {
        CellValue::Text(text)
        | CellValue::Error(text)
        | CellValue::Date(text)
        | CellValue::Time(text) => text.len(),
        _ => 0,
    }
}

impl Source<'_> {
    fn sheet(&self, name: Option<&str>) -> Option<usize> {
        match name {
            None => Some(self.sheet),
            Some(name) => sheet_index(self.names, name),
        }
    }
}

impl CellSource for Source<'_> {
    fn value(&self, sheet: Option<&str>, row: u32, column: u32) -> Value {
        let Some(sheet) = self.sheet(sheet) else {
            return Value::Error(FormulaError::Reference);
        };
        let spent = Value::Error(FormulaError::Value);
        if let Some(at) = self.index.get(&(sheet, row, column))
            && let Some(Some(value)) = self.results.get(*at)
        {
            let bytes = match value {
                Value::Text(text) => text.len(),
                _ => 0,
            };
            return if self.charge(u64::try_from(bytes).unwrap_or(u64::MAX)) {
                value.clone()
            } else {
                spent
            };
        }
        match self.grids[sheet].cell(row, column) {
            None => Value::Empty,
            Some(cell) => {
                let bytes = u64::try_from(text_bytes(&cell.value)).unwrap_or(u64::MAX);
                if self.charge(bytes) {
                    value_of(&cell.value, self.null_date)
                } else {
                    spent
                }
            }
        }
    }

    fn charge(&self, work: u64) -> bool {
        match self.budget.get().checked_sub(work) {
            Some(left) => {
                self.budget.set(left);
                true
            }
            None => {
                self.budget.set(0);
                false
            }
        }
    }

    fn used(&self, sheet: Option<&str>) -> Option<(u32, u32)> {
        self.sheet(sheet).map(|sheet| self.grids[sheet].used)
    }

    fn now(&self) -> f64 {
        self.now
    }

    fn null_date(&self) -> CivilDate {
        self.null_date
    }

    fn settings(&self) -> CalcSettings {
        self.settings
    }
}
