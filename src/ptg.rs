//! BIFF formula-token (`Ptg`) decompilation: the `rgce` byte blob of a `FORMULA`
//! record → a human-readable infix string (e.g. `SUM(A1:A9)*2`).
//!
//! An RPN walk: operand `Ptg`s push string leaves, operator `Ptg`s pop and
//! combine, function `Ptg`s pop their args. Unsupported or malformed tokens are
//! represented explicitly rather than silently truncating the source. The walk
//! is bounds checked and never treats the stored cached result as formula source.
//!
//! Reference: [MS-XLS] 2.5.198 (Ptg), 2.5.198.103 (RgceLoc).

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Read a `RgceLoc` (row, packed col) and the bytes consumed. BIFF8 packs the row
/// as a `u16`; BIFF12 (`.xlsb`) widens it to a `u32` — the column word (with its
/// rel-flag bits) is a `u16` in both.
fn read_loc(rgce: &[u8], i: usize, biff12: bool) -> Option<(u32, u16, usize)> {
    if biff12 {
        Some((u32le(rgce, i)?, u16le(rgce, i + 4)?, 6))
    } else {
        Some((u32::from(u16le(rgce, i)?), u16le(rgce, i + 2)?, 4))
    }
}

/// Read a `RgceArea` (rowFirst, rowLast, colFirst, colLast) and bytes consumed —
/// `u16` rows in BIFF8, `u32` rows in BIFF12.
fn read_area(rgce: &[u8], i: usize, biff12: bool) -> Option<(u32, u32, u16, u16, usize)> {
    if biff12 {
        Some((
            u32le(rgce, i)?,
            u32le(rgce, i + 4)?,
            u16le(rgce, i + 8)?,
            u16le(rgce, i + 10)?,
            12,
        ))
    } else {
        Some((
            u32::from(u16le(rgce, i)?),
            u32::from(u16le(rgce, i + 2)?),
            u16le(rgce, i + 4)?,
            u16le(rgce, i + 6)?,
            8,
        ))
    }
}

/// One entry in the workbook's XTI table, resolving an external-sheet index to
/// a first/last sheet pair. Negative indices are BIFF sentinel values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExternSheet {
    /// Zero-based index into the workbook's SUPBOOK/supporting-link table.
    pub(crate) supbook_index: usize,
    pub(crate) first_sheet: i32,
    pub(crate) last_sheet: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormulaDiagnosticKind {
    IncompleteTokenStream,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FormulaDiagnostic {
    pub(crate) kind: FormulaDiagnosticKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecompileResult {
    pub(crate) formula: String,
    pub(crate) diagnostics: Vec<FormulaDiagnostic>,
}

/// Workbook and cell position needed to recover reference spelling.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Context<'a> {
    pub(crate) biff12: bool,
    /// BIFF5/7 uses the legacy record/string dialect. Its core cell-reference
    /// token payload is BIFF8-sized, but keeping the dialect explicit prevents
    /// BIFF12 assumptions from leaking into legacy formula decoding.
    pub(crate) biff5: bool,
    /// `PtgRef3d` and `PtgArea3d` use offset-bearing `Rgce*Rel` payloads only
    /// inside a `NameParsedFormula`; cell formulas store coordinates instead.
    pub(crate) name_formula: bool,
    pub(crate) base_row: u32,
    pub(crate) base_col: u16,
    pub(crate) sheet_names: &'a [String],
    pub(crate) extern_sheets: &'a [ExternSheet],
    /// Per-SUPBOOK external-name table, in the one-based order referenced by
    /// `PtgNameX`. Empty for formats/readers that do not retain the table.
    pub(crate) external_names: &'a [Vec<String>],
    pub(crate) defined_names: &'a [String],
}

impl Context<'_> {
    pub(crate) fn new(biff12: bool) -> Self {
        Self {
            biff12,
            biff5: false,
            name_formula: false,
            base_row: 0,
            base_col: 0,
            sheet_names: &[],
            extern_sheets: &[],
            external_names: &[],
            defined_names: &[],
        }
    }

    #[cfg(test)]
    fn biff5() -> Self {
        Self {
            biff12: false,
            biff5: true,
            name_formula: false,
            base_row: 0,
            base_col: 0,
            sheet_names: &[],
            extern_sheets: &[],
            external_names: &[],
            defined_names: &[],
        }
    }
}

/// Return the anchor encoded by a standalone `PtgExp` formula.
pub(crate) fn exp_anchor(rgce: &[u8], rgb_extra: &[u8], biff12: bool) -> Option<(u32, u16)> {
    if rgce.first().copied()? != 0x01 {
        return None;
    }
    if biff12 {
        Some((u32le(rgce, 1)?, u16::try_from(u32le(rgb_extra, 0)?).ok()?))
    } else {
        Some((u32::from(u16le(rgce, 1)?), u16le(rgce, 3)?))
    }
}

/// Append a decimal `u32` directly into `out` without `fmt::Display` overhead.
#[inline]
fn push_u32(out: &mut String, mut value: u32) {
    if value < 10 {
        out.push((b'0' + value as u8) as char);
        return;
    }
    let mut buf = [0u8; 10];
    let mut pos = buf.len();
    while value >= 100 {
        let rem = (value % 100) as usize;
        value /= 100;
        pos -= 2;
        buf[pos] = b'0' + (rem / 10) as u8;
        buf[pos + 1] = b'0' + (rem % 10) as u8;
    }
    if value >= 10 {
        pos -= 2;
        buf[pos] = b'0' + (value / 10) as u8;
        buf[pos + 1] = b'0' + (value % 10) as u8;
    } else {
        pos -= 1;
        buf[pos] = b'0' + value as u8;
    }
    if let Ok(digits) = std::str::from_utf8(&buf[pos..]) {
        out.push_str(digits);
    }
}

/// Append a 0-based BIFF8 column (`0..=255`, `A`..`IV`) without a loop.
#[inline]
fn push_biff8_col(out: &mut String, col: u8) {
    if col < 26 {
        out.push((b'A' + col) as char);
    } else {
        let hi = col / 26 - 1;
        let lo = col % 26;
        let bytes = [b'A' + hi, b'A' + lo];
        if let Ok(s) = std::str::from_utf8(&bytes) {
            out.push_str(s);
        }
    }
}

/// Append a `Ptg` reference location in A1 notation directly into `out`,
/// preserving the BIFF relative/absolute flags without intermediate allocations.
///
/// `RgceLoc` stores coordinates even when a reference is marked relative.
/// `RgceLocRel` stores offsets for the relative portions. The latter is used by
/// `PtgRefN`/`PtgAreaN`, and by 3-D references in a `NameParsedFormula`.
fn push_ref_a1(
    out: &mut String,
    row: u32,
    col_packed: u16,
    context: &Context<'_>,
    relative_payload: bool,
) {
    let col_raw = col_packed & 0x3FFF;
    let col_relative = col_packed & 0x4000 != 0;
    let row_relative = col_packed & 0x8000 != 0;
    let row = if relative_payload && row_relative {
        let offset = if context.biff12 {
            i64::from(row as i32)
        } else {
            i64::from(row as u16 as i16)
        };
        (i64::from(context.base_row) + offset).rem_euclid(if context.biff12 {
            1_048_576
        } else {
            65_536
        })
    } else {
        i64::from(row)
    };
    let col = if relative_payload && col_relative {
        (i64::from(context.base_col) + sign_extend(u32::from(col_raw), 14))
            .rem_euclid(if context.biff12 { 16_384 } else { 256 })
    } else {
        i64::from(col_raw)
    };
    let max_row = if context.biff12 { 1_048_575 } else { 65_535 };
    let max_col = if context.biff12 { 16_383 } else { 255 };
    if !(0..=max_row).contains(&row) || !(0..=max_col).contains(&col) {
        out.push_str("#REF!");
        return;
    }

    if !col_relative {
        out.push('$');
    }
    if col < 256 {
        push_biff8_col(out, col as u8);
    } else {
        // Column index <= 16_383 fits in at most 3 uppercase ASCII letters (`XFD`).
        let mut letters = [0u8; 3];
        let mut pos = letters.len();
        let mut c = col as u32 + 1;
        while c > 0 && pos > 0 {
            pos -= 1;
            letters[pos] = b'A' + ((c - 1) % 26) as u8;
            c = (c - 1) / 26;
        }
        if let Ok(col_s) = std::str::from_utf8(&letters[pos..]) {
            out.push_str(col_s);
        }
    }
    if !row_relative {
        out.push('$');
    }
    push_u32(out, (row + 1) as u32);
}

#[cfg(test)]
fn ref_a1(row: u32, col_packed: u16, context: &Context<'_>, relative_payload: bool) -> String {
    let mut out = String::with_capacity(12);
    push_ref_a1(&mut out, row, col_packed, context, relative_payload);
    out
}

fn sign_extend(value: u32, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((i64::from(value)) << shift) >> shift
}

fn bounded_name(name: &str) -> &str {
    let max = crate::limits::MAX_NAME_BYTES;
    if name.len() <= max {
        return name;
    }
    let mut end = max;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn push_quoted_sheet_name(out: &mut String, name: &str) {
    let name = bounded_name(name);
    let unquoted = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        && !name.as_bytes()[0].is_ascii_digit();
    if unquoted {
        out.push_str(name);
    } else {
        out.push('\'');
        for ch in name.chars() {
            if ch == '\'' {
                out.push_str("''");
            } else {
                out.push(ch);
            }
        }
        out.push('\'');
    }
}

fn push_sheet_prefix(out: &mut String, ixti: u16, context: &Context<'_>) {
    let span = context
        .extern_sheets
        .get(usize::from(ixti))
        .copied()
        .or_else(|| {
            (usize::from(ixti) < context.sheet_names.len()).then_some(ExternSheet {
                supbook_index: 0,
                first_sheet: i32::from(ixti),
                last_sheet: i32::from(ixti),
            })
        });
    let Some(span) = span else {
        out.push_str("[ixti:");
        push_u32(out, u32::from(ixti));
        out.push_str("]!");
        return;
    };
    let (Ok(first), Ok(last)) = (
        usize::try_from(span.first_sheet),
        usize::try_from(span.last_sheet),
    ) else {
        out.push_str("#REF!");
        return;
    };
    let Some(first_name) = context.sheet_names.get(first) else {
        out.push_str("[ixti:");
        push_u32(out, u32::from(ixti));
        out.push_str("]!");
        return;
    };
    let Some(last_name) = context.sheet_names.get(last) else {
        out.push_str("[ixti:");
        push_u32(out, u32::from(ixti));
        out.push_str("]!");
        return;
    };
    push_quoted_sheet_name(out, first_name);
    if first != last {
        out.push(':');
        push_quoted_sheet_name(out, last_name);
    }
    out.push('!');
}

/// Decompile an `rgce` token blob to an infix formula string (without `=`).
/// Returns an empty string if nothing meaningful could be recovered.
pub(crate) fn decompile(rgce: &[u8], biff12: bool) -> String {
    decompile_with_context(rgce, &Context::new(biff12))
}

pub(crate) fn decompile_with_context(rgce: &[u8], context: &Context<'_>) -> String {
    decompile_parsed_with_context(rgce, &[], context)
}

/// Decompile a complete parsed formula, including the `RgbExtra` payload used
/// by array constants. Callers that only have `rgce` can use
/// [`decompile_with_context`]; missing extra data remains explicit in output.
pub(crate) fn decompile_parsed_with_context(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
) -> String {
    let result = decompile_detailed(rgce, rgb_extra, context);
    let _has_diagnostics = !result.diagnostics.is_empty();
    result.formula
}

/// Decompile a parsed formula, reporting whether any relative-offset token
/// depended on `context.base_row` / `context.base_col` and the cumulative
/// decompilation work bytes consumed.
pub(crate) fn decompile_parsed_with_meta(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
) -> (String, bool, usize) {
    let mut scratch = PtgScratch::default();
    decompile_parsed_with_meta_scratch(rgce, rgb_extra, context, &mut scratch)
}

/// Decompile a parsed formula reusing caller-owned scratch buffers so hot
/// worksheet formula loops avoid per-formula heap allocations.
pub(crate) fn decompile_parsed_with_meta_scratch(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
    scratch: &mut PtgScratch,
) -> (String, bool, usize) {
    let outcome = decompile_ast(rgce, rgb_extra, context, scratch);
    let formula = match outcome.status {
        AstStatus::BudgetExceeded => String::new(),
        AstStatus::Complete => scratch.emit_top(false),
        AstStatus::Partial => scratch.emit_top(true),
    };
    (formula, outcome.used_relative_ref, outcome.work_bytes)
}

/// Compile a `SHRFMLA` definition once at its anchor coordinate, returning both
/// the anchor formula string and (when the formula contains relative tokens and
/// decompiled cleanly) a reusable template for O(segments) follower rendering.
pub(crate) fn compile_shared_formula_scratch(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
    scratch: &mut PtgScratch,
) -> (String, bool, usize, Option<CompiledSharedFormula>) {
    let outcome = decompile_ast(rgce, rgb_extra, context, scratch);
    match outcome.status {
        AstStatus::BudgetExceeded => (
            String::new(),
            outcome.used_relative_ref,
            outcome.work_bytes,
            None,
        ),
        AstStatus::Partial => (
            scratch.emit_top(true),
            outcome.used_relative_ref,
            outcome.work_bytes,
            None,
        ),
        AstStatus::Complete => {
            let formula = scratch.emit_top(false);
            let template = if outcome.used_relative_ref && !context.name_formula {
                scratch.build_shared_template(context.biff12, outcome.work_bytes)
            } else {
                None
            };
            (
                formula,
                outcome.used_relative_ref,
                outcome.work_bytes,
                template,
            )
        }
    }
}

pub(crate) fn decompile_detailed(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
) -> DecompileResult {
    let mut scratch = PtgScratch::default();
    let (formula, _, _) =
        decompile_parsed_with_meta_scratch(rgce, rgb_extra, context, &mut scratch);
    let diagnostics = if formula.starts_with("_xlfn.RXLS_PARTIAL(") {
        vec![FormulaDiagnostic {
            kind: FormulaDiagnosticKind::IncompleteTokenStream,
        }]
    } else {
        Vec::new()
    };
    DecompileResult {
        formula,
        diagnostics,
    }
}

#[derive(Clone, Copy)]
enum NodeKind {
    Static(&'static str),
    Slice {
        start: u32,
        len: u32,
    },
    RelRef {
        start: u32,
        len: u32,
        row: u32,
        col_packed: u16,
    },
    RelArea {
        start: u32,
        len: u32,
        r0: u32,
        c0: u16,
        r1: u32,
        c1: u16,
    },
    Unary {
        prefix: &'static str,
        suffix: &'static str,
        child: u32,
    },
    Binary {
        op: &'static str,
        left: u32,
        right: u32,
    },
    Call {
        prefix: &'static str,
        cetab_id: Option<u32>,
        args_start: u32,
        args_len: u16,
    },
}

#[derive(Clone, Copy)]
struct Node {
    kind: NodeKind,
    byte_len: usize,
}

#[derive(Clone, Copy)]
enum EmitStep {
    Node(u32),
    Str(&'static str),
}

/// Reusable scratch arenas for [`decompile_parsed_with_meta_scratch`] and
/// [`compile_shared_formula_scratch`].
#[derive(Default)]
pub(crate) struct PtgScratch {
    nodes: Vec<Node>,
    arg_pool: Vec<u32>,
    text_buf: String,
    stack: Vec<u32>,
    emit_stack: Vec<EmitStep>,
    utf16_buf: Vec<u16>,
    /// Memoized formatted sheet prefixes keyed by `ixti` for the active
    /// workbook context `(sheet_names ptr/len, extern_sheets ptr/len)`.
    sheet_prefix_key: (usize, usize, usize, usize),
    sheet_prefix_cache: Vec<Option<String>>,
}

impl PtgScratch {
    fn clear(&mut self) {
        self.nodes.clear();
        self.arg_pool.clear();
        self.text_buf.clear();
        self.stack.clear();
        self.emit_stack.clear();
    }

    fn push_cached_sheet_prefix(&mut self, ixti: u16, context: &Context<'_>) {
        const MAX_CACHED_IXTI: usize = 4_096;
        let idx = usize::from(ixti);
        if idx >= MAX_CACHED_IXTI {
            push_sheet_prefix(&mut self.text_buf, ixti, context);
            return;
        }
        let key = (
            context.sheet_names.as_ptr() as usize,
            context.sheet_names.len(),
            context.extern_sheets.as_ptr() as usize,
            context.extern_sheets.len(),
        );
        if self.sheet_prefix_key != key {
            self.sheet_prefix_cache.clear();
            self.sheet_prefix_key = key;
        }
        if idx >= self.sheet_prefix_cache.len() {
            self.sheet_prefix_cache.resize(idx + 1, None);
        }
        if let Some(cached) = self.sheet_prefix_cache[idx].as_deref() {
            self.text_buf.push_str(cached);
            return;
        }
        let mut prefix = String::new();
        push_sheet_prefix(&mut prefix, ixti, context);
        self.text_buf.push_str(&prefix);
        self.sheet_prefix_cache[idx] = Some(prefix);
    }

    #[inline]
    fn push_node(&mut self, kind: NodeKind, byte_len: usize) -> u32 {
        let idx = self.nodes.len() as u32;
        self.nodes.push(Node { kind, byte_len });
        idx
    }

    fn emit_top(&mut self, partial: bool) -> String {
        let Some(&root) = self.stack.last() else {
            return if partial {
                "_xlfn.RXLS_PARTIAL()".to_string()
            } else {
                String::new()
            };
        };
        let root_len = self.nodes[root as usize].byte_len;
        if root_len == 0 {
            return if partial {
                "_xlfn.RXLS_PARTIAL()".to_string()
            } else {
                String::new()
            };
        }
        let extra = if partial {
            "_xlfn.RXLS_PARTIAL()".len()
        } else {
            0
        };
        let mut out = String::with_capacity(root_len.saturating_add(extra));
        if partial {
            out.push_str("_xlfn.RXLS_PARTIAL(");
        }
        self.emit_stack.clear();
        self.emit_stack.push(EmitStep::Node(root));
        while let Some(step) = self.emit_stack.pop() {
            match step {
                EmitStep::Str(s) => out.push_str(s),
                EmitStep::Node(idx) => match self.nodes[idx as usize].kind {
                    NodeKind::Static(s) => out.push_str(s),
                    NodeKind::Slice { start, len }
                    | NodeKind::RelRef { start, len, .. }
                    | NodeKind::RelArea { start, len, .. } => {
                        let s = start as usize;
                        out.push_str(&self.text_buf[s..s + len as usize]);
                    }
                    NodeKind::Unary {
                        prefix,
                        suffix,
                        child,
                    } => {
                        if !suffix.is_empty() {
                            self.emit_stack.push(EmitStep::Str(suffix));
                        }
                        self.emit_stack.push(EmitStep::Node(child));
                        if !prefix.is_empty() {
                            out.push_str(prefix);
                        }
                    }
                    NodeKind::Binary { op, left, right } => {
                        self.emit_stack.push(EmitStep::Node(right));
                        self.emit_stack.push(EmitStep::Str(op));
                        self.emit_stack.push(EmitStep::Node(left));
                    }
                    NodeKind::Call {
                        prefix,
                        cetab_id,
                        args_start,
                        args_len,
                    } => {
                        out.push_str(prefix);
                        if let Some(num) = cetab_id {
                            push_u32(&mut out, num);
                        }
                        out.push('(');
                        self.emit_stack.push(EmitStep::Str(")"));
                        let start = args_start as usize;
                        let count = usize::from(args_len);
                        for k in (0..count).rev() {
                            self.emit_stack
                                .push(EmitStep::Node(self.arg_pool[start + k]));
                            if k > 0 {
                                self.emit_stack.push(EmitStep::Str(","));
                            }
                        }
                    }
                },
            }
        }
        if partial {
            out.push(')');
        }
        out
    }

    fn build_shared_template(
        &mut self,
        biff12: bool,
        work_bytes: usize,
    ) -> Option<CompiledSharedFormula> {
        let &root = self.stack.last()?;
        let root_len = self.nodes[root as usize].byte_len;
        if root_len == 0 {
            return None;
        }
        let mut text = String::with_capacity(root_len);
        let mut pieces: Vec<SharedPiece> = Vec::new();
        let mut rel_ref_count = 0usize;
        let push_lit = |text: &mut String, pieces: &mut Vec<SharedPiece>, s: &str| {
            if s.is_empty() {
                return;
            }
            let start = text.len();
            text.push_str(s);
            let added = s.len();
            if let Some(SharedPiece::Literal { len, .. }) = pieces.last_mut() {
                *len = len.saturating_add(added as u32);
            } else {
                pieces.push(SharedPiece::Literal {
                    start: start as u32,
                    len: added as u32,
                });
            }
        };

        let push_rel_ref = |text: &mut String,
                            pieces: &mut Vec<SharedPiece>,
                            rel_ref_count: &mut usize,
                            row: u32,
                            col_packed: u16| {
            if !biff12 {
                let col_raw = col_packed & 0x3FFF;
                let col_relative = col_packed & 0x4000 != 0;
                let row_relative = col_packed & 0x8000 != 0;
                match (col_relative, row_relative) {
                    (false, false) if col_raw <= 255 && row <= 65_535 => {
                        let mut static_ref = String::with_capacity(8);
                        static_ref.push('$');
                        push_biff8_col(&mut static_ref, col_raw as u8);
                        static_ref.push('$');
                        push_u32(&mut static_ref, row + 1);
                        push_lit(text, pieces, &static_ref);
                        return;
                    }
                    (false, true) if col_raw <= 255 => {
                        let mut col_prefix = String::with_capacity(3);
                        col_prefix.push('$');
                        push_biff8_col(&mut col_prefix, col_raw as u8);
                        push_lit(text, pieces, &col_prefix);
                        pieces.push(SharedPiece::RelRowBiff8 {
                            row_off: row as u16,
                        });
                        *rel_ref_count += 1;
                        return;
                    }
                    (true, false) if row <= 65_535 => {
                        pieces.push(SharedPiece::RelColBiff8 {
                            col_off: col_raw as u8,
                        });
                        let mut row_suffix = String::with_capacity(6);
                        row_suffix.push('$');
                        push_u32(&mut row_suffix, row + 1);
                        push_lit(text, pieces, &row_suffix);
                        *rel_ref_count += 1;
                        return;
                    }
                    (true, true) => {
                        pieces.push(SharedPiece::RelBothBiff8 {
                            row_off: row as u16,
                            col_off: col_raw as u8,
                        });
                        *rel_ref_count += 1;
                        return;
                    }
                    _ => {}
                }
            }
            pieces.push(SharedPiece::RelRef { row, col_packed });
            *rel_ref_count += 1;
        };

        self.emit_stack.clear();
        self.emit_stack.push(EmitStep::Node(root));
        while let Some(step) = self.emit_stack.pop() {
            match step {
                EmitStep::Str(s) => push_lit(&mut text, &mut pieces, s),
                EmitStep::Node(idx) => match self.nodes[idx as usize].kind {
                    NodeKind::Static(s) => push_lit(&mut text, &mut pieces, s),
                    NodeKind::Slice { start, len } => {
                        let s = start as usize;
                        push_lit(&mut text, &mut pieces, &self.text_buf[s..s + len as usize]);
                    }
                    NodeKind::RelRef {
                        row, col_packed, ..
                    } => {
                        push_rel_ref(&mut text, &mut pieces, &mut rel_ref_count, row, col_packed);
                    }
                    NodeKind::RelArea { r0, c0, r1, c1, .. } => {
                        push_rel_ref(&mut text, &mut pieces, &mut rel_ref_count, r0, c0);
                        push_lit(&mut text, &mut pieces, ":");
                        push_rel_ref(&mut text, &mut pieces, &mut rel_ref_count, r1, c1);
                    }
                    NodeKind::Unary {
                        prefix,
                        suffix,
                        child,
                    } => {
                        if !suffix.is_empty() {
                            self.emit_stack.push(EmitStep::Str(suffix));
                        }
                        self.emit_stack.push(EmitStep::Node(child));
                        if !prefix.is_empty() {
                            push_lit(&mut text, &mut pieces, prefix);
                        }
                    }
                    NodeKind::Binary { op, left, right } => {
                        self.emit_stack.push(EmitStep::Node(right));
                        self.emit_stack.push(EmitStep::Str(op));
                        self.emit_stack.push(EmitStep::Node(left));
                    }
                    NodeKind::Call {
                        prefix,
                        cetab_id,
                        args_start,
                        args_len,
                    } => {
                        push_lit(&mut text, &mut pieces, prefix);
                        if let Some(num) = cetab_id {
                            let start = text.len();
                            push_u32(&mut text, num);
                            let added = text.len() - start;
                            if let Some(SharedPiece::Literal { len, .. }) = pieces.last_mut() {
                                *len = len.saturating_add(added as u32);
                            } else {
                                pieces.push(SharedPiece::Literal {
                                    start: start as u32,
                                    len: added as u32,
                                });
                            }
                        }
                        push_lit(&mut text, &mut pieces, "(");
                        self.emit_stack.push(EmitStep::Str(")"));
                        let start = args_start as usize;
                        let count = usize::from(args_len);
                        for k in (0..count).rev() {
                            self.emit_stack
                                .push(EmitStep::Node(self.arg_pool[start + k]));
                            if k > 0 {
                                self.emit_stack.push(EmitStep::Str(","));
                            }
                        }
                    }
                },
            }
        }
        Some(CompiledSharedFormula {
            text,
            pieces,
            rel_ref_count,
            biff12,
            work_bytes,
        })
    }
}

#[derive(Clone, Copy)]
enum SharedPiece {
    Literal { start: u32, len: u32 },
    RelRowBiff8 { row_off: u16 },
    RelColBiff8 { col_off: u8 },
    RelBothBiff8 { row_off: u16, col_off: u8 },
    RelRef { row: u32, col_packed: u16 },
}

/// Pre-compiled `SHRFMLA` template that renders follower cells at `(row, col)`
/// in a single linear pass without re-parsing `rgce`.
pub(crate) struct CompiledSharedFormula {
    text: String,
    pieces: Vec<SharedPiece>,
    rel_ref_count: usize,
    biff12: bool,
    work_bytes: usize,
}

impl CompiledSharedFormula {
    /// Cumulative decompilation work bytes measured on the anchor formula.
    #[inline]
    pub(crate) fn work_bytes(&self) -> usize {
        self.work_bytes
    }

    /// Instantiate this shared formula for a follower cell at `(row, col)`.
    pub(crate) fn render(&self, row: u32, col: u16) -> String {
        let max_possible = self
            .text
            .len()
            .saturating_add(self.rel_ref_count.saturating_mul(12));
        let needs_per_piece_check = max_possible > crate::limits::MAX_FORMULA_DECOMPILE_BYTES;
        let cap = self
            .text
            .len()
            .saturating_add(self.rel_ref_count.saturating_mul(8))
            .min(crate::limits::MAX_FORMULA_DECOMPILE_BYTES);
        let mut out = String::with_capacity(cap);
        let row_u16 = row as u16;
        let col_u8 = col as u8;
        for &piece in &self.pieces {
            match piece {
                SharedPiece::Literal { start, len } => {
                    let s = start as usize;
                    out.push_str(&self.text[s..s + len as usize]);
                }
                SharedPiece::RelRowBiff8 { row_off } => {
                    push_u32(&mut out, u32::from(row_u16.wrapping_add(row_off)) + 1);
                }
                SharedPiece::RelColBiff8 { col_off } => {
                    push_biff8_col(&mut out, col_u8.wrapping_add(col_off));
                }
                SharedPiece::RelBothBiff8 { row_off, col_off } => {
                    push_biff8_col(&mut out, col_u8.wrapping_add(col_off));
                    push_u32(&mut out, u32::from(row_u16.wrapping_add(row_off)) + 1);
                }
                SharedPiece::RelRef {
                    row: r,
                    col_packed: c,
                } => {
                    let context = Context {
                        biff12: self.biff12,
                        biff5: false,
                        name_formula: false,
                        base_row: row,
                        base_col: col,
                        sheet_names: &[],
                        extern_sheets: &[],
                        external_names: &[],
                        defined_names: &[],
                    };
                    push_ref_a1(&mut out, r, c, &context, true);
                }
            }
            if needs_per_piece_check && out.len() > crate::limits::MAX_FORMULA_DECOMPILE_BYTES {
                return String::new();
            }
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AstStatus {
    Complete,
    Partial,
    BudgetExceeded,
}

struct AstOutcome {
    status: AstStatus,
    used_relative_ref: bool,
    work_bytes: usize,
}

fn decimal_digits_len(mut value: u32) -> usize {
    let mut len = 1usize;
    while value >= 10 {
        value /= 10;
        len += 1;
    }
    len
}

fn decompile_ast(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &Context<'_>,
    scratch: &mut PtgScratch,
) -> AstOutcome {
    use crate::limits::{MAX_FORMULA_DECOMPILE_BYTES, MAX_PTG_RGCE_BYTES, MAX_PTG_WORK_BYTES};
    const MAX_PTG_STACK_ITEMS: usize = 2_048;

    scratch.clear();
    if rgce.len() > MAX_PTG_RGCE_BYTES {
        return AstOutcome {
            status: AstStatus::BudgetExceeded,
            used_relative_ref: false,
            work_bytes: rgce.len().min(MAX_PTG_WORK_BYTES),
        };
    }

    let mut stack_bytes = 0usize;
    let mut work_bytes = 0usize;
    let mut used_relative_ref = false;

    let push_checked = |scratch: &mut PtgScratch,
                        stack_bytes: &mut usize,
                        work_bytes: &mut usize,
                        kind: NodeKind,
                        len: usize|
     -> bool {
        let item_work = len.max(std::mem::size_of::<String>());
        if scratch.stack.len() >= MAX_PTG_STACK_ITEMS
            || stack_bytes.saturating_add(len) > MAX_FORMULA_DECOMPILE_BYTES
            || work_bytes.saturating_add(item_work) > MAX_PTG_WORK_BYTES
        {
            return false;
        }
        *stack_bytes += len;
        *work_bytes += item_work;
        let idx = scratch.push_node(kind, len);
        scratch.stack.push(idx);
        true
    };

    let mut i = 0usize;
    let mut extra_i = 0usize;
    while i < rgce.len() {
        let ptg = rgce[i];
        i += 1;
        // Match the full token: operators (0x03–0x14, no class bits) are distinct
        // from operands whose low 5 bits collide but carry a 0x20/0x40/0x60 class
        // (e.g. PtgSub 0x04 vs PtgRef 0x24).
        match ptg {
            // Binary operators.
            0x03..=0x0E => {
                let op = match ptg {
                    0x03 => "+",
                    0x04 => "-",
                    0x05 => "*",
                    0x06 => "/",
                    0x07 => "^",
                    0x08 => "&",
                    0x09 => "<",
                    0x0A => "<=",
                    0x0B => "=",
                    0x0C => ">=",
                    0x0D => ">",
                    0x0E => "<>",
                    _ => "?",
                };
                let (Some(b), Some(a)) = (scratch.stack.pop(), scratch.stack.pop()) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let b_len = scratch.nodes[b as usize].byte_len;
                let a_len = scratch.nodes[a as usize].byte_len;
                let added = op.len().saturating_add(b_len);
                if stack_bytes.saturating_add(op.len()) > MAX_FORMULA_DECOMPILE_BYTES
                    || work_bytes.saturating_add(added) > MAX_PTG_WORK_BYTES
                {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                stack_bytes += op.len();
                work_bytes += added;
                let idx = scratch.push_node(
                    NodeKind::Binary {
                        op,
                        left: a,
                        right: b,
                    },
                    a_len + op.len() + b_len,
                );
                scratch.stack.push(idx);
            }
            // Binary reference operators: intersection, union, and range.
            0x0F..=0x11 => {
                let op = match ptg {
                    0x0F => " ",
                    0x10 => ",",
                    0x11 => ":",
                    _ => "?",
                };
                let (Some(b), Some(a)) = (scratch.stack.pop(), scratch.stack.pop()) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let b_len = scratch.nodes[b as usize].byte_len;
                let a_len = scratch.nodes[a as usize].byte_len;
                let added = op.len().saturating_add(b_len);
                if stack_bytes.saturating_add(op.len()) > MAX_FORMULA_DECOMPILE_BYTES
                    || work_bytes.saturating_add(added) > MAX_PTG_WORK_BYTES
                {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                stack_bytes += op.len();
                work_bytes += added;
                let idx = scratch.push_node(
                    NodeKind::Binary {
                        op,
                        left: a,
                        right: b,
                    },
                    a_len + op.len() + b_len,
                );
                scratch.stack.push(idx);
            }
            0x12 => {} // PtgUplus — no-op
            0x13 => {
                if let Some(a) = scratch.stack.pop() {
                    let old_len = scratch.nodes[a as usize].byte_len;
                    stack_bytes = stack_bytes.saturating_sub(old_len);
                    let new_len = old_len.saturating_add(1);
                    if !push_checked(
                        scratch,
                        &mut stack_bytes,
                        &mut work_bytes,
                        NodeKind::Unary {
                            prefix: "-",
                            suffix: "",
                            child: a,
                        },
                        new_len,
                    ) {
                        return AstOutcome {
                            status: AstStatus::BudgetExceeded,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                }
            }
            0x14 => {
                if let Some(a) = scratch.stack.pop() {
                    if stack_bytes.saturating_add(1) > MAX_FORMULA_DECOMPILE_BYTES
                        || work_bytes.saturating_add(1) > MAX_PTG_WORK_BYTES
                    {
                        return AstOutcome {
                            status: AstStatus::BudgetExceeded,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                    let old_len = scratch.nodes[a as usize].byte_len;
                    stack_bytes += 1;
                    work_bytes += 1;
                    let idx = scratch.push_node(
                        NodeKind::Unary {
                            prefix: "",
                            suffix: "%",
                            child: a,
                        },
                        old_len + 1,
                    );
                    scratch.stack.push(idx);
                }
            }
            0x15 => {
                if let Some(a) = scratch.stack.pop() {
                    let old_len = scratch.nodes[a as usize].byte_len;
                    stack_bytes = stack_bytes.saturating_sub(old_len);
                    let new_len = old_len.saturating_add(2);
                    if !push_checked(
                        scratch,
                        &mut stack_bytes,
                        &mut work_bytes,
                        NodeKind::Unary {
                            prefix: "(",
                            suffix: ")",
                            child: a,
                        },
                        new_len,
                    ) {
                        return AstOutcome {
                            status: AstStatus::BudgetExceeded,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                }
            }
            0x16 => {
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Static(""),
                    0,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            } // PtgMissArg
            0x17 => {
                // BIFF8/12 PtgStr uses ShortXLUnicodeString (cch, grbit,
                // chars); BIFF5/7 stores cch followed directly by codepage
                // bytes. Legacy bytes are preserved one-to-one here because
                // the token context intentionally has no workbook decoder.
                let cch = *rgce.get(i).unwrap_or(&0) as usize;
                let start = scratch.text_buf.len();
                scratch.text_buf.push('"');
                let used = if context.biff5 {
                    if let Some(bytes) = rgce.get(i + 1..i + 1 + cch) {
                        for &b in bytes {
                            let ch = char::from(b);
                            if ch == '"' {
                                scratch.text_buf.push_str("\"\"");
                            } else {
                                scratch.text_buf.push(ch);
                            }
                        }
                    }
                    1 + cch
                } else if rgce.get(i + 1).map_or(0, |g| g & 1) == 1 {
                    let bytes = cch * 2;
                    scratch.utf16_buf.clear();
                    scratch.utf16_buf.extend(
                        rgce.get(i + 2..i + 2 + bytes)
                            .unwrap_or(&[])
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .copied()
                            .map(u16::from_le_bytes),
                    );
                    for ch in char::decode_utf16(scratch.utf16_buf.iter().copied())
                        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                    {
                        if ch == '"' {
                            scratch.text_buf.push_str("\"\"");
                        } else {
                            scratch.text_buf.push(ch);
                        }
                    }
                    2 + bytes
                } else {
                    if let Some(bytes) = rgce.get(i + 2..i + 2 + cch) {
                        if bytes.is_ascii() && !bytes.contains(&b'"') {
                            if let Ok(s) = std::str::from_utf8(bytes) {
                                scratch.text_buf.push_str(s);
                            }
                        } else {
                            for &b in bytes {
                                let ch = char::from(b);
                                if ch == '"' {
                                    scratch.text_buf.push_str("\"\"");
                                } else {
                                    scratch.text_buf.push(ch);
                                }
                            }
                        }
                    }
                    2 + cch
                };
                scratch.text_buf.push('"');
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += used;
            }
            0x1C => {
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Static("#ERR"),
                    4,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 1;
            }
            0x1D => {
                let s = if rgce.get(i).copied().unwrap_or(0) != 0 {
                    "TRUE"
                } else {
                    "FALSE"
                };
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Static(s),
                    s.len(),
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 1;
            }
            0x1E => {
                let start = scratch.text_buf.len();
                push_u32(
                    &mut scratch.text_buf,
                    u32::from(u16le(rgce, i).unwrap_or(0)),
                );
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 2;
            }
            0x1F => {
                let f = rgce
                    .get(i..i + 8)
                    .map(|b| f64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
                    .unwrap_or(0.0);
                let start = scratch.text_buf.len();
                crate::push_formatted_number(&mut scratch.text_buf, f);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 8;
            }
            0x01 => {
                // PtgExp points to the anchor cell for a shared/array formula.
                // Resolution is performed by the workbook reader; preserve an
                // explicit marker when the anchor is unavailable.
                let (row, col, used) = if context.biff12 {
                    let (Some(row), Some(col)) = (
                        u32le(rgce, i),
                        u32le(rgb_extra, extra_i).and_then(|col| u16::try_from(col).ok()),
                    ) else {
                        return AstOutcome {
                            status: AstStatus::Partial,
                            used_relative_ref,
                            work_bytes,
                        };
                    };
                    extra_i += 4;
                    (row, col, 4)
                } else {
                    let (Some(row), Some(col)) = (u16le(rgce, i), u16le(rgce, i + 2)) else {
                        return AstOutcome {
                            status: AstStatus::Partial,
                            used_relative_ref,
                            work_bytes,
                        };
                    };
                    (u32::from(row), col, 4)
                };
                i += used;
                let start = scratch.text_buf.len();
                scratch.text_buf.push_str("_xlfn.RXLS_SHARED(");
                push_ref_a1(
                    &mut scratch.text_buf,
                    row,
                    col & 0x3FFF,
                    &Context::new(true),
                    false,
                );
                scratch.text_buf.push(')');
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgAttr control/display tokens. Most do not alter the RPN stack;
            // PtgAttrSum is the compact SUM(one-argument) encoding.
            0x19 => {
                let (Some(flags), Some(value)) = (rgce.get(i).copied(), u16le(rgce, i + 1)) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 3;
                if flags & 0x04 != 0 {
                    let offsets = usize::from(value).saturating_add(1);
                    let bytes = offsets.saturating_mul(2);
                    if rgce.get(i..i.saturating_add(bytes)).is_none() {
                        return AstOutcome {
                            status: AstStatus::Partial,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                    i += bytes;
                }
                if flags & 0x10 != 0 {
                    let Some(arg) = scratch.stack.pop() else {
                        return AstOutcome {
                            status: AstStatus::Partial,
                            used_relative_ref,
                            work_bytes,
                        };
                    };
                    let old_len = scratch.nodes[arg as usize].byte_len;
                    stack_bytes = stack_bytes.saturating_sub(old_len);
                    let new_len = old_len.saturating_add(5);
                    if !push_checked(
                        scratch,
                        &mut stack_bytes,
                        &mut work_bytes,
                        NodeKind::Unary {
                            prefix: "SUM(",
                            suffix: ")",
                            child: arg,
                        },
                        new_len,
                    ) {
                        return AstOutcome {
                            status: AstStatus::BudgetExceeded,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                }
            }
            // PtgArray stores its values in the corresponding PtgExtraArray in
            // RgbExtra. Consume both structures in token order.
            0x20 | 0x40 | 0x60 => {
                let bytes = if context.biff12 { 14 } else { 7 };
                if rgce.get(i..i + bytes).is_none() {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += bytes;
                let (kind, len) =
                    match parse_array_constant(rgb_extra, &mut extra_i, context.biff12) {
                        Some(item) => {
                            let start = scratch.text_buf.len();
                            scratch.text_buf.push_str(&item);
                            let len = item.len();
                            (
                                NodeKind::Slice {
                                    start: start as u32,
                                    len: len as u32,
                                },
                                len,
                            )
                        }
                        None => (NodeKind::Static("{#ARRAY!}"), 9),
                    };
                if !push_checked(scratch, &mut stack_bytes, &mut work_bytes, kind, len) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgName (class 0x23/0x43/0x63): defined-name index + reserved.
            0x23 | 0x43 | 0x63 => {
                let Some(index) = u32le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let start = scratch.text_buf.len();
                match index
                    .checked_sub(1)
                    .and_then(|idx| usize::try_from(idx).ok())
                    .and_then(|idx| context.defined_names.get(idx))
                {
                    Some(name) => scratch.text_buf.push_str(bounded_name(name)),
                    None => {
                        scratch.text_buf.push_str("Name");
                        push_u32(&mut scratch.text_buf, index);
                    }
                }
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 4;
            }
            // PtgRef (class 0x24/0x44/0x64): a RgceLoc (row, packed col).
            0x24 | 0x44 | 0x64 => {
                let Some((row, col, n)) = read_loc(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let start = scratch.text_buf.len();
                push_ref_a1(&mut scratch.text_buf, row, col, context, false);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            // PtgRefErr / PtgAreaErr retain an explicit invalid reference while
            // consuming the same coordinate payload width as their valid peers.
            0x2A | 0x4A | 0x6A => {
                let bytes = if context.biff12 { 6 } else { 4 };
                if rgce.get(i..i + bytes).is_none() {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += bytes;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Static("#REF!"),
                    5,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            0x2B | 0x4B | 0x6B => {
                let bytes = if context.biff12 { 12 } else { 8 };
                if rgce.get(i..i + bytes).is_none() {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += bytes;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Static("#REF!"),
                    5,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgRefN / PtgAreaN use the same packed relative coordinate
            // structures and are valid in shared/name formula definitions.
            0x2C | 0x4C | 0x6C => {
                let Some((row, col, n)) = read_loc(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                used_relative_ref = true;
                let start = scratch.text_buf.len();
                push_ref_a1(&mut scratch.text_buf, row, col, context, true);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::RelRef {
                        start: start as u32,
                        len: len as u32,
                        row,
                        col_packed: col,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            0x2D | 0x4D | 0x6D => {
                let Some((r0, r1, c0, c1, n)) = read_area(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                used_relative_ref = true;
                let start = scratch.text_buf.len();
                push_ref_a1(&mut scratch.text_buf, r0, c0, context, true);
                scratch.text_buf.push(':');
                push_ref_a1(&mut scratch.text_buf, r1, c1, context, true);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::RelArea {
                        start: start as u32,
                        len: len as u32,
                        r0,
                        c0,
                        r1,
                        c1,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            // PtgNameX: the ixti selects an XTI entry, whose SUPBOOK index in
            // turn selects a one-based external-name table. Preserve both
            // indices diagnostically when the source table is absent/damaged.
            0x39 | 0x59 | 0x79 => {
                let (Some(ixti), Some(index)) = (u16le(rgce, i), u32le(rgce, i + 2)) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 6;
                let resolved = context
                    .extern_sheets
                    .get(usize::from(ixti))
                    .and_then(|xti| {
                        let names = context.external_names.get(xti.supbook_index)?;
                        let index = usize::try_from(index.checked_sub(1)?).ok()?;
                        names.get(index)
                    })
                    .filter(|name| !name.is_empty());
                let start = scratch.text_buf.len();
                scratch.text_buf.push_str("[ixti:");
                push_u32(&mut scratch.text_buf, u32::from(ixti));
                scratch.text_buf.push_str("]!");
                match resolved {
                    Some(name) => scratch.text_buf.push_str(bounded_name(name)),
                    None => {
                        scratch.text_buf.push_str("ExternalName");
                        push_u32(&mut scratch.text_buf, index);
                    }
                }
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgArea (class 0x25/0x45/0x65): a RgceArea (rowFirst/Last, colFirst/Last).
            0x25 | 0x45 | 0x65 => {
                let Some((r0, r1, c0, c1, n)) = read_area(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let start = scratch.text_buf.len();
                push_ref_a1(&mut scratch.text_buf, r0, c0, context, false);
                scratch.text_buf.push(':');
                push_ref_a1(&mut scratch.text_buf, r1, c1, context, false);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            // PtgRef3d / PtgArea3d include an external-sheet index before the
            // same loc/area payload. The model has no sheet-qualified formula
            // surface yet, so expose the coordinate best-effort.
            0x1A | 0x3A | 0x5A | 0x7A => {
                let Some(ixti) = u16le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 2;
                let Some((row, col, n)) = read_loc(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                if context.name_formula {
                    used_relative_ref = true;
                }
                let start = scratch.text_buf.len();
                scratch.push_cached_sheet_prefix(ixti, context);
                push_ref_a1(
                    &mut scratch.text_buf,
                    row,
                    col,
                    context,
                    context.name_formula,
                );
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            0x1B | 0x3B | 0x5B | 0x7B => {
                let Some(ixti) = u16le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 2;
                let Some((r0, r1, c0, c1, n)) = read_area(rgce, i, context.biff12) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                if context.name_formula {
                    used_relative_ref = true;
                }
                let start = scratch.text_buf.len();
                scratch.push_cached_sheet_prefix(ixti, context);
                push_ref_a1(&mut scratch.text_buf, r0, c0, context, context.name_formula);
                scratch.text_buf.push(':');
                push_ref_a1(&mut scratch.text_buf, r1, c1, context, context.name_formula);
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += n;
            }
            0x3C | 0x5C | 0x7C => {
                let Some(ixti) = u16le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let bytes = if context.biff12 { 6 } else { 4 };
                if rgce.get(i + 2..i + 2 + bytes).is_none() {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 2 + bytes;
                let start = scratch.text_buf.len();
                scratch.push_cached_sheet_prefix(ixti, context);
                scratch.text_buf.push_str("#REF!");
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            0x3D | 0x5D | 0x7D => {
                let Some(ixti) = u16le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let bytes = if context.biff12 { 12 } else { 8 };
                if rgce.get(i + 2..i + 2 + bytes).is_none() {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                i += 2 + bytes;
                let start = scratch.text_buf.len();
                scratch.push_cached_sheet_prefix(ixti, context);
                scratch.text_buf.push_str("#REF!");
                let len = scratch.text_buf.len() - start;
                if !push_checked(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    NodeKind::Slice {
                        start: start as u32,
                        len: len as u32,
                    },
                    len,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgFunc (0x21/0x41/0x61): iftab:u16, fixed args.
            0x21 | 0x41 | 0x61 => {
                let Some(id) = u16le(rgce, i) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 2;
                let Some(function) = crate::ftab::function(id) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let Some(arity) = function.fixed_arity else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                if scratch.stack.len() < arity {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                if !push_call_node(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    arity,
                    function.name,
                    None,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            // PtgFuncVar (0x22/0x42/0x62): cArgs:u8, iftab:u16.
            0x22 | 0x42 | 0x62 => {
                let Some(cargs) = rgce.get(i).copied().map(usize::from) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                let Some(raw_id) = u16le(rgce, i + 1) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                i += 3;
                if raw_id & 0x8000 != 0 {
                    if scratch.stack.len() < cargs {
                        return AstOutcome {
                            status: AstStatus::Partial,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                    if !push_call_node(
                        scratch,
                        &mut stack_bytes,
                        &mut work_bytes,
                        cargs,
                        "_xlfn.CETAB",
                        Some(u32::from(raw_id & 0x7FFF)),
                    ) {
                        return AstOutcome {
                            status: AstStatus::BudgetExceeded,
                            used_relative_ref,
                            work_bytes,
                        };
                    }
                    continue;
                }
                let id = raw_id;
                let Some(function) = crate::ftab::function(id) else {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                };
                if scratch.stack.len() < cargs {
                    return AstOutcome {
                        status: AstStatus::Partial,
                        used_relative_ref,
                        work_bytes,
                    };
                }
                if !push_call_node(
                    scratch,
                    &mut stack_bytes,
                    &mut work_bytes,
                    cargs,
                    function.name,
                    None,
                ) {
                    return AstOutcome {
                        status: AstStatus::BudgetExceeded,
                        used_relative_ref,
                        work_bytes,
                    };
                }
            }
            _ => {
                return AstOutcome {
                    status: AstStatus::Partial,
                    used_relative_ref,
                    work_bytes,
                };
            }
        }
    }
    AstOutcome {
        status: AstStatus::Complete,
        used_relative_ref,
        work_bytes,
    }
}

fn push_call_node(
    scratch: &mut PtgScratch,
    stack_bytes: &mut usize,
    work_bytes: &mut usize,
    arity: usize,
    prefix: &'static str,
    numeric_suffix: Option<u32>,
) -> bool {
    use crate::limits::{MAX_FORMULA_DECOMPILE_BYTES, MAX_PTG_WORK_BYTES};
    const MAX_PTG_STACK_ITEMS: usize = 2_048;

    let start = scratch.stack.len() - arity;
    let args_start = scratch.arg_pool.len() as u32;
    let mut popped_bytes = 0usize;
    for &node_idx in &scratch.stack[start..] {
        popped_bytes = popped_bytes.saturating_add(scratch.nodes[node_idx as usize].byte_len);
        scratch.arg_pool.push(node_idx);
    }
    scratch.stack.truncate(start);
    *stack_bytes = stack_bytes.saturating_sub(popped_bytes);

    let commas = arity.saturating_sub(1);
    let suffix_len = numeric_suffix.map_or(0, decimal_digits_len);
    let new_len = prefix
        .len()
        .saturating_add(suffix_len)
        .saturating_add(2)
        .saturating_add(popped_bytes)
        .saturating_add(commas);
    let item_work = new_len.max(std::mem::size_of::<String>());
    if scratch.stack.len() >= MAX_PTG_STACK_ITEMS
        || stack_bytes.saturating_add(new_len) > MAX_FORMULA_DECOMPILE_BYTES
        || work_bytes.saturating_add(item_work) > MAX_PTG_WORK_BYTES
    {
        return false;
    }
    *stack_bytes += new_len;
    *work_bytes += item_work;
    let idx = scratch.push_node(
        NodeKind::Call {
            prefix,
            cetab_id: numeric_suffix,
            args_start,
            args_len: arity as u16,
        },
        new_len,
    );
    scratch.stack.push(idx);
    true
}

fn parse_array_constant(extra: &[u8], offset: &mut usize, biff12: bool) -> Option<String> {
    let (rows, cols, header) = if biff12 {
        (
            usize::try_from(u32le(extra, *offset)?).ok()?,
            usize::try_from(u32le(extra, offset.checked_add(4)?)?).ok()?,
            8usize,
        )
    } else {
        (
            usize::from(u16le(extra, offset.checked_add(1)?)?).checked_add(1)?,
            usize::from(*extra.get(*offset)?).checked_add(1)?,
            3usize,
        )
    };
    let count = rows.checked_mul(cols)?;
    if rows == 0 || cols == 0 || count > 65_536 {
        return None;
    }
    *offset = offset.checked_add(header)?;
    let mut out = String::from("{");
    for row in 0..rows {
        if row != 0 {
            out.push(';');
        }
        for col in 0..cols {
            if col != 0 {
                out.push(',');
            }
            let item = if biff12 {
                parse_ser_ar_biff12(extra, offset)?
            } else {
                parse_ser_ar_biff8(extra, offset)?
            };
            if out.len().saturating_add(item.len()) > crate::limits::MAX_FORMULA_DECOMPILE_BYTES {
                return None;
            }
            out.push_str(&item);
        }
    }
    out.push('}');
    Some(out)
}

fn parse_ser_ar_biff8(extra: &[u8], offset: &mut usize) -> Option<String> {
    let kind = *extra.get(*offset)?;
    match kind {
        0x00 => {
            extra.get(*offset..offset.checked_add(9)?)?;
            *offset += 9;
            Some(String::new())
        }
        0x01 => {
            let value = extra
                .get(offset.checked_add(1)?..offset.checked_add(9)?)
                .and_then(|bytes| bytes.try_into().ok())
                .map(f64::from_le_bytes)?;
            *offset += 9;
            Some(crate::format_number(value))
        }
        0x02 => {
            let cch = usize::from(u16le(extra, offset.checked_add(1)?)?);
            let flags_at = offset.checked_add(3)?;
            let high = extra.get(flags_at).copied()? & 1 != 0;
            let chars_at = flags_at.checked_add(1)?;
            let (text, bytes) = if high {
                let bytes = cch.checked_mul(2)?;
                let units = extra
                    .get(chars_at..chars_at.checked_add(bytes)?)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>();
                (String::from_utf16_lossy(&units), bytes)
            } else {
                let bytes = extra.get(chars_at..chars_at.checked_add(cch)?)?;
                (bytes.iter().map(|byte| char::from(*byte)).collect(), cch)
            };
            *offset = chars_at.checked_add(bytes)?;
            Some(format!("\"{}\"", text.replace('"', "\"\"")))
        }
        0x04 => {
            let value = extra.get(offset.checked_add(1)?).copied()? != 0;
            extra.get(*offset..offset.checked_add(9)?)?;
            *offset += 9;
            Some(if value { "TRUE" } else { "FALSE" }.to_string())
        }
        0x10 => {
            let code = extra.get(offset.checked_add(1)?).copied()?;
            extra.get(*offset..offset.checked_add(9)?)?;
            *offset += 9;
            Some(crate::error_code(code).to_string())
        }
        _ => None,
    }
}

fn parse_ser_ar_biff12(extra: &[u8], offset: &mut usize) -> Option<String> {
    let kind = *extra.get(*offset)?;
    match kind {
        0x00 => {
            let value = extra
                .get(offset.checked_add(1)?..offset.checked_add(9)?)
                .and_then(|bytes| bytes.try_into().ok())
                .map(f64::from_le_bytes)?;
            *offset += 9;
            Some(crate::format_number(value))
        }
        0x01 => {
            let cch = usize::try_from(u32le(extra, offset.checked_add(1)?)?).ok()?;
            let chars_at = offset.checked_add(5)?;
            let bytes = cch.checked_mul(2)?;
            let units = extra
                .get(chars_at..chars_at.checked_add(bytes)?)?
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>();
            *offset = chars_at.checked_add(bytes)?;
            let text = String::from_utf16_lossy(&units);
            Some(format!("\"{}\"", text.replace('"', "\"\"")))
        }
        0x02 => {
            let value = extra.get(offset.checked_add(1)?).copied()? != 0;
            extra.get(*offset..offset.checked_add(5)?)?;
            *offset += 5;
            Some(if value { "TRUE" } else { "FALSE" }.to_string())
        }
        0x04 => {
            let code = extra.get(offset.checked_add(1)?).copied()?;
            extra.get(*offset..offset.checked_add(5)?)?;
            *offset += 5;
            Some(crate::error_code(code).to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes(value: &str) -> Vec<u8> {
        if value == "-" {
            return Vec::new();
        }
        assert_eq!(value.len() % 2, 0, "hex fixture must have byte pairs");
        value
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let text = std::str::from_utf8(pair).unwrap();
                u8::from_str_radix(text, 16).unwrap()
            })
            .collect()
    }

    #[test]
    fn independent_formula_source_oracle_matches_all_dialects() {
        let fixtures = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/formula-source-fixtures.tsv"
        ));
        let mut checked = 0usize;
        for (line_no, line) in fixtures.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 7, "invalid oracle line {}", line_no + 1);
            let mut context = match fields[0] {
                "biff5" => Context::biff5(),
                "biff8" => Context::new(false),
                "biff12" => Context::new(true),
                dialect => panic!("unknown oracle dialect {dialect}"),
            };
            context.base_row = fields[3].parse().unwrap();
            context.base_col = fields[4].parse().unwrap();
            let rgce = hex_bytes(fields[1]);
            let extra = hex_bytes(fields[2]);
            assert_eq!(
                decompile_parsed_with_context(&rgce, &extra, &context),
                fields[5],
                "oracle line {} ({})",
                line_no + 1,
                fields[6]
            );
            checked += 1;
        }
        assert_eq!(checked, 10);
    }

    #[test]
    fn ref_to_a1() {
        let absolute = Context::new(false);
        assert_eq!(ref_a1(0, 0, &absolute, false), "$A$1");
        assert_eq!(ref_a1(8, 1, &absolute, false), "$B$9");

        let relative = Context {
            base_row: 10,
            base_col: 5,
            ..Context::new(false)
        };
        assert_eq!(ref_a1(0, 0xC000, &relative, false), "A1");
        assert_eq!(ref_a1(0, 0x8000, &relative, false), "$A1");
        assert_eq!(ref_a1(0, 0x4000, &relative, false), "A$1");
        assert_eq!(ref_a1(0, 0xC000, &relative, true), "F11");
        assert_eq!(ref_a1(0, 0x8000, &relative, true), "$A11");
        assert_eq!(ref_a1(0, 0x4000, &relative, true), "F$1");
        assert_eq!(ref_a1(u32::from(u16::MAX), 0xFFFF, &relative, true), "E10");
    }

    #[test]
    fn decompiles_sum_area_times_two() {
        // SUM(A1:A9)*2 = PtgArea(A1:A9) PtgInt(2) PtgFuncVar... actually:
        // PtgArea, PtgFuncVar(1 arg, SUM=4), PtgInt(2), PtgMul.
        let mut rgce = vec![0x25]; // PtgArea
        rgce.extend_from_slice(&0u16.to_le_bytes()); // rowFirst 0
        rgce.extend_from_slice(&8u16.to_le_bytes()); // rowLast 8
        rgce.extend_from_slice(&0xC000u16.to_le_bytes()); // relative col/row
        rgce.extend_from_slice(&0xC000u16.to_le_bytes()); // relative col/row
        rgce.push(0x22); // PtgFuncVar
        rgce.push(1); // cArgs
        rgce.extend_from_slice(&4u16.to_le_bytes()); // SUM
        rgce.push(0x1E); // PtgInt
        rgce.extend_from_slice(&2u16.to_le_bytes());
        rgce.push(0x05); // PtgMul
        assert_eq!(decompile(&rgce, false), "SUM(A1:A9)*2");
    }

    #[test]
    fn decompiles_biff5_string_token_with_legacy_layout() {
        let rgce = [0x17, 3, b'o', b'l', b'd'];
        assert_eq!(decompile_with_context(&rgce, &Context::biff5()), "\"old\"");
    }

    #[test]
    fn decompiles_biff8_array_constant_from_rgb_extra() {
        let rgce = [0x20, 0, 0, 0, 0, 0, 0, 0];
        let mut extra = vec![1, 0, 0]; // two columns, one row
        extra.push(0x01);
        extra.extend_from_slice(&1.0f64.to_le_bytes());
        extra.push(0x02);
        extra.extend_from_slice(&1u16.to_le_bytes());
        extra.push(0); // compressed string
        extra.push(b'x');
        assert_eq!(
            decompile_parsed_with_context(&rgce, &extra, &Context::new(false)),
            "{1,\"x\"}"
        );
    }

    #[test]
    fn decompiles_biff12_array_constant_from_rgb_extra() {
        let rgce = [0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut extra = 1u32.to_le_bytes().to_vec();
        extra.extend_from_slice(&2u32.to_le_bytes());
        extra.push(0x00);
        extra.extend_from_slice(&2.5f64.to_le_bytes());
        extra.extend_from_slice(&[0x02, 1, 0, 0, 0]);
        assert_eq!(
            decompile_parsed_with_context(&rgce, &extra, &Context::new(true)),
            "{2.5,TRUE}"
        );
    }

    #[test]
    fn unknown_token_is_explicit_and_diagnostic() {
        let rgce = [0x1E, 0x05, 0x00, 0xFF]; // PtgInt(5), then a bogus token
        let result = decompile_detailed(&rgce, &[], &Context::new(false));
        assert_eq!(result.formula, "_xlfn.RXLS_PARTIAL(5)");
        assert_eq!(
            result.diagnostics,
            vec![FormulaDiagnostic {
                kind: FormulaDiagnosticKind::IncompleteTokenStream
            }]
        );
    }

    #[test]
    fn decompiles_official_abs_true_false_now_function_ids() {
        assert_eq!(decompile(&[0x1E, 5, 0, 0x21, 0x18, 0], false), "ABS(5)");
        assert_eq!(decompile(&[0x21, 0x22, 0], false), "TRUE()");
        assert_eq!(decompile(&[0x21, 0x23, 0], false), "FALSE()");
        assert_eq!(decompile(&[0x21, 0x4A, 0], false), "NOW()");
    }

    #[test]
    fn namex_resolves_the_original_supbook_name() {
        let extern_sheets = vec![ExternSheet {
            supbook_index: 1,
            first_sheet: 0,
            last_sheet: 0,
        }];
        let external_names = vec![vec![], vec!["ExternalRate".to_string(), String::new()]];
        let context = Context {
            extern_sheets: &extern_sheets,
            external_names: &external_names,
            ..Context::new(false)
        };
        let namex = [0x39, 0, 0, 1, 0, 0, 0];
        assert_eq!(
            decompile_with_context(&namex, &context),
            "[ixti:0]!ExternalRate"
        );

        let empty = [0x39, 0, 0, 2, 0, 0, 0];
        assert_eq!(
            decompile_with_context(&empty, &context),
            "[ixti:0]!ExternalName2"
        );

        let missing = [0x39, 0, 0, 3, 0, 0, 0];
        assert_eq!(
            decompile_with_context(&missing, &context),
            "[ixti:0]!ExternalName3"
        );
    }

    #[test]
    fn decompiles_3d_refs_with_sheet_names() {
        let sheet_names = vec!["Data Sheet".to_string()];
        let extern_sheets = vec![ExternSheet {
            supbook_index: 0,
            first_sheet: 0,
            last_sheet: 0,
        }];
        let context = Context {
            sheet_names: &sheet_names,
            extern_sheets: &extern_sheets,
            ..Context::new(false)
        };
        let ref3d = [0x3A, 0, 0, 3, 0, 4, 0]; // ixti 0, E4
        assert_eq!(
            decompile_with_context(&ref3d, &context),
            "'Data Sheet'!$E$4"
        );

        let mut area3d = vec![0x3B, 0, 0]; // ixti 0
        area3d.extend_from_slice(&0u16.to_le_bytes()); // rowFirst
        area3d.extend_from_slice(&2u16.to_le_bytes()); // rowLast
        area3d.extend_from_slice(&0u16.to_le_bytes()); // colFirst
        area3d.extend_from_slice(&1u16.to_le_bytes()); // colLast
        assert_eq!(
            decompile_with_context(&area3d, &context),
            "'Data Sheet'!$A$1:$B$3"
        );
    }

    #[test]
    fn decompiles_biff12_3d_refs_with_sheet_names() {
        let sheet_names = vec!["Input".to_string(), "Output".to_string()];
        let extern_sheets = vec![ExternSheet {
            supbook_index: 0,
            first_sheet: 0,
            last_sheet: 1,
        }];
        let context = Context {
            sheet_names: &sheet_names,
            extern_sheets: &extern_sheets,
            ..Context::new(true)
        };
        let mut ref3d = vec![0x3A, 0, 0]; // ixti 0
        ref3d.extend_from_slice(&3u32.to_le_bytes()); // row
        ref3d.extend_from_slice(&4u16.to_le_bytes()); // col
        assert_eq!(
            decompile_with_context(&ref3d, &context),
            "Input:Output!$E$4"
        );

        let mut area3d = vec![0x3B, 0, 0]; // ixti 0
        area3d.extend_from_slice(&0u32.to_le_bytes()); // rowFirst
        area3d.extend_from_slice(&2u32.to_le_bytes()); // rowLast
        area3d.extend_from_slice(&0u16.to_le_bytes()); // colFirst
        area3d.extend_from_slice(&1u16.to_le_bytes()); // colLast
        assert_eq!(
            decompile_with_context(&area3d, &context),
            "Input:Output!$A$1:$B$3"
        );
    }

    #[test]
    fn miss_arg_stack_depth_and_oversized_rgce_fail_closed() {
        let many_miss = vec![0x16u8; 4_096];
        let (formula, _, work) = decompile_parsed_with_meta(&many_miss, &[], &Context::new(true));
        assert!(formula.is_empty());
        assert!(work > 0);

        let oversized = vec![0x16u8; crate::limits::MAX_PTG_RGCE_BYTES + 1];
        let (formula, _, work) = decompile_parsed_with_meta(&oversized, &[], &Context::new(true));
        assert!(formula.is_empty());
        assert!(work >= crate::limits::MAX_PTG_RGCE_BYTES);
    }

    #[test]
    fn compiled_shared_formula_matches_direct_decompile_across_followers() {
        // Shared formula: SUM(A1:B2)+$C$1 (relative PtgAreaN + absolute PtgRef)
        let mut rgce = Vec::new();
        // PtgAreaN (0x2D): rowFirst=+0, rowLast=+1, colFirst=+0 (rel), colLast=+1 (rel)
        rgce.push(0x2D);
        rgce.extend_from_slice(&0u16.to_le_bytes());
        rgce.extend_from_slice(&1u16.to_le_bytes());
        rgce.extend_from_slice(&(0xC000u16).to_le_bytes());
        rgce.extend_from_slice(&(0xC001u16).to_le_bytes());
        // PtgAttrSum (0x19, flags=0x10, wAttr=0)
        rgce.extend_from_slice(&[0x19, 0x10, 0x00, 0x00]);
        // PtgRef (0x24): $C$1 (row=0, col=2, abs row/col)
        rgce.push(0x24);
        rgce.extend_from_slice(&0u16.to_le_bytes());
        rgce.extend_from_slice(&2u16.to_le_bytes());
        // PtgAdd (0x03)
        rgce.push(0x03);

        let mut scratch = PtgScratch::default();
        let anchor_ctx = Context {
            base_row: 0,
            base_col: 0,
            ..Context::new(false)
        };
        let (anchor_formula, used_rel, work_bytes, template) =
            compile_shared_formula_scratch(&rgce, &[], &anchor_ctx, &mut scratch);
        assert!(used_rel);
        assert_eq!(anchor_formula, "SUM(A1:B2)+$C$1");
        let template = template.expect("relative shared formula should compile to a template");
        assert_eq!(template.work_bytes(), work_bytes);

        for (row, col) in [(0u32, 0u16), (1, 0), (5, 3), (25, 10)] {
            let ctx = Context {
                base_row: row,
                base_col: col,
                ..Context::new(false)
            };
            let (expected, _, expected_work) = decompile_parsed_with_meta(&rgce, &[], &ctx);
            assert_eq!(template.render(row, col), expected);
            assert!(expected_work > 0);
        }
    }

    #[test]
    fn compiled_shared_formula_biff8_mixed_abs_rel_and_wrapping_parity() {
        // PtgRefN with ($D relative-row) + (relative-col $2) + ($C$1) + (rel-both)
        let mut rgce = Vec::new();
        // $D + row_off=+1 (row_rel=1, col_rel=0 -> 0x8000 | 3)
        rgce.push(0x2C);
        rgce.extend_from_slice(&1u16.to_le_bytes());
        rgce.extend_from_slice(&(0x8003u16).to_le_bytes());
        // col_off=-1 + $2 (row=1, row_rel=0, col_rel=1 -> 0x4000 | 0x3FFF)
        rgce.push(0x2C);
        rgce.extend_from_slice(&1u16.to_le_bytes());
        rgce.extend_from_slice(&(0x4000u16 | 0x3FFFu16).to_le_bytes());
        rgce.push(0x03); // +
                         // $C$1 via PtgRefN (row_rel=0, col_rel=0)
        rgce.push(0x2C);
        rgce.extend_from_slice(&0u16.to_le_bytes());
        rgce.extend_from_slice(&2u16.to_le_bytes());
        rgce.push(0x03); // +
                         // Both relative: row_off=-1, col_off=+2
        rgce.push(0x2C);
        rgce.extend_from_slice(&0xFFFFu16.to_le_bytes());
        rgce.extend_from_slice(&(0xC002u16).to_le_bytes());
        rgce.push(0x03); // +

        let mut scratch = PtgScratch::default();
        let anchor_ctx = Context {
            base_row: 0,
            base_col: 0,
            ..Context::new(false)
        };
        let (_, used_rel, _, template) =
            compile_shared_formula_scratch(&rgce, &[], &anchor_ctx, &mut scratch);
        assert!(used_rel);
        let template = template.expect("expected compiled BIFF8 template");
        for (row, col) in [(0u32, 0u16), (1, 1), (65_535, 255), (100, 27)] {
            let ctx = Context {
                base_row: row,
                base_col: col,
                ..Context::new(false)
            };
            let (expected, _, _) = decompile_parsed_with_meta(&rgce, &[], &ctx);
            assert_eq!(
                template.render(row, col),
                expected,
                "mismatch at ({row}, {col})"
            );
        }
    }

    #[test]
    fn sheet_prefix_cache_invalidates_across_workbook_contexts() {
        // PtgRef3d (0x3A): ixti=0, row=0, col=0 (abs $A$1)
        let rgce = [0x3A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let sheets_a = vec!["Coefficient Table".to_string()];
        let sheets_b = vec!["Summary".to_string()];
        let mut scratch = PtgScratch::default();
        let ctx_a = Context {
            sheet_names: &sheets_a,
            ..Context::new(false)
        };
        let ctx_b = Context {
            sheet_names: &sheets_b,
            ..Context::new(false)
        };
        let (f1, _, _) = decompile_parsed_with_meta_scratch(&rgce, &[], &ctx_a, &mut scratch);
        let (f2, _, _) = decompile_parsed_with_meta_scratch(&rgce, &[], &ctx_a, &mut scratch);
        let (f3, _, _) = decompile_parsed_with_meta_scratch(&rgce, &[], &ctx_b, &mut scratch);
        assert_eq!(f1, "'Coefficient Table'!$A$1");
        assert_eq!(f2, "'Coefficient Table'!$A$1");
        assert_eq!(f3, "Summary!$A$1");
    }
}
