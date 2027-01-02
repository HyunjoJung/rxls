//! Bounded worksheet resolution and CSV/HTML/Markdown export helpers.

#![forbid(unsafe_code)]

use crate::error::ErrorDetails;
use rxls::{CsvFormulaPolicy, CsvNewline, CsvOptions, Sheet, SheetType, Workbook};

const MAX_XLSX_ROW: u32 = 1_048_575;
const MAX_XLSX_COL: u16 = 16_383;

/// Sheet selector passed from Python (`int` index or `str` name).
#[derive(Debug, Clone)]
pub(crate) enum SheetSelector {
    Index(usize),
    Name(String),
}

/// Resolve a worksheet by index or name, rejecting non-grid sheets.
pub(crate) fn resolve_worksheet<'a>(
    workbook: &'a Workbook,
    selector: &SheetSelector,
) -> Result<&'a Sheet, ErrorDetails> {
    let sheet = match selector {
        SheetSelector::Index(index) => workbook.sheets.get(*index).ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!(
                    "sheet index {index} out of range (sheets={})",
                    workbook.sheets.len()
                ),
                "sheet_index",
                None,
            )
        })?,
        SheetSelector::Name(name) => workbook.sheet_by_name(name).ok_or_else(|| {
            ErrorDetails::simple(
                "sheet_out_of_range",
                format!("unknown sheet name {name:?}"),
                "sheet_index",
                None,
            )
            .with_sheet(name.clone())
        })?,
    };

    if sheet.sheet_type() != SheetType::WorkSheet {
        return Err(ErrorDetails::simple(
            "sheet_out_of_range",
            format!("sheet {:?} is not a worksheet", sheet.name),
            "sheet_index",
            None,
        )
        .with_sheet(sheet.name.clone()));
    }
    Ok(sheet)
}

/// Resolve any sheet (including chart/macro sheets) by index or name.
pub(crate) fn resolve_sheet_index(
    workbook: &Workbook,
    selector: &SheetSelector,
) -> Result<usize, ErrorDetails> {
    match selector {
        SheetSelector::Index(index) => {
            if *index < workbook.sheets.len() {
                Ok(*index)
            } else {
                Err(ErrorDetails::simple(
                    "sheet_out_of_range",
                    format!(
                        "sheet index {index} out of range (sheets={})",
                        workbook.sheets.len()
                    ),
                    "sheet_index",
                    None,
                ))
            }
        }
        SheetSelector::Name(name) => workbook
            .sheets
            .iter()
            .position(|s| s.name == *name)
            .ok_or_else(|| {
                ErrorDetails::simple(
                    "sheet_out_of_range",
                    format!("unknown sheet name {name:?}"),
                    "sheet_index",
                    None,
                )
                .with_sheet(name.clone())
            }),
    }
}

/// Parse an A1 cell reference such as `"B2"` or `"$B$2"` into zero-based `(row, col)`.
pub(crate) fn parse_a1_cell(reference: &str) -> Option<(u32, u16)> {
    let bytes = reference.as_bytes();
    let mut i = usize::from(bytes.first() == Some(&b'$'));
    let mut column = 0u32;
    let mut letters = 0usize;
    while let Some(&byte) = bytes.get(i) {
        if !byte.is_ascii_alphabetic() {
            break;
        }
        column = column
            .checked_mul(26)?
            .checked_add(u32::from(byte.to_ascii_uppercase() - b'A') + 1)?;
        letters += 1;
        i += 1;
    }
    if letters == 0 || column == 0 || column > u32::from(MAX_XLSX_COL) + 1 {
        return None;
    }
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let digits_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if digits_start == i || i != bytes.len() || bytes.get(digits_start) == Some(&b'0') {
        return None;
    }
    let row = reference[digits_start..].parse::<u32>().ok()?;
    if row == 0 || row > MAX_XLSX_ROW + 1 {
        return None;
    }
    Some((row - 1, u16::try_from(column - 1).ok()?))
}

/// Parse an A1 range such as `"A1:C10"` or `"B2"` into zero-based inclusive `(r0, c0, r1, c1)`.
pub(crate) fn parse_a1_range(reference: &str) -> Option<(u32, u16, u32, u16)> {
    if reference.chars().any(char::is_control) {
        return None;
    }
    let trimmed = reference.trim_matches(' ');
    let (first, last) = trimmed.split_once(':').unwrap_or((trimmed, trimmed));
    let (r0, c0) = parse_a1_cell(first)?;
    let (r1, c1) = parse_a1_cell(last)?;
    (r0 <= r1 && c0 <= c1).then_some((r0, c0, r1, c1))
}

/// Build validated `CsvOptions` from Python parameters.
pub(crate) fn build_csv_options(
    delimiter: &str,
    newline: &str,
    bom: bool,
    formula_policy: &str,
    max_output_bytes: usize,
) -> Result<CsvOptions, ErrorDetails> {
    let mut chars = delimiter.chars();
    let delim = match (chars.next(), chars.next()) {
        (Some(ch), None) => ch,
        _ => {
            return Err(ErrorDetails::simple(
                "invalid_export_delimiter",
                format!("delimiter must be a single Unicode character, got {delimiter:?}"),
                "output",
                Some(delimiter.to_string()),
            ));
        }
    };
    if matches!(delim, '"' | '\r' | '\n') {
        return Err(ErrorDetails::simple(
            "invalid_export_delimiter",
            format!("invalid CSV delimiter {delim:?}"),
            "output",
            Some(format!("CSV delimiter {delim:?}")),
        ));
    }

    let nl = match newline {
        "lf" | "\n" => CsvNewline::Lf,
        "crlf" | "\r\n" => CsvNewline::CrLf,
        other => {
            return Err(ErrorDetails::invalid_argument(
                format!("unsupported newline policy {other:?}; expected 'lf' or 'crlf'"),
                "output",
            ));
        }
    };

    let policy = match formula_policy {
        "preserve" => CsvFormulaPolicy::Preserve,
        "escape" => CsvFormulaPolicy::Escape,
        other => {
            return Err(ErrorDetails::invalid_argument(
                format!("unsupported formula_policy {other:?}; expected 'preserve' or 'escape'"),
                "output",
            ));
        }
    };

    Ok(CsvOptions {
        delimiter: delim,
        newline: nl,
        bom,
        formula_policy: policy,
        max_output_bytes,
    })
}

/// Export a worksheet (whole sheet or A1 range) to bounded CSV.
pub(crate) fn export_sheet_csv(
    sheet: &Sheet,
    cell_range: Option<&str>,
    options: CsvOptions,
) -> Result<String, ErrorDetails> {
    match cell_range {
        None => rxls::export_csv(sheet, options).map_err(|e| ErrorDetails::from_csv_error(&e)),
        Some(raw) => {
            let rect = parse_a1_range(raw).ok_or_else(|| {
                ErrorDetails::invalid_argument(format!("invalid A1 cell range {raw:?}"), "output")
            })?;
            export_csv_rectangle(sheet, rect, options)
        }
    }
}

/// Export a worksheet to bounded HTML.
pub(crate) fn export_sheet_html(
    sheet: &Sheet,
    max_output_bytes: usize,
) -> Result<String, ErrorDetails> {
    rxls::export_html(sheet, max_output_bytes).map_err(|e| ErrorDetails::from_markup_error(&e))
}

/// Export a worksheet to bounded Markdown.
pub(crate) fn export_sheet_markdown(
    sheet: &Sheet,
    max_output_bytes: usize,
) -> Result<String, ErrorDetails> {
    rxls::export_markdown(sheet, max_output_bytes).map_err(|e| ErrorDetails::from_markup_error(&e))
}

fn should_escape_formula_field(value: &str, options: CsvOptions) -> bool {
    matches!(options.formula_policy, CsvFormulaPolicy::Escape)
        && value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
}

fn csv_field_needs_quotes(value: &str, options: CsvOptions) -> bool {
    should_escape_formula_field(value, options)
        || value
            .chars()
            .any(|ch| ch == options.delimiter || matches!(ch, '"' | '\r' | '\n'))
}

fn csv_field_encoded_len(value: &str, options: CsvOptions) -> usize {
    let escaped = should_escape_formula_field(value, options);
    if !escaped && !csv_field_needs_quotes(value, options) {
        return value.len();
    }
    let extra_quotes = value.bytes().filter(|&b| b == b'"').count();
    value
        .len()
        .saturating_add(extra_quotes)
        .saturating_add(if escaped { 3 } else { 2 })
}

fn push_csv_field(out: &mut String, value: &str, options: CsvOptions) {
    let escaped = should_escape_formula_field(value, options);
    if !escaped && !csv_field_needs_quotes(value, options) {
        out.push_str(value);
        return;
    }
    out.push('"');
    if escaped {
        out.push('\'');
    }
    for ch in value.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}

/// Export a rectangular A1 selection, matching `rxls csv --range` semantics
/// (preserving blank rows and columns) without a trailing record separator so
/// full-sheet and range exports share the same record-framing contract.
fn export_csv_rectangle(
    sheet: &Sheet,
    (top, left, bottom, right): (u32, u16, u32, u16),
    options: CsvOptions,
) -> Result<String, ErrorDetails> {
    let newline = match options.newline {
        CsvNewline::Lf => "\n",
        CsvNewline::CrLf => "\r\n",
        _ => "\n",
    };
    let bom = if options.bom { "\u{FEFF}" } else { "" };
    let limit = options.max_output_bytes;
    let too_large = || {
        ErrorDetails::simple(
            "output_too_large",
            format!("CSV output exceeds the configured {limit}-byte limit"),
            "output",
            Some(format!("CSV output limit is {limit} bytes")),
        )
    };

    let row_count = usize::try_from(bottom - top + 1).map_err(|_| too_large())?;
    let sep_per_row = usize::from(right - left)
        .checked_mul(options.delimiter.len_utf8())
        .ok_or_else(too_large)?;
    let total_seps = row_count.checked_mul(sep_per_row).ok_or_else(too_large)?;
    let total_newlines = row_count
        .saturating_sub(1)
        .checked_mul(newline.len())
        .ok_or_else(too_large)?;
    let mut required = bom
        .len()
        .checked_add(total_seps)
        .and_then(|v| v.checked_add(total_newlines))
        .filter(|&size| size <= limit)
        .ok_or_else(too_large)?;

    for cell in sheet.display_cells_in_range(top, left, bottom, right) {
        required = required
            .checked_add(csv_field_encoded_len(cell.formatted, options))
            .filter(|&size| size <= limit)
            .ok_or_else(too_large)?;
    }

    let mut out = String::new();
    out.try_reserve_exact(required).map_err(|_| too_large())?;
    out.push_str(bom);

    let mut cells = sheet
        .display_cells_in_range(top, left, bottom, right)
        .peekable();
    for row in top..=bottom {
        if row > top {
            out.push_str(newline);
        }
        let mut col = left;
        while let Some(cell) = cells.next_if(|c| c.row == row) {
            for _ in col..cell.col {
                out.push(options.delimiter);
            }
            push_csv_field(&mut out, cell.formatted, options);
            col = cell.col;
        }
        for _ in col..right {
            out.push(options.delimiter);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a1_ranges_and_rejects_invalid_ones() {
        assert_eq!(parse_a1_range("A1:B2"), Some((0, 0, 1, 1)));
        assert_eq!(parse_a1_range("$C$3"), Some((2, 2, 2, 2)));
        assert_eq!(parse_a1_range("B2:A1"), None);
        assert_eq!(parse_a1_range("A0:B2"), None);
        assert_eq!(parse_a1_range("A01:B2"), None);
        assert_eq!(parse_a1_range("A1\n"), None);
        assert_eq!(parse_a1_range("\tA1:B2"), None);
        assert_eq!(parse_a1_range("XFE1"), None);
    }

    #[test]
    fn rectangle_csv_preserves_blank_rows_and_enforces_limit() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, "head");
        sheet.write(0, 1, "=1+1");
        sheet.write(2, 1, 42.0);

        let csv = export_sheet_csv(sheet, Some("A1:B3"), CsvOptions::default()).unwrap();
        assert_eq!(csv, "head,=1+1\n,\n,42");

        let escaped = export_sheet_csv(
            sheet,
            Some("A1:B3"),
            CsvOptions {
                formula_policy: CsvFormulaPolicy::Escape,
                ..CsvOptions::default()
            },
        )
        .unwrap();
        assert_eq!(escaped, "head,\"'=1+1\"\n,\n,42");

        let too_small = export_sheet_csv(
            sheet,
            Some("A1:B3"),
            CsvOptions {
                max_output_bytes: 4,
                ..CsvOptions::default()
            },
        );
        assert_eq!(too_small.unwrap_err().kind, "output_too_large");
    }
}
