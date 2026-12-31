//! The text of one-byte character codes in fonts without a `ToUnicode`
//! map: the standard encodings of the PDF reference (Annex D) and the
//! glyph names `Differences` gives.

/// A simple font's code-to-text table.
pub(crate) type CodeTable = Vec<Option<Box<str>>>;

/// The base encodings a simple font names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaseEncoding {
    /// `StandardEncoding`, also the default of most fonts.
    Standard,
    /// `WinAnsiEncoding`.
    WinAnsi,
    /// `MacRomanEncoding`.
    MacRoman,
    /// No text unless `Differences` gives some: symbol fonts, whose codes
    /// aren't letters.
    Empty,
}

impl BaseEncoding {
    /// The encoding named `name`, or `None` for a name not standard.
    pub(crate) fn named(name: &[u8]) -> Option<Self> {
        match name {
            b"StandardEncoding" => Some(Self::Standard),
            b"WinAnsiEncoding" => Some(Self::WinAnsi),
            b"MacRomanEncoding" | b"MacExpertEncoding" => Some(Self::MacRoman),
            _ => None,
        }
    }

    /// The table of 256 codes.
    pub(crate) fn table(self) -> CodeTable {
        (0..=255u8)
            .map(|code| self.text(code).map(String::into_boxed_str))
            .collect()
    }

    /// The text of `code`.
    fn text(self, code: u8) -> Option<String> {
        let c = match self {
            Self::Empty => None,
            Self::Standard => match code {
                // Printable ASCII; StandardEncoding's curly quotes at 0x27
                // and 0x60 are read as the plain ones a search types.
                0x20..=0x7e => Some(char::from(code)),
                0xa1..=0xff => {
                    return STANDARD_HIGH
                        .iter()
                        .find(|(at, _)| *at == code)
                        .and_then(|(_, name)| glyph_text(name.as_bytes()));
                }
                _ => None,
            },
            Self::WinAnsi => match code {
                // A hyphen, not the soft hyphen of Latin-1.
                0xad => Some('-'),
                0x20..=0x7e | 0xa0..=0xff => Some(char::from(code)),
                0x80..=0x9f => WIN_ANSI_80[usize::from(code - 0x80)],
                _ => None,
            },
            Self::MacRoman => match code {
                0x20..=0x7e => Some(char::from(code)),
                0x80..=0xff => MAC_ROMAN_HIGH.chars().nth(usize::from(code - 0x80)),
                _ => None,
            },
        };
        c.map(String::from)
    }
}

/// The text of the glyph named `name` (the Adobe Glyph List's rules, for
/// the names text fonts use): `uniXXXX` and `uXXXX` forms, ligatures
/// joined with `_`, suffixes after `.` dropped.
pub(crate) fn glyph_text(name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    let name = name.split('.').next().unwrap_or(name);
    if name.is_empty() {
        return None;
    }
    if name.contains('_') {
        let text: String = name
            .split('_')
            .filter_map(|part| glyph_text(part.as_bytes()))
            .collect();
        return (!text.is_empty()).then_some(text);
    }
    if let Some(hex) = name.strip_prefix("uni")
        && !hex.is_empty()
        && hex.len().is_multiple_of(4)
    {
        let text: Option<String> = hex
            .as_bytes()
            .chunks(4)
            .map(|group| {
                let group = std::str::from_utf8(group).ok()?;
                char::from_u32(u32::from_str_radix(group, 16).ok()?)
            })
            .collect();
        if text.is_some() {
            return text;
        }
    }
    if let Some(hex) = name.strip_prefix('u')
        && (4..=6).contains(&hex.len())
        && let Ok(value) = u32::from_str_radix(hex, 16)
        && let Some(c) = char::from_u32(value)
    {
        return Some(c.to_string());
    }
    match name {
        "ff" => return Some("ff".to_owned()),
        "ffi" => return Some("ffi".to_owned()),
        "ffl" => return Some("ffl".to_owned()),
        "fi" => return Some("fi".to_owned()),
        "fl" => return Some("fl".to_owned()),
        _ => {}
    }
    named_char(name).map(String::from)
}

/// The character of a single-character glyph name.
fn named_char(name: &str) -> Option<char> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next())
        && c.is_ascii_alphabetic()
    {
        return Some(c);
    }
    // Before Latin-1's names, where `space` and `hyphen` would be its
    // no-break space and soft hyphen.
    if let Some((_, c)) = NAMES.iter().find(|(known, _)| *known == name) {
        return Some(*c);
    }
    let at = LATIN_1.iter().position(|known| *known == name)?;
    char::from_u32(u32::try_from(at).ok()? + 0xa0)
}

/// The names of U+00A0 to U+00FF, in order.
const LATIN_1: [&str; 96] = [
    "space",
    "exclamdown",
    "cent",
    "sterling",
    "currency",
    "yen",
    "brokenbar",
    "section",
    "dieresis",
    "copyright",
    "ordfeminine",
    "guillemotleft",
    "logicalnot",
    "hyphen",
    "registered",
    "macron",
    "degree",
    "plusminus",
    "twosuperior",
    "threesuperior",
    "acute",
    "mu",
    "paragraph",
    "periodcentered",
    "cedilla",
    "onesuperior",
    "ordmasculine",
    "guillemotright",
    "onequarter",
    "onehalf",
    "threequarters",
    "questiondown",
    "Agrave",
    "Aacute",
    "Acircumflex",
    "Atilde",
    "Adieresis",
    "Aring",
    "AE",
    "Ccedilla",
    "Egrave",
    "Eacute",
    "Ecircumflex",
    "Edieresis",
    "Igrave",
    "Iacute",
    "Icircumflex",
    "Idieresis",
    "Eth",
    "Ntilde",
    "Ograve",
    "Oacute",
    "Ocircumflex",
    "Otilde",
    "Odieresis",
    "multiply",
    "Oslash",
    "Ugrave",
    "Uacute",
    "Ucircumflex",
    "Udieresis",
    "Yacute",
    "Thorn",
    "germandbls",
    "agrave",
    "aacute",
    "acircumflex",
    "atilde",
    "adieresis",
    "aring",
    "ae",
    "ccedilla",
    "egrave",
    "eacute",
    "ecircumflex",
    "edieresis",
    "igrave",
    "iacute",
    "icircumflex",
    "idieresis",
    "eth",
    "ntilde",
    "ograve",
    "oacute",
    "ocircumflex",
    "otilde",
    "odieresis",
    "divide",
    "oslash",
    "ugrave",
    "uacute",
    "ucircumflex",
    "udieresis",
    "yacute",
    "thorn",
    "ydieresis",
];

/// Other glyph names of text fonts: ASCII's punctuation and digits, and
/// the rest of the standard encodings.
const NAMES: &[(&str, char)] = &[
    ("space", ' '),
    ("hyphen", '-'),
    ("exclam", '!'),
    ("quotedbl", '"'),
    ("numbersign", '#'),
    ("dollar", '$'),
    ("percent", '%'),
    ("ampersand", '&'),
    ("quotesingle", '\''),
    ("parenleft", '('),
    ("parenright", ')'),
    ("asterisk", '*'),
    ("plus", '+'),
    ("comma", ','),
    ("period", '.'),
    ("slash", '/'),
    ("zero", '0'),
    ("one", '1'),
    ("two", '2'),
    ("three", '3'),
    ("four", '4'),
    ("five", '5'),
    ("six", '6'),
    ("seven", '7'),
    ("eight", '8'),
    ("nine", '9'),
    ("colon", ':'),
    ("semicolon", ';'),
    ("less", '<'),
    ("equal", '='),
    ("greater", '>'),
    ("question", '?'),
    ("at", '@'),
    ("bracketleft", '['),
    ("backslash", '\\'),
    ("bracketright", ']'),
    ("asciicircum", '^'),
    ("underscore", '_'),
    ("grave", '`'),
    ("braceleft", '{'),
    ("bar", '|'),
    ("braceright", '}'),
    ("asciitilde", '~'),
    ("minus", '-'),
    ("nbspace", '\u{a0}'),
    ("Euro", '€'),
    ("quotesinglbase", '‚'),
    ("florin", 'ƒ'),
    ("quotedblbase", '„'),
    ("ellipsis", '…'),
    ("dagger", '†'),
    ("daggerdbl", '‡'),
    ("circumflex", 'ˆ'),
    ("perthousand", '‰'),
    ("Scaron", 'Š'),
    ("guilsinglleft", '‹'),
    ("OE", 'Œ'),
    ("Zcaron", 'Ž'),
    ("quoteleft", '‘'),
    ("quoteright", '’'),
    ("quotedblleft", '“'),
    ("quotedblright", '”'),
    ("bullet", '•'),
    ("endash", '–'),
    ("emdash", '—'),
    ("tilde", '˜'),
    ("trademark", '™'),
    ("scaron", 'š'),
    ("guilsinglright", '›'),
    ("oe", 'œ'),
    ("zcaron", 'ž'),
    ("Ydieresis", 'Ÿ'),
    ("fraction", '⁄'),
    ("Lslash", 'Ł'),
    ("lslash", 'ł'),
    ("dotlessi", 'ı'),
    ("breve", '˘'),
    ("dotaccent", '˙'),
    ("ring", '˚'),
    ("hungarumlaut", '˝'),
    ("ogonek", '˛'),
    ("caron", 'ˇ'),
];

/// WinAnsiEncoding's codes 0x80 to 0x9F.
const WIN_ANSI_80: [Option<char>; 32] = [
    Some('€'),
    None,
    Some('‚'),
    Some('ƒ'),
    Some('„'),
    Some('…'),
    Some('†'),
    Some('‡'),
    Some('ˆ'),
    Some('‰'),
    Some('Š'),
    Some('‹'),
    Some('Œ'),
    None,
    Some('Ž'),
    None,
    None,
    Some('‘'),
    Some('’'),
    Some('“'),
    Some('”'),
    Some('•'),
    Some('–'),
    Some('—'),
    Some('˜'),
    Some('™'),
    Some('š'),
    Some('›'),
    Some('œ'),
    None,
    Some('ž'),
    Some('Ÿ'),
];

/// MacRomanEncoding's codes 0x80 to 0xFF, in order.
const MAC_ROMAN_HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø\
¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";

/// StandardEncoding's codes above 0xA0, by glyph name.
const STANDARD_HIGH: &[(u8, &str)] = &[
    (0xa1, "exclamdown"),
    (0xa2, "cent"),
    (0xa3, "sterling"),
    (0xa4, "fraction"),
    (0xa5, "yen"),
    (0xa6, "florin"),
    (0xa7, "section"),
    (0xa8, "currency"),
    (0xa9, "quotesingle"),
    (0xaa, "quotedblleft"),
    (0xab, "guillemotleft"),
    (0xac, "guilsinglleft"),
    (0xad, "guilsinglright"),
    (0xae, "fi"),
    (0xaf, "fl"),
    (0xb1, "endash"),
    (0xb2, "dagger"),
    (0xb3, "daggerdbl"),
    (0xb4, "periodcentered"),
    (0xb6, "paragraph"),
    (0xb7, "bullet"),
    (0xb8, "quotesinglbase"),
    (0xb9, "quotedblbase"),
    (0xba, "quotedblright"),
    (0xbb, "guillemotright"),
    (0xbc, "ellipsis"),
    (0xbd, "perthousand"),
    (0xbf, "questiondown"),
    (0xc1, "grave"),
    (0xc2, "acute"),
    (0xc3, "circumflex"),
    (0xc4, "tilde"),
    (0xc5, "macron"),
    (0xc6, "breve"),
    (0xc7, "dotaccent"),
    (0xc8, "dieresis"),
    (0xca, "ring"),
    (0xcb, "cedilla"),
    (0xcd, "hungarumlaut"),
    (0xce, "ogonek"),
    (0xcf, "caron"),
    (0xd0, "emdash"),
    (0xe1, "AE"),
    (0xe3, "ordfeminine"),
    (0xe8, "Lslash"),
    (0xe9, "Oslash"),
    (0xea, "OE"),
    (0xeb, "ordmasculine"),
    (0xf1, "ae"),
    (0xf5, "dotlessi"),
    (0xf8, "lslash"),
    (0xf9, "oslash"),
    (0xfa, "oe"),
    (0xfb, "germandbls"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_roman_has_128_characters() {
        assert_eq!(
            MAC_ROMAN_HIGH.chars().count(),
            128,
            "one character per code from 0x80"
        );
        assert_eq!(
            BaseEncoding::MacRoman.text(0x8e).as_deref(),
            Some("é"),
            "0x8E"
        );
        assert_eq!(
            BaseEncoding::MacRoman.text(0xde).as_deref(),
            Some("ﬁ"),
            "0xDE"
        );
    }

    #[test]
    fn standard_and_win_ansi_codes() {
        let text = |encoding: BaseEncoding, code| encoding.text(code);
        assert_eq!(
            text(BaseEncoding::Standard, 0xae).as_deref(),
            Some("fi"),
            "0xAE"
        );
        assert_eq!(
            text(BaseEncoding::Standard, 0xe1).as_deref(),
            Some("Æ"),
            "0xE1"
        );
        assert_eq!(
            text(BaseEncoding::WinAnsi, 0x93).as_deref(),
            Some("“"),
            "0x93"
        );
        assert_eq!(
            text(BaseEncoding::WinAnsi, 0xe9).as_deref(),
            Some("é"),
            "Latin-1"
        );
        assert_eq!(
            text(BaseEncoding::WinAnsi, 0xad).as_deref(),
            Some("-"),
            "hyphen"
        );
        assert_eq!(text(BaseEncoding::Empty, b'a'), None, "symbol fonts");
    }

    #[test]
    fn glyph_names() {
        for (name, text) in [
            ("a", "a"),
            ("eacute", "é"),
            ("space", " "),
            ("hyphen", "-"),
            ("nbspace", "\u{a0}"),
            ("quoteright", "’"),
            ("uni0041", "A"),
            ("uni00410042", "AB"),
            ("u1F600", "😀"),
            ("f_f_i", "ffi"),
            ("fi", "fi"),
            ("a.sc", "a"),
            ("seven.oldstyle", "7"),
        ] {
            assert_eq!(
                glyph_text(name.as_bytes()).as_deref(),
                Some(text),
                "glyph {name}"
            );
        }
        for name in ["g123", "cid42", ".notdef", "", "uniZZZZ"] {
            assert_eq!(glyph_text(name.as_bytes()), None, "glyph {name}");
        }
    }
}
