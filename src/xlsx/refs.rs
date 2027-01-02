/// A worksheet range represented as zero-based row and column bounds.
pub(crate) type SheetRange = (u32, u16, u32, u16);

/// A1-style reference -> 0-based `(row, col)`.
pub(crate) fn parse_ref(r: &str) -> Option<(u32, u16)> {
    let (mut col, mut row, mut seen_col, mut seen_row) = (0u32, 0u32, false, false);
    for &b in r.as_bytes() {
        if b.is_ascii_alphabetic() {
            if seen_row {
                return None;
            }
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

#[inline]
fn push_col_letters(out: &mut String, mut idx: u32) {
    let mut buf = [0u8; 3];
    let mut pos = 3;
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
fn parse_u32_ascii(bytes: &[u8]) -> Option<u32> {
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
fn bound_before(b: &[u8], i: usize) -> bool {
    i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')
}

#[inline]
fn bound_after(b: &[u8], i: usize) -> bool {
    !matches!(b.get(i), Some(&c) if c == b'(' || c.is_ascii_alphanumeric() || c == b'_')
}

#[derive(Clone, Copy)]
enum ShiftPiece {
    Lit(u32, u32),
    Cell(bool, u16, bool, u32),
    Row(bool, u32, bool, u32),
    Col(bool, u16, bool, u16),
}

fn parse_row_tok(b: &[u8], mut i: usize) -> Option<(bool, u32, usize)> {
    let abs = b.get(i) == Some(&b'$');
    i += usize::from(abs);
    let s = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let row = parse_u32_ascii(&b[s..i])?;
    (1..=1_048_576).contains(&row).then_some((abs, row, i))
}

fn parse_col_tok(b: &[u8], mut i: usize) -> Option<(bool, u16, usize)> {
    let abs = b.get(i) == Some(&b'$');
    i += usize::from(abs);
    let s = i;
    while i < b.len() && b[i].is_ascii_uppercase() && i - s < 3 {
        i += 1;
    }
    let col = letters_col_bytes(&b[s..i])?;
    (col <= 16_383).then_some((abs, col as u16, i))
}

fn match_ref_token(b: &[u8], start: usize) -> Option<(usize, ShiftPiece)> {
    if !bound_before(b, start) {
        return None;
    }
    if let Some((a0, r0, i)) = parse_row_tok(b, start) {
        if b.get(i) == Some(&b':') {
            if let Some((a1, r1, end)) = parse_row_tok(b, i + 1) {
                if bound_after(b, end) {
                    return Some((end - start, ShiftPiece::Row(a0, r0, a1, r1)));
                }
            }
        }
        return None;
    }
    let (ca, col, mut i) = parse_col_tok(b, start)?;
    if b.get(i) == Some(&b':') {
        if let Some((a1, c1, end)) = parse_col_tok(b, i + 1) {
            if bound_after(b, end) {
                return Some((end - start, ShiftPiece::Col(ca, col, a1, c1)));
            }
        }
        return None;
    }
    let ra = b.get(i) == Some(&b'$');
    i += usize::from(ra);
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == ds || !bound_after(b, i) {
        return None;
    }
    let row = parse_u32_ascii(&b[ds..i])?;
    (1..=1_048_576)
        .contains(&row)
        .then_some((i - start, ShiftPiece::Cell(ca, col, ra, row)))
}

#[inline]
fn shift_bound(val: u32, abs: bool, delta: i64, lo: i64, hi: i64) -> Option<u32> {
    let v = if abs {
        i64::from(val)
    } else {
        i64::from(val) + delta
    };
    (lo..=hi).contains(&v).then_some(v as u32)
}

#[inline]
fn emit_piece(out: &mut String, src: &str, piece: ShiftPiece, drow: i64, dcol: i64) {
    match piece {
        ShiftPiece::Lit(s, len) => out.push_str(&src[s as usize..(s + len) as usize]),
        ShiftPiece::Cell(ca, col, ra, row) => {
            let (Some(c), Some(r)) = (
                shift_bound(u32::from(col), ca, dcol, 0, 16_383),
                shift_bound(row, ra, drow, 1, 1_048_576),
            ) else {
                out.push_str("#REF!");
                return;
            };
            if ca {
                out.push('$');
            }
            push_col_letters(out, c);
            if ra {
                out.push('$');
            }
            crate::ptg::push_u32(out, r);
        }
        ShiftPiece::Row(a0, r0, a1, r1) => {
            let (Some(r0), Some(r1)) = (
                shift_bound(r0, a0, drow, 1, 1_048_576),
                shift_bound(r1, a1, drow, 1, 1_048_576),
            ) else {
                out.push_str("#REF!");
                return;
            };
            if a0 {
                out.push('$');
            }
            crate::ptg::push_u32(out, r0);
            out.push(':');
            if a1 {
                out.push('$');
            }
            crate::ptg::push_u32(out, r1);
        }
        ShiftPiece::Col(a0, c0, a1, c1) => {
            let (Some(c0), Some(c1)) = (
                shift_bound(u32::from(c0), a0, dcol, 0, 16_383),
                shift_bound(u32::from(c1), a1, dcol, 0, 16_383),
            ) else {
                out.push_str("#REF!");
                return;
            };
            if a0 {
                out.push('$');
            }
            push_col_letters(out, c0);
            out.push(':');
            if a1 {
                out.push('$');
            }
            push_col_letters(out, c1);
        }
    }
}

/// Pre-compiled XLSX shared-formula master (ECMA-376 §18.3.1.40).
pub(crate) struct CompiledSharedXlsxFormula {
    master: String,
    base_row: u32,
    base_col: u16,
    pieces: Vec<ShiftPiece>,
    has_relative: bool,
}

#[inline]
fn has_leading_zero_digits(tok: &[u8]) -> bool {
    let mut prev_digit = false;
    for &b in tok {
        if b.is_ascii_digit() {
            if !prev_digit && b == b'0' {
                return true;
            }
            prev_digit = true;
        } else {
            prev_digit = false;
        }
    }
    false
}

impl CompiledSharedXlsxFormula {
    pub(crate) fn compile(master: String, base_row: u32, base_col: u16) -> Self {
        let bytes = master.as_bytes();
        let (mut pieces, mut has_relative, mut lit_start, mut i) = (Vec::new(), false, 0, 0);
        let (mut in_str, mut in_q) = (false, false);
        while i < bytes.len() {
            match bytes[i] {
                b'"' if !in_q => in_str = !in_str,
                b'\'' if !in_str => in_q = !in_q,
                b if !in_str
                    && !in_q
                    && (b == b'$' || b.is_ascii_uppercase() || b.is_ascii_digit()) =>
                {
                    if let Some((consumed, piece)) = match_ref_token(bytes, i) {
                        let is_static = match piece {
                            ShiftPiece::Cell(ca, _, ra, _) => {
                                ca && ra && !has_leading_zero_digits(&bytes[i..i + consumed])
                            }
                            ShiftPiece::Row(a0, _, a1, _) => {
                                a0 && a1 && !has_leading_zero_digits(&bytes[i..i + consumed])
                            }
                            ShiftPiece::Col(a0, _, a1, _) => a0 && a1,
                            ShiftPiece::Lit(..) => true,
                        };
                        if !is_static {
                            if i > lit_start {
                                pieces.push(ShiftPiece::Lit(
                                    lit_start as u32,
                                    (i - lit_start) as u32,
                                ));
                            }
                            pieces.push(piece);
                            has_relative = true;
                            lit_start = i + consumed;
                        }
                        i += consumed;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if has_relative && lit_start < bytes.len() {
            pieces.push(ShiftPiece::Lit(
                lit_start as u32,
                (bytes.len() - lit_start) as u32,
            ));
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
            emit_piece(&mut out, &self.master, piece, drow, dcol);
        }
        out
    }
}

/// Shift relative A1 references while reconstructing a shared-formula follower.
#[cfg(test)]
pub(crate) fn shift_formula(f: &str, drow: i64, dcol: i64) -> String {
    let bytes = f.as_bytes();
    let mut out = String::with_capacity(f.len().saturating_add(16));
    let (mut lit_start, mut i, mut in_str, mut in_q) = (0, 0, false, false);
    while i < bytes.len() {
        match bytes[i] {
            b'"' if !in_q => in_str = !in_str,
            b'\'' if !in_str => in_q = !in_q,
            b if !in_str
                && !in_q
                && (b == b'$' || b.is_ascii_uppercase() || b.is_ascii_digit()) =>
            {
                if let Some((consumed, piece)) = match_ref_token(bytes, i) {
                    out.push_str(&f[lit_start..i]);
                    emit_piece(&mut out, f, piece, drow, dcol);
                    i += consumed;
                    lit_start = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&f[lit_start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_shared_xlsx_formula_matches_shift_formula() {
        for master in [
            "$A3*B$2+C3-$D$4",
            "SUM(1:3)+SUM($1:2)+SUM(A:C)+SUM($A:B)",
            "IF('요약 시트'!A1=\"B2\",'Other'!$B2,C3)",
            "SUM($A$1:$Z$100)",
            "$A$01+$01:$03",
            "$A$01+B2",
            "A1+XFD1048576",
        ] {
            let compiled = CompiledSharedXlsxFormula::compile(master.to_string(), 5, 2);
            for (row, col) in [(5u32, 2u16), (0, 0), (10, 4), (1_048_575, 16_383)] {
                assert_eq!(
                    compiled.render_at(row, col),
                    shift_formula(master, i64::from(row) - 5, i64::from(col) - 2),
                );
            }
        }
    }
}
