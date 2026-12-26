//! CSV and TSV files shown as a table on the file page (D-062).

use leptos::prelude::*;

/// Rows shown at most; the rest is in the download.
pub const MAX_ROWS: usize = 1000;

/// Rows read from a table file.
#[derive(Debug, PartialEq, Eq)]
pub struct Table {
    /// The rows, each a list of fields.
    pub rows: Vec<Vec<String>>,
    /// Whether the text had more rows than were kept.
    pub more: bool,
}

/// The rows of `text` (RFC 4180: fields split by `delimiter`, quoted with
/// `"` and `""` inside quotes, line breaks inside quotes kept), at most
/// `max_rows`, and whether there were more. With `cut`, the text stops
/// before the file's end, so its last line may be partial and is left out.
pub fn parse(text: &str, delimiter: char, max_rows: usize, cut: bool) -> Table {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if quoted {
            match character {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                other => field.push(other),
            }
            continue;
        }
        match character {
            '"' if field.is_empty() => quoted = true,
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                if rows.len() > max_rows {
                    rows.truncate(max_rows);
                    return Table { rows, more: true };
                }
            }
            other if other == delimiter => row.push(std::mem::take(&mut field)),
            other => field.push(other),
        }
    }
    if cut {
        return Table { rows, more: true };
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    let more = rows.len() > max_rows;
    rows.truncate(max_rows);
    Table { rows, more }
}

/// The delimiter of a table file called `name`, if it is one.
pub fn delimiter_of(name: &str) -> Option<char> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "csv" => Some(','),
        "tsv" | "tab" => Some('\t'),
        _ => None,
    }
}

/// The table, with its first row as the header, and a switch to the text.
#[component]
pub fn CsvTable(text: String, delimiter: char, truncated: bool) -> impl IntoView {
    let as_text = RwSignal::new(false);
    let Table { rows, more } = parse(&text, delimiter, MAX_ROWS, truncated);
    let width = rows.iter().map(Vec::len).max().unwrap_or_default();
    let mut rows = rows.into_iter();
    let header = rows.next().unwrap_or_default();
    let cells = |row: Vec<String>, header: bool| {
        (0..width)
            .map(|index| {
                let text = row.get(index).cloned().unwrap_or_default();
                if header {
                    view! { <th>{text}</th> }.into_any()
                } else {
                    view! { <td>{text}</td> }.into_any()
                }
            })
            .collect_view()
    };
    let head = cells(header, true);
    let body = rows
        .map(|row| view! { <tr>{cells(row, false)}</tr> })
        .collect_view();
    let note = more.then(|| {
        view! { <p class="muted preview-truncated">"Showing the first rows. Download the file to see all of them."</p> }
    });
    view! {
        <div class="csv-tools">
            <button type="button" class="button subtle" aria-pressed=move || as_text.get().to_string()
                on:click=move |_| as_text.update(|value| *value = !*value)>
                {move || if as_text.get() { "Show as table" } else { "Show as text" }}
            </button>
        </div>
        <div class="csv-wrap" class:hidden=move || as_text.get()>
            <table class="csv-table">
                <thead><tr>{head}</tr></thead>
                <tbody>{body}</tbody>
            </table>
            {note}
        </div>
        <pre class="preview-text" class:hidden=move || !as_text.get()>{text}</pre>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[&[&str]], more: bool) -> Table {
        let rows = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
            .collect();
        Table { rows, more }
    }

    #[test]
    fn fields_are_split_and_unquoted() {
        let text = "name,note\r\nAda,\"says \"\"hi\"\", twice\"\n\"two\nlines\",x\n";
        assert_eq!(
            parse(text, ',', 10, false),
            table(
                &[
                    &["name", "note"],
                    &["Ada", "says \"hi\", twice"],
                    &["two\nlines", "x"]
                ],
                false
            )
        );
        // No line break at the end, empty fields, tabs.
        assert_eq!(
            parse("a\t\tc\n1\t2", '\t', 10, false),
            table(&[&["a", "", "c"], &["1", "2"]], false)
        );
    }

    #[test]
    fn long_files_are_cut() {
        assert_eq!(
            parse("1\n2\n3\n4\n", ',', 2, false),
            table(&[&["1"], &["2"]], true)
        );
        // A preview that stops early drops its partial last line.
        assert_eq!(
            parse("a,b\n1,2\n3,", ',', 10, true),
            table(&[&["a", "b"], &["1", "2"]], true)
        );
        assert_eq!(delimiter_of("Data.CSV"), Some(','));
        assert_eq!(delimiter_of("x.tsv"), Some('\t'));
        assert_eq!(delimiter_of("notes.txt"), None);
    }
}
