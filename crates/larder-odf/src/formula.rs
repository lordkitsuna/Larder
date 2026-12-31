//! Formulas in OpenFormula (ISO 26300 part 2), as spreadsheets store
//! them: `of:=SUM([.A1:.B3])*2` (D-098). This part reads them into
//! expressions; `formula_eval` works them out.
//!
//! References are bracketed: `[.A1]` on the formula's own sheet,
//! `[Sheet2.A1]` or `[$'My sheet'.$A$1]` on another, `[.A1:.B3]` a
//! range, `[.A:.A]` whole columns and `[.1:.3]` whole rows. Arguments
//! are separated by `;`. What this doesn't read (another file's cells,
//! a range's union or intersection, a namespace other than `of:`) is
//! refused, and the result the file saved is kept.

use std::fmt;

use crate::MAX_COLUMNS;
use crate::MAX_ROWS;

/// The longest formula read, in bytes.
pub const MAX_FORMULA: usize = 64 << 10;

/// How deep a formula's tree may be: brackets, calls, signs and each
/// link of a chain of operators (`1+2+3` is two deep), so working it out
/// stays within a small stack.
pub const MAX_FORMULA_DEPTH: usize = 256;

/// How deeply brackets, calls and signs may nest, each a few frames of
/// reading.
pub const MAX_FORMULA_NESTING: usize = 64;

/// An error value a formula gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormulaError {
    /// `#NULL!`: ranges that don't meet.
    Null,
    /// `#DIV/0!`: a division by zero.
    DivideByZero,
    /// `#VALUE!`: a value of the wrong kind.
    Value,
    /// `#REF!`: a reference to no cell.
    Reference,
    /// `#NAME?`: a name that means nothing.
    Name,
    /// `#NUM!`: a number out of range.
    Number,
    /// `#N/A`: nothing found.
    NotAvailable,
    /// `Err:502`, LibreOffice's: an argument out of its range, such as
    /// a lookup's column past its table.
    IllegalArgument,
    /// `Err:522`, LibreOffice's: the formula refers to itself.
    Circular,
}

impl FormulaError {
    /// The error as a spreadsheet shows it.
    pub fn text(self) -> &'static str {
        match self {
            Self::Null => "#NULL!",
            Self::DivideByZero => "#DIV/0!",
            Self::Value => "#VALUE!",
            Self::Reference => "#REF!",
            Self::Name => "#NAME?",
            Self::Number => "#NUM!",
            Self::NotAvailable => "#N/A",
            Self::IllegalArgument => "Err:502",
            Self::Circular => "Err:522",
        }
    }

    /// The error a spreadsheet shows as `text`.
    pub fn of_text(text: &str) -> Option<Self> {
        [
            Self::Null,
            Self::DivideByZero,
            Self::Value,
            Self::Reference,
            Self::Name,
            Self::Number,
            Self::NotAvailable,
            Self::IllegalArgument,
            Self::Circular,
        ]
        .into_iter()
        .find(|error| error.text().eq_ignore_ascii_case(text))
    }
}

impl fmt::Display for FormulaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// A cell a formula refers to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CellRef {
    /// Its sheet's name; `None` for the formula's own sheet.
    pub sheet: Option<String>,
    /// Its row, from 0.
    pub row: u32,
    /// Its column, from 0.
    pub column: u32,
}

/// A rectangle of cells a formula refers to, corners included.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RangeRef {
    /// Its sheet's name; `None` for the formula's own sheet.
    pub sheet: Option<String>,
    /// Its first row.
    pub top: u32,
    /// Its first column.
    pub left: u32,
    /// Its last row.
    pub bottom: u32,
    /// Its last column.
    pub right: u32,
}

/// A part of a formula.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
    /// An error written as one: `#N/A`.
    Error(FormulaError),
    /// A cell.
    Cell(CellRef),
    /// A range.
    Range(RangeRef),
    /// `-x`, `+x`.
    Negate(Box<Expr>),
    /// `x%`.
    Percent(Box<Expr>),
    /// `left op right`.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// What comes before it.
        left: Box<Expr>,
        /// What comes after it.
        right: Box<Expr>,
    },
    /// `NAME(arguments)`.
    Call {
        /// The function's name, in capitals.
        name: String,
        /// Its arguments.
        arguments: Vec<Expr>,
    },
    /// An argument left out: `IF(x;;2)`.
    Missing,
}

/// An operator between two values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// `+`
    Add,
    /// `-`
    Subtract,
    /// `*`
    Multiply,
    /// `/`
    Divide,
    /// `^`
    Power,
    /// `&`
    Concatenate,
    /// `=`
    Equal,
    /// `<>`
    NotEqual,
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterOrEqual,
}

/// Why a formula isn't read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormulaParseError {
    /// Not an OpenFormula formula (`of:=`), or one using what this
    /// doesn't read.
    #[error("not a formula Larder reads: {0}")]
    Unsupported(String),
    /// Past [`MAX_FORMULA`] or [`MAX_FORMULA_DEPTH`].
    #[error("the formula is too long or too deep")]
    TooLarge,
    /// Not well formed.
    #[error("the formula doesn't read: {0}")]
    Syntax(String),
}

/// A formula read from a cell.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    /// What it works out.
    pub expr: Expr,
}

impl Formula {
    /// Reads `text`, a cell's `table:formula`: `of:=…`, or `=…` taken as
    /// OpenFormula.
    ///
    /// # Errors
    /// Another namespace or what this doesn't read
    /// ([`FormulaParseError::Unsupported`]), too long or deep, or not
    /// well formed.
    pub fn parse(text: &str) -> Result<Self, FormulaParseError> {
        if text.len() > MAX_FORMULA {
            return Err(FormulaParseError::TooLarge);
        }
        let body = match text.split_once(':') {
            Some((namespace, rest)) if !namespace.contains(['=', '[', '(', '"']) => {
                if namespace != "of" {
                    return Err(FormulaParseError::Unsupported(format!(
                        "namespace {namespace}"
                    )));
                }
                rest
            }
            _ => text,
        };
        let body = body
            .strip_prefix('=')
            .ok_or_else(|| FormulaParseError::Syntax("no = first".to_owned()))?;
        let tokens = tokenize(body)?;
        let mut parser = Parser {
            tokens: &tokens,
            at: 0,
            depth: 0,
            nesting: 0,
        };
        let expr = parser.expression()?;
        if parser.at != tokens.len() {
            return Err(FormulaParseError::Syntax("more after the end".to_owned()));
        }
        Ok(Self { expr })
    }
}

/// A token of a formula.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Text(String),
    Error(FormulaError),
    Reference(Expr),
    Name(String),
    Open,
    Close,
    Separator,
    Operator(&'static str),
}

/// The operators, longest first.
const OPERATORS: [&str; 13] = [
    "<>", "<=", ">=", "+", "-", "*", "/", "^", "&", "=", "<", ">", "%",
];

fn tokenize(text: &str) -> Result<Vec<Token>, FormulaParseError> {
    let syntax = |what: &str| FormulaParseError::Syntax(what.to_owned());
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if tokens.len() > MAX_FORMULA / 2 {
            return Err(FormulaParseError::TooLarge);
        }
        match c {
            '(' => {
                tokens.push(Token::Open);
                rest = &rest[1..];
            }
            ')' => {
                tokens.push(Token::Close);
                rest = &rest[1..];
            }
            ';' => {
                tokens.push(Token::Separator);
                rest = &rest[1..];
            }
            '"' => {
                let (text, after) = quoted(rest, '"').ok_or_else(|| syntax("unclosed text"))?;
                tokens.push(Token::Text(text));
                rest = after;
            }
            '[' => {
                let end = closing_bracket(rest).ok_or_else(|| syntax("unclosed reference"))?;
                tokens.push(Token::Reference(reference(&rest[1..end])?));
                rest = &rest[end + 1..];
            }
            '#' => {
                let end = rest
                    .find(|c: char| {
                        !(c.is_ascii_alphanumeric() || matches!(c, '#' | '/' | '!' | '?'))
                    })
                    .unwrap_or(rest.len());
                let error = FormulaError::of_text(&rest[..end])
                    .ok_or_else(|| syntax("an unknown error"))?;
                tokens.push(Token::Error(error));
                rest = &rest[end..];
            }
            '0'..='9' | '.' => {
                let end = number_end(rest);
                let number = rest[..end]
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| syntax("a bad number"))?;
                tokens.push(Token::Number(number));
                rest = &rest[end..];
            }
            c if c.is_alphabetic() || c == '_' => {
                let end = rest
                    .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                    .unwrap_or(rest.len());
                tokens.push(Token::Name(rest[..end].to_uppercase()));
                rest = &rest[end..];
            }
            _ => {
                let operator = OPERATORS
                    .into_iter()
                    .find(|operator| rest.starts_with(operator))
                    .ok_or_else(|| {
                        FormulaParseError::Unsupported(format!("the character {c:?}"))
                    })?;
                tokens.push(Token::Operator(operator));
                rest = &rest[operator.len()..];
            }
        }
    }
    Ok(tokens)
}

/// The text between `quote` and its closing one (doubled inside), and
/// what follows.
fn quoted(text: &str, quote: char) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
                out.push(quote);
            } else {
                return Some((out, &text[at + 1..]));
            }
        } else {
            out.push(c);
        }
    }
    None
}

/// Where the `]` closing the reference at the start of `text` is,
/// quoted sheet names skipped.
fn closing_bracket(text: &str) -> Option<usize> {
    let mut quoted = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            '\'' => quoted = !quoted,
            ']' if !quoted => return Some(at),
            _ => {}
        }
    }
    None
}

/// Where the number at the start of `text` ends: digits, a point, an
/// exponent.
fn number_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.') {
        at += 1;
    }
    if at < bytes.len() && matches!(bytes[at], b'e' | b'E') {
        let mut exponent = at + 1;
        if exponent < bytes.len() && matches!(bytes[exponent], b'+' | b'-') {
            exponent += 1;
        }
        if exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
            while exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
                exponent += 1;
            }
            at = exponent;
        }
    }
    at
}

/// The reference inside brackets: `.A1`, `Sheet.A1:.B2`, `.A:.A`.
fn reference(text: &str) -> Result<Expr, FormulaParseError> {
    if text.contains("#REF!") {
        return Ok(Expr::Error(FormulaError::Reference));
    }
    if text.starts_with('\'') && text.contains("'#") || text.contains("#$") {
        return Err(FormulaParseError::Unsupported("another file".to_owned()));
    }
    if text.contains(['!', '~']) && !text.contains('\'') {
        return Err(FormulaParseError::Unsupported(
            "a union or intersection".to_owned(),
        ));
    }
    let bad = || FormulaParseError::Syntax(format!("a bad reference [{text}]"));
    let (first, second) = split_range(text);
    let (sheet, start) = place(first).ok_or_else(bad)?;
    match second {
        None => match start {
            Place::Cell(row, column) => Ok(Expr::Cell(CellRef { sheet, row, column })),
            _ => Err(bad()),
        },
        Some(second) => {
            let (end_sheet, end) = place(second).ok_or_else(bad)?;
            if end_sheet.is_some() && end_sheet != sheet {
                return Err(FormulaParseError::Unsupported(
                    "a range across sheets".to_owned(),
                ));
            }
            let (top, left, bottom, right) = match (start, end) {
                (Place::Cell(r1, c1), Place::Cell(r2, c2)) => (r1, c1, r2, c2),
                (Place::Column(c1), Place::Column(c2)) => (0, c1, MAX_ROWS - 1, c2),
                (Place::Row(r1), Place::Row(r2)) => (r1, 0, r2, MAX_COLUMNS - 1),
                _ => return Err(bad()),
            };
            Ok(Expr::Range(RangeRef {
                sheet,
                top: top.min(bottom),
                left: left.min(right),
                bottom: top.max(bottom),
                right: left.max(right),
            }))
        }
    }
}

/// `text` split at the `:` outside quotes.
fn split_range(text: &str) -> (&str, Option<&str>) {
    let mut quoted = false;
    for (at, c) in text.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            ':' if !quoted => return (&text[..at], Some(&text[at + 1..])),
            _ => {}
        }
    }
    (text, None)
}

/// What a reference's part names.
#[derive(Debug, Clone, Copy)]
enum Place {
    Cell(u32, u32),
    Column(u32),
    Row(u32),
}

/// `Sheet.A1`, `$'a b'.$A$1`, `.A`, `.3`: its sheet (none for `.`) and
/// place.
fn place(text: &str) -> Option<(Option<String>, Place)> {
    let text = text.trim();
    let (sheet, cell) = if let Some(cell) = text.strip_prefix('.') {
        (None, cell)
    } else {
        let text = text.strip_prefix('$').unwrap_or(text);
        if text.starts_with('\'') {
            let (name, after) = quoted(text, '\'')?;
            (Some(name), after.strip_prefix('.')?)
        } else {
            let (name, cell) = text.rsplit_once('.')?;
            (Some(name.to_owned()), cell)
        }
    };
    let cell: String = cell.chars().filter(|c| *c != '$').collect();
    let letters: String = cell.chars().take_while(char::is_ascii_alphabetic).collect();
    let digits = &cell[letters.len()..];
    let column = if letters.is_empty() {
        None
    } else {
        Some(column_number(&letters)?)
    };
    let row = if digits.is_empty() {
        None
    } else if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    } else {
        let row = digits.parse::<u32>().ok()?.checked_sub(1)?;
        (row < MAX_ROWS).then_some(row)?;
        Some(row)
    };
    let place = match (row, column) {
        (Some(row), Some(column)) => Place::Cell(row, column),
        (None, Some(column)) => Place::Column(column),
        (Some(row), None) => Place::Row(row),
        (None, None) => return None,
    };
    Some((sheet, place))
}

/// `A` is 0, `Z` 25, `AA` 26; `None` past the sheet.
pub fn column_number(letters: &str) -> Option<u32> {
    let mut column: u32 = 0;
    for c in letters.chars() {
        let digit = u32::from(c.to_ascii_uppercase()).checked_sub(u32::from('A'))? + 1;
        if digit > 26 {
            return None;
        }
        column = column.checked_mul(26)?.checked_add(digit)?;
        if column > MAX_COLUMNS {
            return None;
        }
    }
    column.checked_sub(1)
}

/// The letters of column `column`, from 0: `A`, `Z`, `AA`.
pub fn column_letters(column: u32) -> String {
    let mut letters = Vec::new();
    let mut n = u64::from(column) + 1;
    while n > 0 {
        let digit = u32::try_from((n - 1) % 26).unwrap_or(0);
        letters.push(char::from_u32(u32::from('A') + digit).unwrap_or('A'));
        n = (n - 1) / 26;
    }
    letters.iter().rev().collect()
}

/// Reads tokens into an expression, by precedence: comparisons, then
/// `&`, `+ -`, `* /`, `^`, then `%` and signs.
struct Parser<'t> {
    tokens: &'t [Token],
    at: usize,
    /// The tree's depth here.
    depth: usize,
    /// The brackets, calls and signs around here.
    nesting: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn operator(&self) -> Option<&'static str> {
        match self.peek() {
            Some(Token::Operator(operator)) => Some(operator),
            _ => None,
        }
    }

    /// One more link of a chain of operators.
    fn link(&mut self) -> Result<(), FormulaParseError> {
        self.depth += 1;
        if self.depth > MAX_FORMULA_DEPTH {
            return Err(FormulaParseError::TooLarge);
        }
        Ok(())
    }

    /// Out of a bracket, call or sign [`Parser::deeper`] went into.
    fn shallower(&mut self) {
        self.depth -= 1;
        self.nesting -= 1;
    }

    /// Into a bracket, call or sign.
    fn deeper(&mut self) -> Result<(), FormulaParseError> {
        self.nesting += 1;
        self.depth += 1;
        if self.nesting > MAX_FORMULA_NESTING || self.depth > MAX_FORMULA_DEPTH {
            return Err(FormulaParseError::TooLarge);
        }
        Ok(())
    }

    fn expression(&mut self) -> Result<Expr, FormulaParseError> {
        self.deeper()?;
        let mut links = 0;
        let mut left = self.concatenation()?;
        while let Some(op) = self.operator().and_then(|operator| match operator {
            "=" => Some(BinaryOp::Equal),
            "<>" => Some(BinaryOp::NotEqual),
            "<" => Some(BinaryOp::Less),
            "<=" => Some(BinaryOp::LessOrEqual),
            ">" => Some(BinaryOp::Greater),
            ">=" => Some(BinaryOp::GreaterOrEqual),
            _ => None,
        }) {
            self.at += 1;
            links += 1;
            self.link()?;
            let right = self.concatenation()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.shallower();
        self.depth -= links;
        Ok(left)
    }

    fn concatenation(&mut self) -> Result<Expr, FormulaParseError> {
        let mut links = 0;
        let mut left = self.sum()?;
        while self.operator() == Some("&") {
            self.at += 1;
            links += 1;
            self.link()?;
            let right = self.sum()?;
            left = Expr::Binary {
                op: BinaryOp::Concatenate,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth -= links;
        Ok(left)
    }

    fn sum(&mut self) -> Result<Expr, FormulaParseError> {
        let mut links = 0;
        let mut left = self.product()?;
        while let Some(op) = self.operator().and_then(|operator| match operator {
            "+" => Some(BinaryOp::Add),
            "-" => Some(BinaryOp::Subtract),
            _ => None,
        }) {
            self.at += 1;
            links += 1;
            self.link()?;
            let right = self.product()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth -= links;
        Ok(left)
    }

    fn product(&mut self) -> Result<Expr, FormulaParseError> {
        let mut links = 0;
        let mut left = self.power()?;
        while let Some(op) = self.operator().and_then(|operator| match operator {
            "*" => Some(BinaryOp::Multiply),
            "/" => Some(BinaryOp::Divide),
            _ => None,
        }) {
            self.at += 1;
            links += 1;
            self.link()?;
            let right = self.power()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth -= links;
        Ok(left)
    }

    fn power(&mut self) -> Result<Expr, FormulaParseError> {
        let mut links = 0;
        let mut left = self.unary()?;
        while self.operator() == Some("^") {
            self.at += 1;
            links += 1;
            self.link()?;
            let right = self.unary()?;
            left = Expr::Binary {
                op: BinaryOp::Power,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth -= links;
        Ok(left)
    }

    /// Signs bind tighter than `^`, as in OpenFormula: `-2^2` is 4.
    fn unary(&mut self) -> Result<Expr, FormulaParseError> {
        match self.operator() {
            Some("-") => {
                self.at += 1;
                self.deeper()?;
                let inner = self.unary()?;
                self.shallower();
                Ok(Expr::Negate(Box::new(inner)))
            }
            Some("+") => {
                self.at += 1;
                self.deeper()?;
                let inner = self.unary();
                self.shallower();
                inner
            }
            _ => self.percent(),
        }
    }

    fn percent(&mut self) -> Result<Expr, FormulaParseError> {
        let mut value = self.primary()?;
        let mut links = 0;
        while self.operator() == Some("%") {
            self.at += 1;
            links += 1;
            self.link()?;
            value = Expr::Percent(Box::new(value));
        }
        self.depth -= links;
        Ok(value)
    }

    fn primary(&mut self) -> Result<Expr, FormulaParseError> {
        let syntax = |what: &str| FormulaParseError::Syntax(what.to_owned());
        let token = self
            .peek()
            .cloned()
            .ok_or_else(|| syntax("it ends too soon"))?;
        self.at += 1;
        match token {
            Token::Number(n) => Ok(Expr::Number(n)),
            Token::Text(text) => Ok(Expr::Text(text)),
            Token::Error(error) => Ok(Expr::Error(error)),
            Token::Reference(reference) => Ok(reference),
            Token::Open => {
                let inner = self.expression()?;
                if self.peek() != Some(&Token::Close) {
                    return Err(syntax("an unclosed bracket"));
                }
                self.at += 1;
                Ok(inner)
            }
            Token::Name(name) => {
                if self.peek() != Some(&Token::Open) {
                    return match name.as_str() {
                        "TRUE" | "FALSE" => Ok(Expr::Call {
                            name,
                            arguments: Vec::new(),
                        }),
                        _ => Err(FormulaParseError::Unsupported(format!("the name {name}"))),
                    };
                }
                self.at += 1;
                self.deeper()?;
                let mut arguments = Vec::new();
                if self.peek() == Some(&Token::Close) {
                    self.at += 1;
                } else {
                    loop {
                        let argument = match self.peek() {
                            Some(Token::Separator | Token::Close) => Expr::Missing,
                            _ => self.expression()?,
                        };
                        arguments.push(argument);
                        match self.peek() {
                            Some(Token::Separator) => self.at += 1,
                            Some(Token::Close) => {
                                self.at += 1;
                                break;
                            }
                            _ => return Err(syntax("an unclosed call")),
                        }
                    }
                }
                self.shallower();
                Ok(Expr::Call { name, arguments })
            }
            Token::Close | Token::Separator | Token::Operator(_) => {
                Err(syntax("a value is missing"))
            }
        }
    }
}
