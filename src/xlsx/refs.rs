/// A worksheet range represented as zero-based row and column bounds.
pub(crate) type SheetRange = (u32, u16, u32, u16);

/// A1-style reference -> 0-based `(row, col)`.
pub(crate) fn parse_ref(r: &str) -> Option<(u32, u16)> {
    let mut col: u32 = 0;
    let mut row: u32 = 0;
    let mut seen_col = false;
    let mut seen_row = false;
    for &b in r.as_bytes() {
        if b.is_ascii_alphabetic() {
            if seen_row {
                return None;
            }
            // Checked arithmetic keeps hostile references within the crate's
            // panic-free contract.
            let upper = b & !0x20;
            col = col
                .checked_mul(26)?
                .checked_add(u32::from(upper - b'A') + 1)?;
            seen_col = true;
        } else if b.is_ascii_digit() {
            row = row.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
            seen_row = true;
        }
    }
    // Reject anything past Excel's grid (XFD = col 16384 1-based, 1048576 rows).
    if !seen_col || !seen_row || col == 0 || row == 0 || col > 16_384 || row > 1_048_576 {
        return None;
    }
    Some((row - 1, u16::try_from(col - 1).ok()?))
}

/// `A1:C3` (or a lone `A1`) -> `(first_row, first_col, last_row, last_col)`.
pub(crate) fn parse_range(s: &str) -> Option<SheetRange> {
    let mut it = s.split(':');
    let first = parse_ref(it.next()?)?;
    let last = match it.next() {
        Some(r) => parse_ref(r)?,
        None => first,
    };
    Some((first.0, first.1, last.0, last.1))
}

/// Append a 0-based column index as A1 letters (`0` -> `"A"`, `25` -> `"Z"`,
/// `16_383` -> `"XFD"`) without intermediate heap allocation.
#[inline]
fn push_col_letters(out: &mut String, mut idx: u32) {
    let mut buf = [0u8; 3];
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'A' + (idx % 26) as u8;
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    if let Ok(s) = std::str::from_utf8(&buf[pos..]) {
        out.push_str(s);
    }
}

/// Append a decimal `u32` directly into `out` without `fmt::Display` overhead.
#[inline]
fn push_u32(out: &mut String, mut value: u32) {
    let mut buf = [0u8; 10];
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if let Ok(digits) = std::str::from_utf8(&buf[pos..]) {
        out.push_str(digits);
    }
}

/// Parse 1-3 ASCII uppercase column letters to a 0-based index.
#[inline]
fn letters_col_bytes(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 3 {
        return None;
    }
    let mut idx: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_uppercase() {
            return None;
        }
        idx = idx.checked_mul(26)?.checked_add(u32::from(b - b'A') + 1)?;
    }
    Some(idx - 1)
}

/// Parse 1-3 A1 column letters to a 0-based index.
pub(super) fn letters_col(s: &[char]) -> Option<u32> {
    if s.is_empty() || s.len() > 3 {
        return None;
    }
    let mut idx: u32 = 0;
    for &c in s {
        if !c.is_ascii_uppercase() {
            return None;
        }
        idx = idx
            .checked_mul(26)?
            .checked_add(c as u32 - 'A' as u32 + 1)?;
    }
    Some(idx - 1)
}

#[inline]
fn parse_u32_ascii_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut acc: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(acc)
}

#[inline]
fn token_boundary_before_bytes(bytes: &[u8], start: usize) -> bool {
    start == 0 || {
        let p = bytes[start - 1];
        !(p.is_ascii_alphanumeric() || p == b'_')
    }
}

#[inline]
fn token_boundary_after_bytes(bytes: &[u8], end: usize) -> bool {
    !matches!(
        bytes.get(end),
        Some(&after) if after == b'(' || after.is_ascii_alphanumeric() || after == b'_'
    )
}

#[derive(Clone, Copy)]
enum ShiftPiece {
    Literal {
        start: u32,
        len: u32,
    },
    CellRef {
        col_abs: bool,
        col: u16,
        row_abs: bool,
        row: u32,
    },
    WholeRow {
        first_abs: bool,
        first: u32,
        last_abs: bool,
        last: u32,
    },
    WholeCol {
        first_abs: bool,
        first: u16,
        last_abs: bool,
        last: u16,
    },
}

fn parse_whole_row_part_bytes(bytes: &[u8], mut i: usize) -> Option<(bool, u32, usize)> {
    let abs = bytes.get(i) == Some(&b'$');
    if abs {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let row = parse_u32_ascii_digits(&bytes[start..i])?;
    if row == 0 || row > 1_048_576 {
        return None;
    }
    Some((abs, row, i))
}

fn parse_whole_col_part_bytes(bytes: &[u8], mut i: usize) -> Option<(bool, u16, usize)> {
    let abs = bytes.get(i) == Some(&b'$');
    if abs {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() && i - start < 3 {
        i += 1;
    }
    if i == start {
        return None;
    }
    let col = letters_col_bytes(&bytes[start..i])?;
    if col > 16_383 {
        return None;
    }
    Some((abs, col as u16, i))
}

fn match_whole_row_ref(bytes: &[u8], start: usize) -> Option<(usize, ShiftPiece)> {
    if !token_boundary_before_bytes(bytes, start) {
        return None;
    }
    let (first_abs, first, mut i) = parse_whole_row_part_bytes(bytes, start)?;
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    let (last_abs, last, end) = parse_whole_row_part_bytes(bytes, i)?;
    if !token_boundary_after_bytes(bytes, end) {
        return None;
    }
    Some((
        end - start,
        ShiftPiece::WholeRow {
            first_abs,
            first,
            last_abs,
            last,
        },
    ))
}

fn match_whole_col_ref(bytes: &[u8], start: usize) -> Option<(usize, ShiftPiece)> {
    if !token_boundary_before_bytes(bytes, start) {
        return None;
    }
    let (first_abs, first, mut i) = parse_whole_col_part_bytes(bytes, start)?;
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    let (last_abs, last, end) = parse_whole_col_part_bytes(bytes, i)?;
    if !token_boundary_after_bytes(bytes, end) {
        return None;
    }
    Some((
        end - start,
        ShiftPiece::WholeCol {
            first_abs,
            first,
            last_abs,
            last,
        },
    ))
}

fn match_cell_ref(bytes: &[u8], start: usize) -> Option<(usize, ShiftPiece)> {
    if !token_boundary_before_bytes(bytes, start) {
        return None;
    }
    let mut i = start;
    let col_abs = bytes.get(i) == Some(&b'$');
    if col_abs {
        i += 1;
    }
    let lstart = i;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() && i - lstart < 3 {
        i += 1;
    }
    let letters = &bytes[lstart..i];
    if letters.is_empty() {
        return None;
    }
    let row_abs = bytes.get(i) == Some(&b'$');
    if row_abs {
        i += 1;
    }
    let dstart = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == dstart || !token_boundary_after_bytes(bytes, i) {
        return None;
    }
    let col = letters_col_bytes(letters)?;
    let row = parse_u32_ascii_digits(&bytes[dstart..i])?;
    // An A1-shaped name outside the grid is not a cell reference.
    if row == 0 || col > 16_383 || row > 1_048_576 {
        return None;
    }
    Some((
        i - start,
        ShiftPiece::CellRef {
            col_abs,
            col: col as u16,
            row_abs,
            row,
        },
    ))
}

#[inline]
fn shift_row_part(row: u32, abs: bool, drow: i64) -> Option<u32> {
    let shifted = if abs { row as i64 } else { row as i64 + drow };
    (1..=1_048_576).contains(&shifted).then_some(shifted as u32)
}

#[inline]
fn shift_col_part(col: u32, abs: bool, dcol: i64) -> Option<u32> {
    let shifted = if abs { col as i64 } else { col as i64 + dcol };
    (0..=16_383).contains(&shifted).then_some(shifted as u32)
}

#[inline]
fn emit_shifted_piece(out: &mut String, source: &str, piece: ShiftPiece, drow: i64, dcol: i64) {
    match piece {
        ShiftPiece::Literal { start, len } => {
            let s = start as usize;
            out.push_str(&source[s..s + len as usize]);
        }
        ShiftPiece::CellRef {
            col_abs,
            col,
            row_abs,
            row,
        } => {
            let new_col = if col_abs {
                i64::from(col)
            } else {
                i64::from(col) + dcol
            };
            let new_row = if row_abs {
                i64::from(row)
            } else {
                i64::from(row) + drow
            };
            if !(0..=16_383).contains(&new_col) || !(1..=1_048_576).contains(&new_row) {
                out.push_str("#REF!");
                return;
            }
            if col_abs {
                out.push('$');
            }
            push_col_letters(out, new_col as u32);
            if row_abs {
                out.push('$');
            }
            push_u32(out, new_row as u32);
        }
        ShiftPiece::WholeRow {
            first_abs,
            first,
            last_abs,
            last,
        } => {
            let (Some(first), Some(last)) = (
                shift_row_part(first, first_abs, drow),
                shift_row_part(last, last_abs, drow),
            ) else {
                out.push_str("#REF!");
                return;
            };
            if first_abs {
                out.push('$');
            }
            push_u32(out, first);
            out.push(':');
            if last_abs {
                out.push('$');
            }
            push_u32(out, last);
        }
        ShiftPiece::WholeCol {
            first_abs,
            first,
            last_abs,
            last,
        } => {
            let (Some(first), Some(last)) = (
                shift_col_part(u32::from(first), first_abs, dcol),
                shift_col_part(u32::from(last), last_abs, dcol),
            ) else {
                out.push_str("#REF!");
                return;
            };
            if first_abs {
                out.push('$');
            }
            push_col_letters(out, first);
            out.push(':');
            if last_abs {
                out.push('$');
            }
            push_col_letters(out, last);
        }
    }
}

/// Pre-compiled XLSX shared-formula master (ECMA-376 §18.3.1.40) so thousands
/// of follower cells shift relative references in a single linear pass without
/// re-tokenizing the master formula string.
pub(crate) struct CompiledSharedXlsxFormula {
    master: String,
    base_row: u32,
    base_col: u16,
    pieces: Vec<ShiftPiece>,
    has_relative: bool,
}

#[inline]
fn has_leading_zero_digits(token: &[u8]) -> bool {
    let mut prev_is_digit = false;
    for &b in token {
        if b.is_ascii_digit() {
            if !prev_is_digit && b == b'0' {
                return true;
            }
            prev_is_digit = true;
        } else {
            prev_is_digit = false;
        }
    }
    false
}

impl CompiledSharedXlsxFormula {
    pub(crate) fn compile(master: String, base_row: u32, base_col: u16) -> Self {
        let bytes = master.as_bytes();
        let mut pieces: Vec<ShiftPiece> = Vec::new();
        let mut has_relative = false;
        let mut lit_start = 0usize;
        let mut i = 0usize;
        let mut in_string = false;
        let mut in_quote = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' && !in_quote {
                in_string = !in_string;
                i += 1;
                continue;
            }
            if b == b'\'' && !in_string {
                in_quote = !in_quote;
                i += 1;
                continue;
            }
            if !in_string
                && !in_quote
                && (b == b'$' || b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                let matched = match_whole_row_ref(bytes, i)
                    .or_else(|| match_whole_col_ref(bytes, i))
                    .or_else(|| match_cell_ref(bytes, i));
                if let Some((consumed, piece)) = matched {
                    let is_static = match piece {
                        ShiftPiece::CellRef {
                            col_abs, row_abs, ..
                        } => {
                            col_abs && row_abs && !has_leading_zero_digits(&bytes[i..i + consumed])
                        }
                        ShiftPiece::WholeRow {
                            first_abs,
                            last_abs,
                            ..
                        } => {
                            first_abs
                                && last_abs
                                && !has_leading_zero_digits(&bytes[i..i + consumed])
                        }
                        ShiftPiece::WholeCol {
                            first_abs,
                            last_abs,
                            ..
                        } => first_abs && last_abs,
                        ShiftPiece::Literal { .. } => true,
                    };
                    if !is_static {
                        if i > lit_start {
                            pieces.push(ShiftPiece::Literal {
                                start: lit_start as u32,
                                len: (i - lit_start) as u32,
                            });
                        }
                        pieces.push(piece);
                        has_relative = true;
                        i += consumed;
                        lit_start = i;
                        continue;
                    }
                    // Static absolute references cannot change or overflow;
                    // skip past the matched token so a suffix is never re-matched.
                    i += consumed;
                    continue;
                }
            }
            i += 1;
        }
        if has_relative && lit_start < bytes.len() {
            pieces.push(ShiftPiece::Literal {
                start: lit_start as u32,
                len: (bytes.len() - lit_start) as u32,
            });
        }
        Self {
            master,
            base_row,
            base_col,
            pieces,
            has_relative,
        }
    }

    #[inline]
    pub(crate) fn master_len(&self) -> usize {
        self.master.len()
    }

    #[inline]
    pub(crate) fn render_at(&self, row: u32, col: u16) -> String {
        if !self.has_relative {
            return self.master.clone();
        }
        let drow = i64::from(row) - i64::from(self.base_row);
        let dcol = i64::from(col) - i64::from(self.base_col);
        let mut out = String::with_capacity(self.master.len().saturating_add(16));
        for &piece in &self.pieces {
            emit_shifted_piece(&mut out, &self.master, piece, drow, dcol);
        }
        out
    }
}

/// Shift relative A1 references while reconstructing a shared-formula follower.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn shift_formula(f: &str, drow: i64, dcol: i64) -> String {
    let bytes = f.as_bytes();
    let mut out = String::with_capacity(f.len().saturating_add(16));
    let mut lit_start = 0usize;
    let mut i = 0usize;
    let mut in_string = false;
    let mut in_quote = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' && !in_quote {
            in_string = !in_string;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_string {
            in_quote = !in_quote;
            i += 1;
            continue;
        }
        if !in_string && !in_quote && (b == b'$' || b.is_ascii_uppercase() || b.is_ascii_digit()) {
            let matched = match_whole_row_ref(bytes, i)
                .or_else(|| match_whole_col_ref(bytes, i))
                .or_else(|| match_cell_ref(bytes, i));
            if let Some((consumed, piece)) = matched {
                if i > lit_start {
                    out.push_str(&f[lit_start..i]);
                }
                emit_shifted_piece(&mut out, f, piece, drow, dcol);
                i += consumed;
                lit_start = i;
                continue;
            }
        }
        i += 1;
    }
    if lit_start < bytes.len() {
        out.push_str(&f[lit_start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_shared_xlsx_formula_matches_shift_formula() {
        let formulas = [
            "$A3*B$2+C3-$D$4",
            "SUM(1:3)+SUM($1:2)+SUM(A:C)+SUM($A:B)",
            "IF('요약 시트'!A1=\"B2\",'Other'!$B2,C3)",
            "SUM($A$1:$Z$100)",
            "$A$01+$01:$03",
            "$A$01+B2",
            "A1+XFD1048576",
        ];
        for master in formulas {
            let compiled = CompiledSharedXlsxFormula::compile(master.to_string(), 5, 2);
            for (row, col) in [(5u32, 2u16), (0, 0), (10, 4), (1_048_575, 16_383)] {
                let drow = i64::from(row) - 5;
                let dcol = i64::from(col) - 2;
                assert_eq!(
                    compiled.render_at(row, col),
                    shift_formula(master, drow, dcol),
                    "mismatch for master={master:?} at ({row},{col})"
                );
            }
        }
    }
}
