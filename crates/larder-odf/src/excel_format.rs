//! Excel's number format codes (`#,##0.00`, `yyyy-mm-dd`, `[Red]0%`)
//! read as Larder's number formats, for workbooks made editable copies
//! (D-106). The first section is read: Excel's for positive numbers, or
//! for all of them; conditions and the other sections aren't kept.

use crate::FormatKind;
use crate::FormatPart;
use crate::NumberFormat;
use crate::data_style::Denominator;
use crate::data_style::NumberPart;

/// The longest format code read, as Excel allows.
const MAX_CODE: usize = 255;

/// The most decimals or digits read of one placeholder run.
const MAX_DIGITS: u8 = 30;

/// Currency symbols a format may write as plain text.
const CURRENCY_SYMBOLS: [&str; 14] = [
    "$", "€", "£", "¥", "₹", "₽", "₩", "₪", "₫", "₺", "₴", "₱", "₦", "฿",
];

/// One piece of a format code.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// Text shown as it is.
    Text(String),
    /// A digit placeholder: `0`, `#` or `?`.
    Digit(char),
    /// `.`
    Point,
    /// `,`
    Comma,
    /// `/`
    Slash,
    /// `E+` or `E-`.
    Exponent,
    /// `%`
    Percent,
    /// `@`
    TextContent,
    /// `General`.
    General,
    /// A run of one date or time letter: `yyyy`, `mm`, `d`.
    Date(char, usize),
    /// Elapsed time: `[h]`, `[mm]`, `[ss]`.
    Elapsed(char, usize),
    /// `AM/PM` or `A/P`.
    AmPm,
    /// A currency symbol: `[$€-407]`.
    Currency(String),
    /// A colour: `[Red]`, as `#rrggbb`.
    Color(&'static str),
}

/// The format `code`; `None` for General, an empty code, or one past
/// [`MAX_CODE`].
pub(crate) fn read(code: &str) -> Option<NumberFormat> {
    if code.is_empty() || code.chars().count() > MAX_CODE {
        return None;
    }
    // A condition (`[>1000]`) picks among the sections by the value:
    // shown as General.
    if code
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'[' && matches!(pair[1], b'<' | b'>' | b'='))
    {
        return None;
    }
    if is_boolean(code) {
        return Some(NumberFormat {
            kind: FormatKind::Boolean,
            parts: vec![FormatPart::Boolean],
            color: None,
            maps: Vec::new(),
            language: None,
            country: None,
            wrap_hours: true,
        });
    }
    let section = first_section(code);
    let tokens = tokens(section);
    build(&tokens)
}

/// Whether `code` is how booleans are written: three sections of text
/// only, the first two the same (`"TRUE";"TRUE";"FALSE"`, or another
/// language's words).
fn is_boolean(code: &str) -> bool {
    let sections: Vec<&str> = code.split(';').collect();
    let words: Vec<String> = sections
        .iter()
        .map(|section| section.trim_matches('"').replace('\\', ""))
        .collect();
    sections.len() == 3
        && sections.iter().all(|section| {
            section.len() >= 2
                && section.starts_with('"')
                && section.ends_with('"')
                && !section[1..section.len() - 1].contains('"')
        })
        && words[0] == words[1]
        && !words[0].is_empty()
        && words[0] != words[2]
}

/// The first section of `code` (`;` apart, outside quotes and escapes).
fn first_section(code: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (at, c) in code.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == '\\' && !quoted {
            escaped = true;
        } else if c == ';' && !quoted {
            return &code[..at];
        }
    }
    code
}

/// The tokens of the section `section`.
fn tokens(section: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = section.chars().collect();
    let mut at = 0;
    let text = |tokens: &mut Vec<Token>, piece: &str| {
        if let Some(Token::Text(last)) = tokens.last_mut() {
            last.push_str(piece);
        } else {
            tokens.push(Token::Text(piece.to_owned()));
        }
    };
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '"' => {
                let mut quoted = String::new();
                while let Some(&next) = chars.get(at) {
                    at += 1;
                    if next == '"' {
                        break;
                    }
                    quoted.push(next);
                }
                text(&mut tokens, &quoted);
            }
            '\\' => {
                if let Some(&next) = chars.get(at) {
                    at += 1;
                    text(&mut tokens, &next.to_string());
                }
            }
            // Room for a character, and filling: nothing shown.
            '_' | '*' => at += 1,
            '[' => {
                let mut inside = String::new();
                while let Some(&next) = chars.get(at) {
                    at += 1;
                    if next == ']' {
                        break;
                    }
                    inside.push(next);
                }
                if let Some(token) = bracketed(&inside) {
                    tokens.push(token);
                }
            }
            '0' | '#' | '?' => tokens.push(Token::Digit(c)),
            '.' => tokens.push(Token::Point),
            ',' => tokens.push(Token::Comma),
            '/' => tokens.push(Token::Slash),
            '%' => tokens.push(Token::Percent),
            '@' => tokens.push(Token::TextContent),
            'E' | 'e' if matches!(chars.get(at), Some('+' | '-')) => {
                at += 1;
                tokens.push(Token::Exponent);
            }
            _ if starts_with_ignoring_case(&chars[at - 1..], "general") => {
                at += "general".len() - 1;
                tokens.push(Token::General);
            }
            _ if starts_with_ignoring_case(&chars[at - 1..], "am/pm") => {
                at += "am/pm".len() - 1;
                tokens.push(Token::AmPm);
            }
            _ if starts_with_ignoring_case(&chars[at - 1..], "a/p") => {
                at += "a/p".len() - 1;
                tokens.push(Token::AmPm);
            }
            _ if matches!(c.to_ascii_lowercase(), 'y' | 'm' | 'd' | 'h' | 's') => {
                let letter = c.to_ascii_lowercase();
                let mut count = 1;
                while chars
                    .get(at)
                    .is_some_and(|next| next.to_ascii_lowercase() == letter)
                {
                    at += 1;
                    count += 1;
                }
                tokens.push(Token::Date(letter, count));
            }
            _ => text(&mut tokens, &c.to_string()),
        }
    }
    tokens
}

/// Whether `chars` start with `word`, ignoring ASCII case.
fn starts_with_ignoring_case(chars: &[char], word: &str) -> bool {
    word.chars().count() <= chars.len()
        && word
            .chars()
            .zip(chars)
            .all(|(want, have)| want.eq_ignore_ascii_case(have))
}

/// What `[inside]` means: a currency, elapsed time or a colour; `None`
/// for a condition or anything else.
fn bracketed(inside: &str) -> Option<Token> {
    if let Some(currency) = inside.strip_prefix('$') {
        let symbol = currency.split('-').next().unwrap_or_default();
        return (!symbol.is_empty()).then(|| Token::Currency(symbol.to_owned()));
    }
    let lower = inside.to_ascii_lowercase();
    if let Some(first) = lower.chars().next()
        && matches!(first, 'h' | 'm' | 's')
        && lower.chars().all(|c| c == first)
    {
        return Some(Token::Elapsed(first, lower.len()));
    }
    let color = match lower.as_str() {
        "black" => "#000000",
        "white" => "#ffffff",
        "red" => "#ff0000",
        "green" => "#00ff00",
        "blue" => "#0000ff",
        "yellow" => "#ffff00",
        "magenta" => "#ff00ff",
        "cyan" => "#00ffff",
        _ => return None,
    };
    Some(Token::Color(color))
}

/// The number format of `tokens`; `None` if it is General.
fn build(tokens: &[Token]) -> Option<NumberFormat> {
    let mut parts: Vec<FormatPart> = Vec::new();
    let mut color = None;
    let mut wrap_hours = true;
    let mut percent = false;
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        at += 1;
        match token {
            Token::Text(text) => push_text(&mut parts, text),
            Token::Percent => {
                percent = true;
                push_text(&mut parts, "%");
            }
            Token::TextContent => parts.push(FormatPart::TextContent),
            Token::General => parts.push(FormatPart::Number(NumberPart {
                decimals: None,
                min_decimals: 0,
                min_integer: 1,
                grouping: false,
                display_factor: 1.0,
            })),
            Token::Currency(symbol) => parts.push(FormatPart::Currency(symbol.clone())),
            Token::Color(hex) => color = Some((*hex).to_owned()),
            Token::AmPm => parts.push(FormatPart::AmPm),
            Token::Elapsed(letter, count) => {
                wrap_hours = false;
                parts.push(time_part(*letter, *count));
            }
            Token::Date(letter, count) => {
                let part = match letter {
                    'y' => FormatPart::Year { long: *count > 2 },
                    'd' if *count >= 3 => FormatPart::DayOfWeek { long: *count > 3 },
                    'd' => FormatPart::Day { long: *count > 1 },
                    'm' if is_minutes(tokens, at - 1) => FormatPart::Minutes { long: *count > 1 },
                    'm' => FormatPart::Month {
                        long: *count == 2 || *count >= 4,
                        textual: *count >= 3,
                    },
                    _ => time_part(*letter, *count),
                };
                // Seconds' decimals: `ss.00`.
                if let FormatPart::Seconds { long, .. } = part {
                    let mut decimals: u8 = 0;
                    if tokens.get(at) == Some(&Token::Point) {
                        while tokens.get(at + 1 + usize::from(decimals)) == Some(&Token::Digit('0'))
                            && decimals < 9
                        {
                            decimals += 1;
                        }
                        if decimals > 0 {
                            at += 1 + usize::from(decimals);
                        }
                    }
                    parts.push(FormatPart::Seconds { long, decimals });
                } else {
                    parts.push(part);
                }
            }
            Token::Digit(_) | Token::Point => {
                at -= 1;
                let (part, next) = number(tokens, at);
                parts.push(part);
                at = next;
            }
            // Outside a number: text.
            Token::Comma => push_text(&mut parts, ","),
            Token::Slash => push_text(&mut parts, "/"),
            Token::Exponent => push_text(&mut parts, "E+"),
        }
    }
    // A currency's symbol written as text, `"€"#,##0.00`, is one.
    if parts
        .iter()
        .any(|part| matches!(part, FormatPart::Number(_)))
        && !parts
            .iter()
            .any(|part| matches!(part, FormatPart::Currency(_)))
    {
        for part in &mut parts {
            if let FormatPart::Text(text) = part
                && let symbol = text.trim()
                && CURRENCY_SYMBOLS.contains(&symbol)
            {
                *part = FormatPart::Currency(symbol.to_owned());
                break;
            }
        }
    }
    let has = |test: fn(&FormatPart) -> bool| parts.iter().any(test);
    let date = has(|part| {
        matches!(
            part,
            FormatPart::Year { .. }
                | FormatPart::Month { .. }
                | FormatPart::Day { .. }
                | FormatPart::DayOfWeek { .. }
        )
    });
    let time = has(|part| {
        matches!(
            part,
            FormatPart::Hours { .. } | FormatPart::Minutes { .. } | FormatPart::Seconds { .. }
        )
    });
    let kind = if has(|part| matches!(part, FormatPart::TextContent)) {
        FormatKind::Text
    } else if date {
        FormatKind::Date
    } else if time {
        FormatKind::Time
    } else if percent {
        FormatKind::Percentage
    } else if has(|part| matches!(part, FormatPart::Currency(_))) {
        FormatKind::Currency
    } else {
        FormatKind::Number
    };
    let general_only = matches!(
        parts.as_slice(),
        [FormatPart::Number(NumberPart { decimals: None, .. })]
    );
    if parts.is_empty() || (general_only && color.is_none()) {
        return None;
    }
    Some(NumberFormat {
        kind,
        parts,
        color,
        maps: Vec::new(),
        language: None,
        country: None,
        wrap_hours,
    })
}

/// Adds `text` to `parts`, joined to text before it.
fn push_text(parts: &mut Vec<FormatPart>, text: &str) {
    if let Some(FormatPart::Text(last)) = parts.last_mut() {
        last.push_str(text);
    } else {
        parts.push(FormatPart::Text(text.to_owned()));
    }
}

/// Hours, minutes or seconds for `letter` written `count` times.
fn time_part(letter: char, count: usize) -> FormatPart {
    let long = count > 1;
    match letter {
        'h' => FormatPart::Hours { long },
        'm' => FormatPart::Minutes { long },
        _ => FormatPart::Seconds { long, decimals: 0 },
    }
}

/// Whether the `m` at `at` means minutes: after hours, or before
/// seconds, with only text between.
fn is_minutes(tokens: &[Token], at: usize) -> bool {
    let is_time = |token: &Token, letters: &[char]| match token {
        Token::Date(letter, _) | Token::Elapsed(letter, _) => letters.contains(letter),
        _ => false,
    };
    let skippable = |token: &Token| matches!(token, Token::Text(_));
    let before = tokens[..at].iter().rev().find(|token| !skippable(token));
    let after = tokens[at + 1..].iter().find(|token| !skippable(token));
    before.is_some_and(|token| is_time(token, &['h']))
        || after.is_some_and(|token| is_time(token, &['s']))
}

/// The number starting at `start` in `tokens`: fixed, scientific or a
/// fraction, and where what follows it starts.
fn number(tokens: &[Token], start: usize) -> (FormatPart, usize) {
    let mut at = start;
    let mut integer = String::new();
    let mut decimals = String::new();
    let mut grouping = false;
    let mut trailing_commas: u8 = 0;
    let mut after_point = false;
    while let Some(token) = tokens.get(at) {
        match token {
            Token::Digit(c) => {
                if trailing_commas > 0 && !after_point {
                    grouping = true;
                }
                trailing_commas = 0;
                if after_point {
                    decimals.push(*c);
                } else {
                    integer.push(*c);
                }
            }
            Token::Point if !after_point => after_point = true,
            Token::Comma => trailing_commas = trailing_commas.saturating_add(1),
            _ => break,
        }
        at += 1;
    }
    let count = |text: &str, wanted: char| {
        u8::try_from(text.chars().filter(|c| *c == wanted).count())
            .unwrap_or(MAX_DIGITS)
            .min(MAX_DIGITS)
    };
    let min_integer = count(&integer, '0');
    let all_decimals = u8::try_from(decimals.chars().count())
        .unwrap_or(MAX_DIGITS)
        .min(MAX_DIGITS);
    // `0.0##`: the zeros first.
    let min_decimals = u8::try_from(decimals.chars().take_while(|c| *c == '0').count())
        .unwrap_or(MAX_DIGITS)
        .min(all_decimals);
    // A fraction: `# ?/?`, `0 ?/16`, `?/?`.
    if let Some(fraction) = fraction(tokens, start, &integer, min_integer) {
        return fraction;
    }
    if tokens.get(at) == Some(&Token::Exponent) {
        at += 1;
        let mut exponent: u8 = 0;
        while matches!(tokens.get(at), Some(Token::Digit(_))) {
            exponent = exponent.saturating_add(1);
            at += 1;
        }
        return (
            FormatPart::Scientific {
                decimals: all_decimals,
                min_integer: min_integer.max(1),
                min_exponent: exponent.clamp(1, MAX_DIGITS),
            },
            at,
        );
    }
    let mut display_factor = 1.0;
    for _ in 0..trailing_commas.min(3) {
        display_factor *= 1000.0;
    }
    (
        FormatPart::Number(NumberPart {
            decimals: Some(all_decimals),
            min_decimals,
            min_integer,
            grouping,
            display_factor,
        }),
        at,
    )
}

/// The fraction starting at `start`, if it is one: placeholders for the
/// whole part (`integer`), a space, placeholders for the numerator, `/`,
/// then placeholders or a fixed denominator.
fn fraction(
    tokens: &[Token],
    start: usize,
    integer: &str,
    min_integer: u8,
) -> Option<(FormatPart, usize)> {
    let mut at = start;
    let digits = |at: &mut usize| {
        let mut count: u8 = 0;
        while matches!(tokens.get(*at), Some(Token::Digit(_))) {
            count = count.saturating_add(1);
            *at += 1;
        }
        count
    };
    let first = digits(&mut at);
    let (whole, numerator) = match tokens.get(at) {
        Some(Token::Text(space)) if space.trim().is_empty() && !integer.is_empty() => {
            at += 1;
            let numerator = digits(&mut at);
            (Some(first), numerator)
        }
        _ => (None, first),
    };
    if numerator == 0 || tokens.get(at) != Some(&Token::Slash) {
        return None;
    }
    at += 1;
    let denominator = match tokens.get(at) {
        Some(Token::Text(text)) => {
            let fixed: String = text.chars().take_while(char::is_ascii_digit).collect();
            let value = fixed.parse::<u32>().ok().filter(|value| *value > 0)?;
            if fixed.len() == text.len() {
                at += 1;
            } else {
                return None;
            }
            Denominator::Fixed(value)
        }
        _ => {
            let count = digits(&mut at);
            if count == 0 {
                return None;
            }
            Denominator::Digits(count.min(9))
        }
    };
    Some((
        FormatPart::Fraction {
            min_integer: whole.map_or(0, |_| min_integer),
            min_numerator: numerator.min(MAX_DIGITS),
            denominator,
        },
        at,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formats_are_read() {
        assert_eq!(read("General"), None);
        assert_eq!(read(""), None);
        assert_eq!(read("#,##0.00"), Some(NumberFormat::number(2, true)));
        assert_eq!(read("0"), Some(NumberFormat::number(0, false)));
        assert_eq!(read("0.0%"), Some(NumberFormat::percentage(1)));
        assert_eq!(read("0.00E+00"), Some(NumberFormat::scientific(2)));
        assert_eq!(read("yyyy\\-mm\\-dd"), Some(NumberFormat::iso_date()));
        assert_eq!(read("yyyy-mm-dd"), Some(NumberFormat::iso_date()));
        assert_eq!(read("hh:mm:ss"), Some(NumberFormat::time()));
        assert_eq!(read("[$€-407]#,##0.00"), Some(NumberFormat::currency("€")));
        assert_eq!(
            read("\"€\"#,##0.00;[Red]\\-\"€\"#,##0.00"),
            Some(NumberFormat::currency("€"))
        );
    }

    #[test]
    fn dates_times_and_the_rest_are_read() {
        let red = read("[Red]0.0##").expect("a format");
        assert_eq!(red.color.as_deref(), Some("#ff0000"));
        assert_eq!(
            red.parts,
            [FormatPart::Number(NumberPart {
                decimals: Some(3),
                min_decimals: 1,
                min_integer: 1,
                grouping: false,
                display_factor: 1.0,
            })]
        );
        let elapsed = read("[h]:mm").expect("a format");
        assert!(!elapsed.wrap_hours);
        assert_eq!(elapsed.kind, FormatKind::Time);
        assert_eq!(
            elapsed.parts,
            [
                FormatPart::Hours { long: false },
                FormatPart::Text(":".to_owned()),
                FormatPart::Minutes { long: true },
            ]
        );
        let long = read("dddd, mmmm d, yyyy").expect("a format");
        assert_eq!(
            long.parts,
            [
                FormatPart::DayOfWeek { long: true },
                FormatPart::Text(", ".to_owned()),
                FormatPart::Month {
                    long: true,
                    textual: true,
                },
                FormatPart::Text(" ".to_owned()),
                FormatPart::Day { long: false },
                FormatPart::Text(", ".to_owned()),
                FormatPart::Year { long: true },
            ]
        );
        let clock = read("h:mm AM/PM").expect("a format");
        assert_eq!(clock.parts.last(), Some(&FormatPart::AmPm));
        let seconds = read("mm:ss.00").expect("a format");
        assert_eq!(
            seconds.parts,
            [
                FormatPart::Minutes { long: true },
                FormatPart::Text(":".to_owned()),
                FormatPart::Seconds {
                    long: true,
                    decimals: 2,
                },
            ]
        );
        assert_eq!(
            read("# ?/16").expect("a format").parts,
            [FormatPart::Fraction {
                min_integer: 0,
                min_numerator: 1,
                denominator: Denominator::Fixed(16),
            }]
        );
        assert_eq!(
            read("?/??").expect("a format").parts,
            [FormatPart::Fraction {
                min_integer: 0,
                min_numerator: 1,
                denominator: Denominator::Digits(2),
            }]
        );
        let thousands = read("0.0,\"k\"").expect("a format");
        assert!(matches!(
            thousands.parts[0],
            FormatPart::Number(NumberPart { display_factor, .. }) if display_factor == 1000.0
        ));
        assert_eq!(read("@").expect("a format").kind, FormatKind::Text);
        assert_eq!(
            read("[>1000]0,\"K\";0"),
            None,
            "a condition shows as General"
        );
    }
}
