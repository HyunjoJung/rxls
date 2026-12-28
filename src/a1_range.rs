//! A1 references shared by worksheet edits and CSV selection.

pub(crate) const MAX_XLSX_ROW: u32 = 1_048_575;
pub(crate) const MAX_XLSX_COL: u16 = 16_383;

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
    if digits_start == i || i != bytes.len() {
        return None;
    }
    let row = reference[digits_start..].parse::<u32>().ok()?;
    if row == 0 || row > MAX_XLSX_ROW + 1 {
        return None;
    }
    Some((row - 1, u16::try_from(column - 1).ok()?))
}

pub(crate) fn parse_a1_range(reference: &str) -> Option<(u32, u16, u32, u16)> {
    let (first, last) = reference.split_once(':').unwrap_or((reference, reference));
    let (r0, c0) = parse_a1_cell(first)?;
    let (r1, c1) = parse_a1_cell(last)?;
    (r0 <= r1 && c0 <= c1).then_some((r0, c0, r1, c1))
}
