//! CSV field sizing and emission for both sparse sheets and rectangular selections.

use crate::{CsvFormulaPolicy, CsvOptions};

pub(crate) fn csv_field_encoded_len(field: &str, options: CsvOptions) -> usize {
    let escape_formula = options.formula_policy == CsvFormulaPolicy::Escape
        && field
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n'));
    let quote = escape_formula
        || field.contains(options.delimiter)
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r');

    let escaped_quotes = field.bytes().filter(|byte| *byte == b'"').count();
    field
        .len()
        .saturating_add(escaped_quotes)
        .saturating_add(usize::from(escape_formula))
        .saturating_add(if quote { 2 } else { 0 })
}

pub(crate) fn push_csv_field_unchecked(out: &mut String, field: &str, options: CsvOptions) {
    let escape_formula = options.formula_policy == CsvFormulaPolicy::Escape
        && field
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n'));
    let quote = escape_formula
        || field.contains(options.delimiter)
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r');

    if quote {
        out.push('"');
    }
    if escape_formula {
        out.push('\'');
    }
    for ch in field.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    if quote {
        out.push('"');
    }
}
