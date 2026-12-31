# Test documents

Made for these tests with LibreOffice 26.8 (a fresh profile, so no author
or printer), by converting files in this folder:

- `libreoffice-text.odt` from `libreoffice-text.html`
  (`soffice --headless --convert-to odt:writer8`);
- `libreoffice-picture.odt` from `libreoffice-picture.html`, whose
  picture is a 40 × 20 blue PNG written by a script
  (`soffice --headless --convert-to odt:writer8`);
- `libreoffice-sheet.ods` from a three-line CSV with one formula
  (`soffice --headless --convert-to ods`).
- `libreoffice-text.docx` and `libreoffice-picture.docx` from the two
  `.odt` files above
  (`soffice --headless --convert-to "docx:MS Word 2007 XML"`).
- `libreoffice-budget.ods` and `libreoffice-budget.xlsx` from a
  hand-written flat spreadsheet (`.fods`): two sheets, number, date and
  percentage formats, a merged cell and a formula
  (`soffice --headless --convert-to ods`, and
  `--convert-to "xlsx:Calc MS Excel 2007 XML"`).
- `libreoffice-deck.odp` and `libreoffice-deck.pptx` from a
  hand-written flat presentation (`.fodp`): a title slide, a slide of
  nested bullets with bold text and other letters, and one with a
  picture and a table (`soffice --headless --convert-to odp`, and
  `--convert-to "pptx:Impress MS PowerPoint 2007 XML"`).
- `libreoffice-formats.ods` from `libreoffice-formats.fods`, one column
  of 41 values under 32 hand-written number formats with no shown text
  (fixed, trimmed and padded decimals, General, a display factor,
  negatives in red and in brackets, a `[>1000]` condition, percentage,
  currency, scientific, fractions of one and two digits and a capped
  denominator, German marks and seconds, dates, weeks and quarters,
  times, AM/PM, elapsed hours, a serial date, boolean, text):
  LibreOffice wrote the text each value shows
  (`soffice --headless --convert-to ods`).

- `libreoffice-formulas.ods` from `libreoffice-formulas.fods`: a sheet
  of data and a sheet of 134 formulas without results (every function
  Larder knows, the operators, errors, a dependency below its user, a
  cycle and its user, and BESSELJ, which Larder doesn't know), with
  LibreOffice's calculation settings: LibreOffice worked them out
  (`soffice --headless --convert-to ods`).

The same files are read for their words by `tests/search_text.rs` and by
larder-service's content search tests (D-092).
