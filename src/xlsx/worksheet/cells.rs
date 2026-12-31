use super::super::style::Styles;
use super::super::SharedString;
use crate::{format, Cell, CellEntry, CellText};

/// Parsed OOXML `<c t="…">` cell type (ECMA-376 §18.18.11 `ST_CellType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CellType {
    /// Numeric cell (`t="n"`, omitted, or unrecognized fallback).
    #[default]
    Number,
    /// Shared-string table index (`t="s"`).
    SharedString,
    /// Inline string (`t="inlineStr"`).
    InlineString,
    /// Formula string result (`t="str"`).
    FormulaString,
    /// Boolean cell (`t="b"`).
    Bool,
    /// Error cell (`t="e"`).
    Error,
    /// ISO-8601 date/time cell (`t="d"`).
    IsoDate,
}

impl CellType {
    pub(crate) fn from_attr(value: &str) -> Self {
        match value {
            "s" => Self::SharedString,
            "inlineStr" => Self::InlineString,
            "str" => Self::FormulaString,
            "b" => Self::Bool,
            "e" => Self::Error,
            "d" => Self::IsoDate,
            _ => Self::Number,
        }
    }
}

/// Fast path for signed ASCII integers up to 15 digits (all of which are
/// exactly representable in IEEE-754 `f64`'s 53-bit significand, since
/// `2^53 = 9_007_199_254_740_992 > 10^15`). Decimals, exponents, and longer
/// values delegate to `str::parse::<f64>()`.
#[inline]
pub(crate) fn parse_xlsx_number(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if !bytes.is_empty() {
        let (neg, digits) = match bytes[0] {
            b'-' => (true, &bytes[1..]),
            b'+' => (false, &bytes[1..]),
            _ => (false, bytes),
        };
        if !digits.is_empty() && digits.len() <= 15 {
            let mut acc = 0u64;
            let mut all_digits = true;
            for &b in digits {
                if b.is_ascii_digit() {
                    acc = acc * 10 + u64::from(b - b'0');
                } else {
                    all_digits = false;
                    break;
                }
            }
            if all_digits {
                let value = acc as f64;
                return Some(if neg { -value } else { value });
            }
        }
    }
    s.parse::<f64>().ok()
}

pub(super) enum BuildCell {
    Empty,
    BudgetExceeded,
    Entry(CellEntry),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_cell(
    row: u32,
    col: u16,
    ctype: CellType,
    style_idx: usize,
    value: &str,
    formula: &str,
    shared: &[SharedString],
    styles: &Styles,
    date1904: bool,
    text_budget_remaining: usize,
) -> BuildCell {
    // The cached value (the displayed result), if one is present and parseable.
    let cached: Option<(Cell, CellText)> = match ctype {
        CellType::SharedString => match value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|idx| shared.get(idx))
        {
            Some(shared) => {
                // Avoid cloning a huge shared string only to discard it when the
                // workbook text budget is already insufficient for the entry.
                let min_cost = RETAINED_CELL_RECORD_BYTES
                    .saturating_add(shared.text.len())
                    .saturating_add(if formula.is_empty() {
                        0
                    } else {
                        formula.len().saturating_add(RETAINED_BOXED_CELL_BYTES)
                    });
                if min_cost > text_budget_remaining {
                    return BuildCell::BudgetExceeded;
                }
                let text = match styles.compiled_custom_format(style_idx) {
                    Some(compiled) => match compiled.render_text(&shared.text) {
                        Some(rendered) => CellText::Explicit(rendered),
                        None => CellText::SameAsValue,
                    },
                    None => CellText::SameAsValue,
                };
                Some((Cell::Text(shared.text.clone()), text))
            }
            None => None,
        },
        CellType::FormulaString | CellType::InlineString if !value.is_empty() => {
            let text = match styles.compiled_custom_format(style_idx) {
                Some(compiled) => match compiled.render_text(value) {
                    Some(rendered) => CellText::Explicit(rendered),
                    None => CellText::SameAsValue,
                },
                None => CellText::SameAsValue,
            };
            Some((Cell::Text(value.to_string()), text))
        }
        CellType::Bool if !value.trim().is_empty() => {
            let b = value.trim() == "1";
            Some((Cell::Bool(b), CellText::SameAsValue))
        }
        CellType::Error if !value.is_empty() => {
            Some((Cell::Error(value.to_string()), CellText::SameAsValue))
        }
        // ISO-8601 date/time cell (`t="d"`, emitted by some non-Excel writers).
        CellType::IsoDate if !value.is_empty() => format::iso_date_to_serial(value).map(|serial| {
            // The shared parser uses Gregorian days since 1899-12-30. Adapt
            // calendar dates to this workbook's serial system, including the
            // 1900 system's fictitious leap day. Time-only values have no epoch.
            // https://support.microsoft.com/en-us/excel/date-systems-in-excel
            let serial = if value.as_bytes().get(2) == Some(&b':') {
                serial
            } else if date1904 {
                serial - 1_462.0
            } else if (2.0..61.0).contains(&serial) {
                serial - 1.0
            } else {
                serial
            };
            let display = if let Some(compiled) = styles.compiled_custom_format(style_idx) {
                compiled.render_number(serial, date1904)
            } else if styles.kind(style_idx).is_datetime() {
                format::render_value(serial, styles.kind(style_idx), date1904)
            } else {
                value.to_string()
            };
            (Cell::Date(serial), CellText::Explicit(display))
        }),
        CellType::FormulaString
        | CellType::InlineString
        | CellType::Bool
        | CellType::Error
        | CellType::IsoDate => None,
        // "" or "n" → number.
        CellType::Number => parse_xlsx_number(value).map(|f| {
            if let Some(compiled) = styles.compiled_custom_format(style_idx) {
                if compiled.is_bare_general() && f.to_bits() != (-0.0_f64).to_bits() {
                    return (Cell::Number(f), CellText::LazyNumber);
                }
                let display = compiled.render_number(f, date1904);
                let cell = if compiled.kind.is_datetime() {
                    Cell::Date(f)
                } else {
                    Cell::Number(f)
                };
                (cell, CellText::Explicit(display))
            } else {
                let fmt_id = styles.format_id(style_idx);
                if matches!(fmt_id, 0 | 49) {
                    (Cell::Number(f), CellText::LazyNumber)
                } else {
                    let kind = styles.kind(style_idx);
                    let display = format::render_indexed(f, fmt_id, date1904);
                    let cell = if kind.is_datetime() {
                        Cell::Date(f)
                    } else {
                        Cell::Number(f)
                    };
                    (cell, CellText::Explicit(display))
                }
            }
        }),
    };

    // A `<f>` makes this a formula cell: surface the formula source via
    // `Cell::Formula` even when no cached value is present (an uncalculated
    // formula), keeping the cached value as the display text when there is one.
    let (value, text) = match (cached, formula.is_empty()) {
        (Some((cell, text)), true) => (cell, text),
        (Some((cell, text)), false) => (
            Cell::Formula {
                formula: formula.to_string(),
                cached: Box::new(cell),
            },
            text,
        ),
        (None, false) => (
            Cell::Formula {
                formula: formula.to_string(),
                cached: Box::new(Cell::Text(String::new())),
            },
            CellText::SameAsValue,
        ),
        (None, true) => return BuildCell::Empty,
    };
    BuildCell::Entry(CellEntry {
        row,
        col,
        value,
        text,
        style_idx: None,
        direct_overlay_idx: None,
        xlsx_font_size_pt: styles.xlsx_cell_font_size_pt(style_idx),
    })
}

// Architecture-neutral retained-allocation charges. The record allowance is
// deliberately 256 bytes: it exceeds the current 64-bit `CellEntry` layout and
// still permits one million short numeric cells within the 256 MiB workbook
// budget. The boxed-cell allowance likewise exceeds the current 64-bit `Cell`
// layout plus allocator bookkeeping. Compile-time assertions keep future model
// growth from silently invalidating those conservative bounds on any target.
pub(in crate::xlsx) const RETAINED_CELL_RECORD_BYTES: usize = 256;
const RETAINED_BOXED_CELL_BYTES: usize = 64;
const _: () = assert!(std::mem::size_of::<CellEntry>() <= RETAINED_CELL_RECORD_BYTES);
const _: () = assert!(std::mem::size_of::<Cell>() <= RETAINED_BOXED_CELL_BYTES);

pub(in crate::xlsx) fn retained_cell_cost(entry: &CellEntry) -> usize {
    RETAINED_CELL_RECORD_BYTES
        .saturating_add(entry.text.explicit_len())
        .saturating_add(retained_cell_value_heap_bytes(&entry.value))
}

fn retained_cell_value_heap_bytes(mut value: &Cell) -> usize {
    let mut bytes = 0usize;
    loop {
        match value {
            Cell::Text(source) | Cell::Error(source) => {
                return bytes.saturating_add(source.len());
            }
            Cell::Formula { formula, cached } => {
                bytes = bytes
                    .saturating_add(formula.len())
                    .saturating_add(RETAINED_BOXED_CELL_BYTES);
                value = cached;
            }
            Cell::Number(_) | Cell::Date(_) | Cell::Bool(_) => return bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_xlsx_number;

    #[test]
    fn parse_xlsx_number_matches_std_parse_bit_for_bit() {
        let cases = [
            "0",
            "-0",
            "+0",
            "42",
            "-42",
            "+123456789012345",
            "-999999999999999",
            "999999999999999",
            "1000000000000000",
            "9007199254740992",
            "9007199254740993",
            " 12345 ",
            "4.234",
            "8.234999999999999",
            "-1.23456789E-05",
            "1.2345678E142",
            "",
            "   ",
            "-",
            "+",
            "abc",
            "12a",
        ];
        for raw in cases {
            let actual = parse_xlsx_number(raw);
            let expected = raw.trim().parse::<f64>().ok();
            match (actual, expected) {
                (Some(a), Some(b)) => {
                    assert_eq!(a.to_bits(), b.to_bits(), "bit mismatch for {raw:?}");
                }
                (None, None) => {}
                (a, b) => panic!("mismatch for {raw:?}: actual={a:?} expected={b:?}"),
            }
        }
    }
}
