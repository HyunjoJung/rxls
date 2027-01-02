mod cells;
mod rules;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use quick_xml::events::Event;
use quick_xml::Reader;

use super::refs::{parse_range, parse_ref, CompiledSharedXlsxFormula, SheetRange};
use super::style::Styles;
use super::theme::{color_attr, ThemeColors};
use super::{
    attr, attr_false, attr_true, local, parse_bool_attr, with_general_ref_text, SharedString,
    MAX_XLSX_COLUMN_INDEX, MAX_XLSX_ROW_INDEX,
};
use crate::model::{
    parse_decimal_ratio_u64, CellStyleOverlay, ColSpanRecord, ImportedAxisMeasure, LazyColSpans,
    LazyRowStyles,
};
use crate::{
    CellEntry, CellStyle, Color, CondFormat, ConditionalFormatMetadata, DataValidation,
    FormatScript, HeaderFooterKind, PageSetup, PrintLossKind, PrintMetadata, PrintPageOrder,
    ProtectionOptions, Sparkline, SparklineKind,
};

pub(super) use cells::retained_cell_cost;
#[cfg(test)]
pub(super) use cells::RETAINED_CELL_RECORD_BYTES;
use cells::{build_cell, BuildCell};
pub(crate) use cells::{parse_xlsx_number, CellType};
use rules::{
    parse_conditional_rule, parse_data_validation, push_current_conditional_format,
    push_current_data_validation, PendingCfRule,
};

/// `<sheetData><row><c r t s><f>formula</f><v>…</v>|<is><t>…</t></is></c>` →
/// typed cells, plus the sheet's `<mergeCells>` ranges and the unresolved
/// `<hyperlinks>` as `(row, col, r:id)` (the caller resolves each `r:id` via the
/// worksheet rels).
#[derive(Debug, Default)]
pub(super) struct ParsedSheet {
    pub(super) cells: Vec<CellEntry>,
    pub(super) cell_styles: Vec<CellStyle>,
    pub(super) direct_cell_formats: BTreeMap<(u32, u16), CellStyleOverlay>,
    pub(super) direct_cell_overlay_table: Vec<CellStyleOverlay>,
    pub(super) lazy_col_spans: Option<Box<LazyColSpans>>,
    pub(super) lazy_row_styles: Option<Box<LazyRowStyles>>,
    pub(super) rich: BTreeMap<(u32, u16), Vec<crate::TextRun>>,
    pub(super) merges: Vec<(u32, u16, u32, u16)>,
    pub(super) hyperlink_refs: Vec<(u32, u16, String)>,
    pub(super) freeze: Option<(u32, u16)>,
    pub(super) autofilter: Option<(u32, u16, u32, u16)>,
    pub(super) data_validations: Vec<DataValidation>,
    pub(super) cond_formats: Vec<CondFormat>,
    pub(super) cond_format_metadata: Vec<ConditionalFormatMetadata>,
    pub(super) page_setup: Option<PageSetup>,
    pub(super) print_metadata: PrintMetadata,
    pub(super) sparklines: Vec<Sparkline>,
    pub(super) tab_color: Option<Color>,
    pub(super) print_gridlines: bool,
    pub(super) print_headings: bool,
    pub(super) row_outline: BTreeMap<u32, u8>,
    pub(super) col_outline: BTreeMap<u16, u8>,
    pub(super) col_widths: BTreeMap<u16, f32>,
    pub(super) row_heights: BTreeMap<u32, f32>,
    pub(super) automatic_row_height_candidates: BTreeSet<u32>,
    pub(super) imported_column_axis_measures: BTreeMap<u16, ImportedAxisMeasure>,
    pub(super) imported_row_axis_measures: BTreeMap<u32, ImportedAxisMeasure>,
    pub(super) col_formats: BTreeMap<u16, CellStyle>,
    pub(super) row_formats: BTreeMap<u32, CellStyle>,
    pub(super) hidden_cols: BTreeSet<u16>,
    pub(super) hidden_rows: BTreeSet<u32>,
    pub(super) default_rows_hidden: bool,
    pub(super) explicit_visible_rows: BTreeSet<u32>,
    pub(super) default_row_height: Option<f32>,
    pub(super) automatic_default_row_height_candidate: bool,
    pub(super) default_col_width: Option<f32>,
    pub(super) imported_default_row_axis_measure: Option<ImportedAxisMeasure>,
    pub(super) imported_default_column_axis_measure: Option<ImportedAxisMeasure>,
    pub(super) base_col_width: Option<f32>,
    pub(super) defaulted_base_col_width: bool,
    pub(super) collapsed_rows: BTreeSet<u32>,
    pub(super) outline_summary_below: Option<bool>,
    pub(super) outline_summary_right: Option<bool>,
    pub(super) protect: bool,
    pub(super) protect_options: Option<ProtectionOptions>,
    pub(super) hide_gridlines: bool,
    pub(super) zoom: Option<u16>,
    pub(super) show_headers: Option<bool>,
    pub(super) right_to_left: bool,
    pub(super) tab_selected: bool,
    pub(super) style_limit_losses: u32,
}

fn scaled_ratio_u32(numerator: u64, denominator: u64, scale: u32) -> Option<u32> {
    let scaled = u128::from(numerator).checked_mul(u128::from(scale))?;
    (scaled % u128::from(denominator) == 0)
        .then(|| u32::try_from(scaled / u128::from(denominator)).ok())
        .flatten()
}

fn parse_point_axis_measure(value: &str) -> Option<ImportedAxisMeasure> {
    let (numerator, denominator) = parse_decimal_ratio_u64(value)?;
    if numerator == 0 {
        return None;
    }
    Some(
        scaled_ratio_u32(numerator, denominator, 20)
            .map(ImportedAxisMeasure::Twips)
            .unwrap_or(ImportedAxisMeasure::PointRatio(numerator, denominator)),
    )
}

fn parse_character_axis_measure(value: &str) -> Option<ImportedAxisMeasure> {
    let (numerator, denominator) = parse_decimal_ratio_u64(value)?;
    if numerator == 0 {
        return None;
    }
    Some(ImportedAxisMeasure::CharacterWidthRatio(
        numerator,
        denominator,
    ))
}

#[derive(Clone, Copy, Debug)]
enum HeaderFooterField {
    Header,
    Footer,
}

#[derive(Clone, Copy, Debug)]
struct HeaderFooterCapture {
    kind: HeaderFooterKind,
    legacy: Option<HeaderFooterField>,
}

#[derive(Clone, Copy, Debug)]
enum PageBreakAxis {
    Row,
    Column,
}

#[cfg(test)]
pub(super) fn parse_sheet(
    xml: &str,
    shared: &[SharedString],
    styles: &Styles,
    theme: &ThemeColors,
    date1904: bool,
    budget: &mut usize,
) -> ParsedSheet {
    let mut wb_budget = crate::limits::WorkbookBudget::new();
    wb_budget.text_remaining = *budget;
    let mut parsed = parse_sheet_bounded(xml, shared, styles, theme, date1904, &mut wb_budget);
    if let Some(spans) = parsed.lazy_col_spans.take() {
        for span in spans.spans {
            if let Some(width) = span.width {
                for col in span.first..=span.last {
                    parsed.col_widths.insert(col, width);
                    match span.axis_measure {
                        Some(measure) => {
                            parsed.imported_column_axis_measures.insert(col, measure);
                        }
                        None => {
                            parsed.imported_column_axis_measures.remove(&col);
                        }
                    }
                }
            }
            if span.hidden {
                for col in span.first..=span.last {
                    parsed.hidden_cols.insert(col);
                }
            }
            if let Some(style) = span
                .style_idx
                .and_then(|idx| spans.styles.get(idx as usize))
            {
                for col in span.first..=span.last {
                    parsed.col_formats.insert(col, style.clone());
                }
            }
            if let Some(level) = span.outline_level {
                for col in span.first..=span.last {
                    parsed.col_outline.insert(col, level);
                }
            }
        }
    }
    if let Some(lazy_rows) = parsed.lazy_row_styles.take() {
        for (row, idx) in lazy_rows.entries {
            if let Some(style) = lazy_rows.styles.get(idx as usize) {
                parsed.row_formats.insert(row, style.clone());
            }
        }
    }
    *budget = wb_budget.text_remaining;
    parsed
}

/// Enforce the per-worksheet XML general-reference expansion cap while
/// streaming.
///
/// `remaining` bounds entity-decoding work in `Event::GeneralRef` events and
/// parsed `<row>` / `<c>` attributes. Unparsed element tags, comments, and
/// CDATA sections are skipped linearly by `quick-xml` without entity expansion
/// and remain bounded by the ZIP inflate budget (`MAX_WORKBOOK_INFLATED_BYTES`).
#[inline]
pub(crate) fn consume_general_refs(remaining: &mut usize, count: usize) -> bool {
    if count > *remaining {
        *remaining = 0;
        false
    } else {
        *remaining -= count;
        true
    }
}

/// Decode a `<row>` / `<c>` attribute in a single byte scan when it contains
/// no XML entity references or normalization whitespace; otherwise charge any
/// `&` reference markers against `remaining_refs` before decoding.
#[inline]
pub(crate) fn decode_attr_bounded<'a>(
    attribute: &'a quick_xml::events::attributes::Attribute<'a>,
    remaining_refs: &mut usize,
) -> std::result::Result<Option<std::borrow::Cow<'a, str>>, ()> {
    let raw = attribute.value.as_ref();
    let bytes = raw.as_bytes();
    if !bytes
        .iter()
        .any(|&b| matches!(b, b'&' | b'\t' | b'\r' | b'\n'))
    {
        return Ok(Some(std::borrow::Cow::Borrowed(raw)));
    }
    if bytes.contains(&b'&') {
        let count = bytes.iter().filter(|&&b| b == b'&').count();
        if !consume_general_refs(remaining_refs, count) {
            return Err(());
        }
    }
    Ok(crate::xmlattr::decode(attribute).map(std::borrow::Cow::Owned))
}

/// Fast ASCII parser for `<f t="shared" si="N"/>` (ECMA-376 §18.3.1.40),
/// falling back to `quick-xml` attribute decoding for all other attribute forms.
#[inline]
fn parse_f_attrs_fast(raw_attrs: &str) -> Option<(Option<u32>, Option<SheetRange>)> {
    let trimmed = raw_attrs.trim_ascii();
    if trimmed.is_empty() {
        return Some((None, None));
    }
    let rest = trimmed.strip_prefix("t=\"shared\"")?;
    if !rest.starts_with(' ') {
        return None;
    }
    let rest = rest.trim_ascii_start();
    let si_rest = rest.strip_prefix("si=\"")?;
    let end = si_rest.find('"')?;
    let after = &si_rest[end + 1..];
    if !after.is_empty() {
        return None;
    }
    let si_val = &si_rest[..end];
    if si_val.is_empty() || !si_val.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let si = si_val.parse::<u32>().ok()?;
    Some((Some(si), None))
}

/// Single-pass zero-allocation attribute parser for `<f ...>` elements
/// (ECMA-376 §18.3.1.40), preserving first-attribute-wins semantics.
fn parse_f_attrs(e: &quick_xml::events::BytesStart<'_>) -> (Option<u32>, Option<SheetRange>) {
    if let Some(fast) = parse_f_attrs_fast(e.attributes_raw()) {
        return fast;
    }
    let mut kind_seen = false;
    let mut is_shared = false;
    let mut is_array = false;
    let mut si_seen = false;
    let mut si_val: Option<u32> = None;
    let mut ref_seen = false;
    let mut ref_val: Option<SheetRange> = None;
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for attribute in attrs.flatten() {
        let key = local(attribute.key.as_ref());
        match key {
            b"t" if !kind_seen => {
                if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                    kind_seen = true;
                    is_shared = val.as_ref() == "shared";
                    is_array = val.as_ref() == "array";
                }
            }
            b"si" if !si_seen => {
                if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                    si_seen = true;
                    si_val = val.parse::<u32>().ok();
                }
            }
            b"ref" if !ref_seen => {
                if let Some(val) = crate::xmlattr::decode_cow(&attribute) {
                    ref_seen = true;
                    ref_val = parse_range(&val);
                }
            }
            _ => {}
        }
    }
    (
        if is_shared { si_val } else { None },
        if is_array { ref_val } else { None },
    )
}

/// Fast single-pass ASCII attribute parser for `<c ...>` elements
/// (ECMA-376 §18.3.1.4). Handles ordinary `key="value"` attributes without
/// entity references, namespace prefixes, single quotes, or control whitespace,
/// preserving first-attribute-wins semantics. Returns `None` on any syntax
/// outside that subset so the caller falls back to `quick-xml`'s full
/// attribute decoder.
pub(crate) struct FastCellAttrs {
    pub(crate) ref_pos: Option<Option<(u32, u16)>>,
    pub(crate) ctype: CellType,
    pub(crate) style_idx: usize,
}

#[inline]
pub(crate) fn parse_c_attrs_fast(raw_attrs: &str) -> Option<FastCellAttrs> {
    let bytes = raw_attrs.as_bytes();
    let mut i = 0;
    let mut r_seen = false;
    let mut ref_pos = None;
    let mut t_seen = false;
    let mut ctype = CellType::Number;
    let mut s_seen = false;
    let mut style_idx = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            if matches!(bytes[i], b' ' | b'"' | b'\'' | b':' | b'\t' | b'\r' | b'\n') {
                return None;
            }
            i += 1;
        }
        let key = &bytes[key_start..i];
        if key.is_empty() || i + 1 >= bytes.len() || bytes[i + 1] != b'"' {
            return None;
        }
        i += 2; // skip `="`
        let val_start = i;
        while i < bytes.len() && bytes[i] != b'"' {
            if matches!(bytes[i], b'&' | b'\t' | b'\r' | b'\n') {
                return None;
            }
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let val = &raw_attrs[val_start..i];
        i += 1; // skip closing `"`
        if i < bytes.len() && bytes[i] != b' ' {
            return None;
        }
        match key {
            b"r" if !r_seen => {
                r_seen = true;
                ref_pos = Some(parse_ref(val));
            }
            b"t" if !t_seen => {
                t_seen = true;
                ctype = CellType::from_attr(val);
            }
            b"s" if !s_seen => {
                s_seen = true;
                style_idx = val.parse().unwrap_or(0);
            }
            _ => {}
        }
    }
    Some(FastCellAttrs {
        ref_pos,
        ctype,
        style_idx,
    })
}

/// Intern one accepted valued cell's XF style into the sheet's style table,
/// charging each newly retained sheet-local `CellStyle` copy against the
/// workbook metadata/text budget so repeated sheets cannot bypass the 256 MiB
/// retained-memory cap without starving the separate 64 MiB direct-format
/// overlay budget.
fn intern_xlsx_cell_style(
    style_idx: usize,
    styles: &Styles,
    cell_styles: &mut Vec<CellStyle>,
    style_remap: &mut Vec<Option<Option<u32>>>,
    wb_budget: &mut crate::limits::WorkbookBudget,
    style_limit_losses: &mut u32,
) -> Option<u32> {
    let style = styles.cell_style(style_idx)?;
    if style_idx >= style_remap.len() {
        style_remap.resize(style_idx + 1, None);
    }
    if let Some(mapped) = style_remap[style_idx] {
        if mapped.is_none() {
            *style_limit_losses = style_limit_losses.saturating_add(1);
        }
        return mapped;
    }
    let cost = crate::limits::retained_style_cost(style);
    let mapped = if wb_budget.charge_metadata(cost) {
        u32::try_from(cell_styles.len()).ok().inspect(|_| {
            cell_styles.push(style.clone());
        })
    } else {
        *style_limit_losses = style_limit_losses.saturating_add(1);
        None
    };
    style_remap[style_idx] = Some(mapped);
    mapped
}

/// Intern one accepted valued cell's direct-format overlay into the sheet's
/// overlay table, avoiding per-cell `CellStyleOverlay` clones and `BTreeMap`
/// allocations while keeping the workbook style budget bounded.
fn intern_xlsx_cell_overlay(
    style_idx: usize,
    styles: &Styles,
    overlay_table: &mut Vec<CellStyleOverlay>,
    overlay_remap: &mut Vec<Option<Option<u32>>>,
    wb_budget: &mut crate::limits::WorkbookBudget,
    style_limit_losses: &mut u32,
) -> Option<u32> {
    if style_idx == 0 {
        return None;
    }
    let overlay = styles.cell_style_overlay(style_idx)?;
    if style_idx >= overlay_remap.len() {
        overlay_remap.resize(style_idx + 1, None);
    }
    if let Some(mapped) = overlay_remap[style_idx] {
        if mapped.is_none() {
            *style_limit_losses = style_limit_losses.saturating_add(1);
        }
        return mapped;
    }
    let cost = crate::limits::retained_style_cost(&overlay.style);
    let mapped = if wb_budget.charge_style(cost) {
        u32::try_from(overlay_table.len()).ok().inspect(|_| {
            overlay_table.push(overlay.clone());
        })
    } else {
        *style_limit_losses = style_limit_losses.saturating_add(1);
        None
    };
    overlay_remap[style_idx] = Some(mapped);
    mapped
}

pub(super) fn parse_sheet_bounded(
    xml: &str,
    shared: &[SharedString],
    styles: &Styles,
    theme: &ThemeColors,
    date1904: bool,
    wb_budget: &mut crate::limits::WorkbookBudget,
) -> ParsedSheet {
    let mut r = Reader::from_str(xml);
    let mut parsed = ParsedSheet::default();
    let shared_has_rich = shared.iter().any(|s| !s.runs.is_empty());
    let mut style_remap: Vec<Option<Option<u32>>> = Vec::new();
    let mut overlay_remap: Vec<Option<Option<u32>>> = Vec::new();
    let mut row_style_remap: Vec<Option<u32>> = Vec::new();
    let mut col_style_remap: Vec<Option<u32>> = Vec::new();
    let mut last_ht_raw = String::new();
    let mut last_ht_parsed: Option<(f32, Option<ImportedAxisMeasure>)> = None;
    let mut last_col_width_raw = String::new();
    let mut last_col_width_parsed: (Option<f32>, Option<ImportedAxisMeasure>) = (None, None);
    let mut remaining_refs = crate::MAX_XML_GENERAL_REFS;
    // Deferred implicit-column state for empty `<c r="..."/>` elements so large
    // styled-blank worksheets skip parsing `r`/`s`/`t` unless a subsequent `<c>`
    // omits `r`.
    let mut deferred_empty_c: Option<quick_xml::events::BytesStart<'_>> = None;
    let mut deferred_empty_after: u32 = 0;
    // Current cell state.
    let mut rc: Option<(u32, u16)> = None;
    let mut ctype = CellType::Number;
    let mut style_idx = 0usize;
    let mut val_borrowed: Option<&str> = None;
    let mut value = String::new();
    let mut inline_value = String::new();
    let mut inline_text_element = String::new();
    let mut inline_text_seen = false;
    let mut inline_run: Option<crate::TextRun> = None;
    let mut inline_runs = Vec::<crate::TextRun>::new();
    let mut formula = String::new();
    // Shared-formula state: si → pre-compiled shiftable master template.
    let mut shared_masters: HashMap<u32, CompiledSharedXlsxFormula> = HashMap::new();
    // Array-formula state indexed by row so cells without formulas avoid O(N) scans.
    let mut array_formulas: Vec<(SheetRange, String)> = Vec::new();
    // Keys `0..=0x7FFF_FFFF` index 64x64 `(row >> 6, col >> 6)` tiles; keys
    // with the high bit set (`0x8000_0000 | col`) index tall column-spanning
    // ranges so both tiers share one `HashMap<u32, Vec<usize>>`.
    const COL_BUCKET_TAG: u32 = 0x8000_0000;
    const MAX_ARRAY_SEARCH_WORK_PER_SHEET: usize = 16_777_216;
    let mut array_blocks: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut array_block_entries = 0usize;
    let mut large_col_entries = 0usize;
    let mut huge_arrays: Vec<usize> = Vec::new();
    let mut array_search_work = MAX_ARRAY_SEARCH_WORK_PER_SHEET;
    let mut array_min_row = u32::MAX;
    let mut array_max_row = 0u32;
    let mut col_records_seen = 0usize;
    let mut col_expand_ops = 0usize;
    let mut f_si: Option<u32> = None;
    let mut f_array_ref: Option<SheetRange> = None;
    let mut in_v = false;
    let mut in_f = false;
    let mut in_is_t = false;
    let mut in_rph = false; // East Asian phonetic (ruby) guide — excluded from value
    let mut current_dv: Option<DataValidation> = None;
    let mut current_dv_extra_ranges: Vec<SheetRange> = Vec::new();
    let mut in_dv_formula1 = false;
    let mut in_dv_formula2 = false;
    let empty_cf_ranges: Rc<[SheetRange]> = Rc::from([]);
    let mut current_cf_ranges: Rc<[SheetRange]> = Rc::clone(&empty_cf_ranges);
    let mut current_cf: Option<PendingCfRule> = None;
    let mut in_cf_formula = false;
    let mut header_footer_capture: Option<HeaderFooterCapture> = None;
    let mut page_break_axis: Option<PageBreakAxis> = None;
    let mut current_sparkline_kind = SparklineKind::Line;
    let mut current_sparkline_range = String::new();
    let mut current_sparkline_location = String::new();
    let mut in_sparkline = false;
    let mut in_sparkline_formula = false;
    let mut in_sparkline_sqref = false;
    // Implicit position tracking: the `r` attribute on `<row>`/`<c>` is optional
    // in [ISO/IEC 29500]; when omitted, position is implicit (cells fill
    // left-to-right, rows top-to-bottom). Some writers (LibreOffice, EPPlus, …)
    // omit it. Without this, every `r`-less cell would be dropped.
    let mut cur_row: Option<u32> = Some(0);
    let mut cur_col: Option<u16> = Some(0);
    let mut row_started = false;
    let mut selected_sheet_view_rank = 0u8;
    let mut in_selected_sheet_view = false;
    loop {
        match r.read_event() {
            // Fast path for self-closing empty `<c .../>` elements (no value,
            // no formula, no End event): enforce general-ref budget when `&`
            // appears and defer `cur_col` parsing unless a later `<c>` omits `r`.
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"c" => {
                (in_v, in_f, in_is_t, in_rph) = (false, false, false, false);
                let has_amp = e.as_ref().as_bytes().contains(&b'&');
                let starts_with_r = !has_amp && {
                    let raw_attrs = e.attributes_raw().trim_ascii_start();
                    raw_attrs.starts_with("r=\"") || raw_attrs.starts_with("r='")
                };
                if starts_with_r {
                    deferred_empty_c = Some(e);
                    deferred_empty_after = 0;
                } else {
                    let mut ref_pos: Option<Option<(u32, u16)>> = None;
                    let mut attrs = e.attributes();
                    attrs.with_checks(false);
                    for attribute in attrs.flatten() {
                        let is_r = local(attribute.key.as_ref()) == b"r";
                        if has_amp || (is_r && ref_pos.is_none()) {
                            let decoded = match decode_attr_bounded(&attribute, &mut remaining_refs)
                            {
                                Ok(val) => val,
                                Err(()) => {
                                    wb_budget.text_remaining = 0;
                                    return ParsedSheet::default();
                                }
                            };
                            if is_r && ref_pos.is_none() {
                                if let Some(val) = decoded {
                                    ref_pos = Some(parse_ref(&val));
                                    if !has_amp {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    match ref_pos {
                        Some(Some((_, col))) => {
                            deferred_empty_c = None;
                            deferred_empty_after = 0;
                            cur_col = col
                                .checked_add(1)
                                .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                        }
                        Some(None) => {
                            deferred_empty_c = None;
                            deferred_empty_after = 0;
                            cur_col = None;
                        }
                        None => {
                            if deferred_empty_c.is_some() {
                                deferred_empty_after = deferred_empty_after.saturating_add(1);
                            } else {
                                cur_col = cur_col
                                    .and_then(|c| c.checked_add(1))
                                    .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                            }
                        }
                    }
                }
                rc = None;
            }
            // A self-closing `<f/>` (a shared-formula follower has no formula text)
            // must NOT open formula-text capture: otherwise pretty-printing
            // whitespace between `<f/>` and `<v>` is captured as the formula and the
            // follower is mis-registered as a master. Capture only formula metadata.
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"f" => {
                (f_si, f_array_ref) = parse_f_attrs(&e);
                in_f = false;
            }
            Ok(Event::Empty(e))
                if matches!(
                    local(e.name().as_ref()),
                    b"dataValidation" | b"formula1" | b"formula2"
                ) => {}
            Ok(Event::Empty(e)) if header_footer_field(local(e.name().as_ref())).is_some() => {
                if let Some((kind, field, preferred)) =
                    header_footer_field(local(e.name().as_ref()))
                {
                    begin_header_footer_capture(&mut parsed, kind, field, preferred);
                }
            }
            Ok(Event::Empty(e))
                if matches!(local(e.name().as_ref()), b"rowBreaks" | b"colBreaks") =>
            {
                parsed.print_metadata.mark_source();
                page_break_axis = None;
            }
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"conditionalFormatting" => {
                push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                current_cf_ranges = Rc::clone(&empty_cf_ranges);
            }
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"cfRule" => {
                push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                if !current_cf_ranges.is_empty()
                    && wb_budget.cond_formats < crate::limits::MAX_WORKBOOK_COND_FORMATS
                {
                    let current = parse_conditional_rule(&e, &current_cf_ranges, styles);
                    push_current_conditional_format(&mut parsed, current, wb_budget);
                }
            }
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match local(e.name().as_ref()) {
                b"row" => {
                    // Single-pass zero-allocation extraction of `<row>` attributes
                    // (ECMA-376 §18.3.1.73), preserving first-attribute-wins order.
                    let mut r_seen = false;
                    let mut r_val: Option<Option<u32>> = None;
                    let mut outline_seen = false;
                    let mut outline_level: Option<u8> = None;
                    let mut collapsed_seen = false;
                    let mut row_collapsed = false;
                    let mut ht_seen = false;
                    let mut row_height: Option<(f32, Option<ImportedAxisMeasure>)> = None;
                    let mut custom_ht_seen = false;
                    let mut custom_height = false;
                    let mut hidden_seen = false;
                    let mut row_hidden = false;
                    let mut style_seen = false;
                    let mut row_style_idx: Option<usize> = None;
                    let mut attrs = e.attributes();
                    attrs.with_checks(false);
                    for attribute in attrs.flatten() {
                        let key = local(attribute.key.as_ref());
                        let decoded = match decode_attr_bounded(&attribute, &mut remaining_refs) {
                            Ok(val) => val,
                            Err(()) => {
                                wb_budget.text_remaining = 0;
                                return ParsedSheet::default();
                            }
                        };
                        match key {
                            b"r" if !r_seen => {
                                if let Some(val) = decoded {
                                    r_seen = true;
                                    r_val = Some(
                                        val.parse::<u32>()
                                            .ok()
                                            .and_then(|row| row.checked_sub(1))
                                            .filter(|row| *row <= MAX_XLSX_ROW_INDEX),
                                    );
                                }
                            }
                            b"outlineLevel" if !outline_seen => {
                                if let Some(val) = decoded {
                                    outline_seen = true;
                                    outline_level = val
                                        .parse::<u8>()
                                        .ok()
                                        .filter(|level| (1..=7).contains(level));
                                }
                            }
                            b"collapsed" if !collapsed_seen => {
                                if let Some(val) = decoded {
                                    collapsed_seen = true;
                                    row_collapsed = attr_true(&val);
                                }
                            }
                            b"ht" if !ht_seen => {
                                if let Some(val) = decoded {
                                    ht_seen = true;
                                    if !last_ht_raw.is_empty() && val.as_ref() == last_ht_raw {
                                        row_height = last_ht_parsed;
                                    } else {
                                        let exact_measure = parse_point_axis_measure(&val);
                                        let parsed_ht = val
                                            .trim()
                                            .parse::<f32>()
                                            .ok()
                                            .filter(|h| h.is_finite() && *h > 0.0)
                                            .map(|height| (height, exact_measure));
                                        last_ht_raw.clear();
                                        last_ht_raw.push_str(&val);
                                        last_ht_parsed = parsed_ht;
                                        row_height = parsed_ht;
                                    }
                                }
                            }
                            b"customHeight" if !custom_ht_seen => {
                                if let Some(val) = decoded {
                                    custom_ht_seen = true;
                                    custom_height = attr_true(&val);
                                }
                            }
                            b"hidden" if !hidden_seen => {
                                if let Some(val) = decoded {
                                    hidden_seen = true;
                                    row_hidden = attr_true(&val);
                                }
                            }
                            b"s" if !style_seen => {
                                if let Some(val) = decoded {
                                    style_seen = true;
                                    row_style_idx = val.parse::<usize>().ok();
                                }
                            }
                            _ => {}
                        }
                    }
                    cur_row = match r_val {
                        Some(parsed_row) => parsed_row,
                        None if row_started => cur_row
                            .and_then(|row| row.checked_add(1))
                            .filter(|row| *row <= MAX_XLSX_ROW_INDEX),
                        None => Some(0),
                    };
                    row_started = true;
                    cur_col = Some(0);
                    deferred_empty_c = None;
                    deferred_empty_after = 0;
                    if let Some(cur_row) = cur_row {
                        if let Some(level) = outline_level {
                            parsed.row_outline.insert(cur_row, level);
                        }
                        if row_collapsed {
                            parsed.collapsed_rows.insert(cur_row);
                        }
                        if let Some((height, exact_measure)) = row_height {
                            parsed.row_heights.insert(cur_row, height);
                            if let Some(measure) = exact_measure {
                                parsed.imported_row_axis_measures.insert(cur_row, measure);
                            } else if !parsed.imported_row_axis_measures.is_empty() {
                                parsed.imported_row_axis_measures.remove(&cur_row);
                            }
                            if custom_height {
                                if !parsed.automatic_row_height_candidates.is_empty() {
                                    parsed.automatic_row_height_candidates.remove(&cur_row);
                                }
                            } else {
                                parsed.automatic_row_height_candidates.insert(cur_row);
                            }
                        }
                        if row_hidden {
                            parsed.hidden_rows.insert(cur_row);
                            if parsed.default_rows_hidden {
                                parsed.explicit_visible_rows.remove(&cur_row);
                            }
                        } else {
                            if !parsed.hidden_rows.is_empty() {
                                parsed.hidden_rows.remove(&cur_row);
                            }
                            if parsed.default_rows_hidden {
                                parsed.explicit_visible_rows.insert(cur_row);
                            }
                        }
                        if let Some(index) = row_style_idx {
                            if let Some(style) = styles.cell_style(index) {
                                let cost = crate::limits::retained_style_cost(style);
                                if wb_budget.charge_style(cost) {
                                    let lazy = parsed
                                        .lazy_row_styles
                                        .get_or_insert_with(|| Box::new(LazyRowStyles::default()));
                                    if index >= row_style_remap.len() {
                                        row_style_remap.resize(index + 1, None);
                                    }
                                    let interned = match row_style_remap[index] {
                                        Some(slot) => Some(slot),
                                        None => {
                                            u32::try_from(lazy.styles.len()).ok().inspect(|&slot| {
                                                lazy.styles.push(style.clone());
                                                row_style_remap[index] = Some(slot);
                                            })
                                        }
                                    };
                                    if let Some(slot) = interned {
                                        lazy.entries.push((cur_row, slot));
                                    }
                                } else {
                                    parsed.style_limit_losses =
                                        parsed.style_limit_losses.saturating_add(1);
                                }
                            }
                        }
                    }
                }
                b"sheetFormatPr" => {
                    let default_row_height = attr(&e, b"defaultRowHeight");
                    parsed.default_row_height = default_row_height
                        .as_deref()
                        .and_then(|source| source.trim().parse::<f32>().ok())
                        .filter(|height| height.is_finite() && *height > 0.0);
                    parsed.automatic_default_row_height_candidate =
                        parsed.default_row_height.is_some()
                            && !attr(&e, b"customHeight").as_deref().is_some_and(attr_true);
                    // Preserve the compatibility float independently of exact
                    // source geometry. Valid xsd:double lexical values can
                    // exceed the bounded rational provenance representation.
                    parsed.imported_default_row_axis_measure = parsed
                        .default_row_height
                        .and(default_row_height.as_deref())
                        .and_then(parse_point_axis_measure);
                    let default_col_width = attr(&e, b"defaultColWidth");
                    parsed.default_col_width = default_col_width
                        .as_deref()
                        .and_then(|s| s.trim().parse::<f32>().ok())
                        .filter(|width| width.is_finite() && *width > 0.0);
                    // ECMA-376 defaults baseColWidth to 8 when the element is
                    // present. Keep that import branch separate from the
                    // 8.5-character constructor default used when the entire
                    // element is absent, without changing the compatibility
                    // character-width projection.
                    let base_col_width = attr(&e, b"baseColWidth");
                    parsed.defaulted_base_col_width = base_col_width
                        .as_deref()
                        .is_none_or(|value| value.parse::<i32>().is_err());
                    parsed.base_col_width = match base_col_width {
                        Some(value) => value
                            .parse::<i32>()
                            .ok()
                            .filter(|width| *width > 0)
                            .map(|width| width as f32),
                        None => None,
                    };
                    parsed.imported_default_column_axis_measure =
                        if parsed.default_col_width.is_some() {
                            default_col_width
                                .as_deref()
                                .and_then(parse_character_axis_measure)
                        } else {
                            parsed.base_col_width.and_then(|characters| {
                                let characters = characters as u32;
                                characters
                                    .checked_mul(256)
                                    .map(ImportedAxisMeasure::CharacterBaseWidth256)
                            })
                        };
                    parsed.default_rows_hidden = attr(&e, b"zeroHeight")
                        .as_deref()
                        .and_then(parse_bool_attr)
                        .unwrap_or(false);
                }
                b"outlinePr" => {
                    if let Some(value) = attr(&e, b"summaryBelow")
                        .as_deref()
                        .and_then(parse_bool_attr)
                    {
                        parsed.outline_summary_below = Some(value);
                    }
                    if let Some(value) = attr(&e, b"summaryRight")
                        .as_deref()
                        .and_then(parse_bool_attr)
                    {
                        parsed.outline_summary_right = Some(value);
                    }
                }
                b"pageSetUpPr" => {
                    // ECMA-376 §18.3.1.65 makes this the mode switch; Annex A.2
                    // defaults a missing fitToPage attribute to false.
                    let fit_to_page = print_bool_attr(&e, b"fitToPage", &mut parsed.print_metadata);
                    parsed.print_metadata.set_fit_to_page(fit_to_page);
                }
                b"col" => {
                    if col_records_seen >= crate::limits::MAX_COL_RECORDS_PER_SHEET
                        || col_expand_ops >= crate::limits::MAX_COL_EXPAND_OPS_PER_SHEET
                    {
                        continue;
                    }
                    col_records_seen += 1;
                    // Single-pass zero-allocation extraction of `<col>` attributes
                    // (ECMA-376 §18.3.1.13), preserving first-attribute-wins order.
                    let mut min_seen = false;
                    let mut first: u32 = 1;
                    let mut max_seen = false;
                    let mut last_opt: Option<u32> = None;
                    let mut outline_seen = false;
                    let mut outline_level: Option<u8> = None;
                    let mut width_seen = false;
                    let mut width: Option<f32> = None;
                    let mut width_measure: Option<ImportedAxisMeasure> = None;
                    let mut hidden_seen = false;
                    let mut hidden = false;
                    let mut style_seen = false;
                    let mut style_index: Option<usize> = None;
                    let mut attrs = e.attributes();
                    attrs.with_checks(false);
                    for attribute in attrs.flatten() {
                        let key = local(attribute.key.as_ref());
                        let decoded = match decode_attr_bounded(&attribute, &mut remaining_refs) {
                            Ok(val) => val,
                            Err(()) => {
                                wb_budget.text_remaining = 0;
                                return ParsedSheet::default();
                            }
                        };
                        match key {
                            b"min" if !min_seen => {
                                if let Some(val) = decoded {
                                    min_seen = true;
                                    first = val.parse::<u32>().unwrap_or(1).max(1);
                                }
                            }
                            b"max" if !max_seen => {
                                if let Some(val) = decoded {
                                    max_seen = true;
                                    last_opt = val.parse::<u32>().ok();
                                }
                            }
                            b"outlineLevel" if !outline_seen => {
                                if let Some(val) = decoded {
                                    outline_seen = true;
                                    outline_level = val
                                        .parse::<u8>()
                                        .ok()
                                        .filter(|level| (1..=7).contains(level));
                                }
                            }
                            b"width" if !width_seen => {
                                if let Some(val) = decoded {
                                    width_seen = true;
                                    if !last_col_width_raw.is_empty()
                                        && val.as_ref() == last_col_width_raw
                                    {
                                        (width, width_measure) = last_col_width_parsed;
                                    } else {
                                        width = val.trim().parse::<f32>().ok();
                                        width_measure = parse_character_axis_measure(&val);
                                        last_col_width_raw.clear();
                                        last_col_width_raw.push_str(&val);
                                        last_col_width_parsed = (width, width_measure);
                                    }
                                }
                            }
                            b"hidden" if !hidden_seen => {
                                if let Some(val) = decoded {
                                    hidden_seen = true;
                                    hidden = attr_true(&val);
                                }
                            }
                            b"style" if !style_seen => {
                                if let Some(val) = decoded {
                                    style_seen = true;
                                    style_index = val.parse::<usize>().ok();
                                }
                            }
                            _ => {}
                        }
                    }
                    let last = last_opt.unwrap_or(first).min(16_384);
                    if first <= last {
                        let style = style_index.and_then(|index| styles.cell_style(index));
                        let remaining_ops =
                            crate::limits::MAX_COL_EXPAND_OPS_PER_SHEET - col_expand_ops;
                        let span_len = ((last - first + 1) as usize).min(remaining_ops);
                        if span_len > 0 {
                            col_expand_ops += span_len;
                            let first_u16 = (first - 1) as u16;
                            let last_u16 = (first - 1 + span_len as u32 - 1) as u16;
                            let lazy = parsed
                                .lazy_col_spans
                                .get_or_insert_with(|| Box::new(LazyColSpans::default()));
                            if let (Some(idx), Some(style)) = (style_index, style) {
                                let cost = crate::limits::retained_style_cost(style);
                                let affordable = wb_budget
                                    .style_remaining
                                    .checked_div(cost)
                                    .map_or(span_len, |n| n.min(span_len));
                                let interned_style = if affordable > 0 {
                                    wb_budget.style_remaining -= affordable.saturating_mul(cost);
                                    if idx >= col_style_remap.len() {
                                        col_style_remap.resize(idx + 1, None);
                                    }
                                    match col_style_remap[idx] {
                                        Some(slot) => Some(slot),
                                        None => {
                                            u32::try_from(lazy.styles.len()).ok().inspect(|&slot| {
                                                lazy.styles.push(style.clone());
                                                col_style_remap[idx] = Some(slot);
                                            })
                                        }
                                    }
                                } else {
                                    None
                                };
                                if affordable < span_len {
                                    wb_budget.style_remaining = 0;
                                    parsed.style_limit_losses = parsed
                                        .style_limit_losses
                                        .saturating_add((span_len - affordable) as u32);
                                }
                                if affordable > 0 {
                                    let styled_last = (first - 1 + affordable as u32 - 1) as u16;
                                    lazy.spans.push(ColSpanRecord {
                                        first: first_u16,
                                        last: styled_last,
                                        width,
                                        axis_measure: width_measure,
                                        style_idx: interned_style,
                                        hidden,
                                        outline_level,
                                    });
                                }
                                if affordable < span_len {
                                    let unstyled_first = (first - 1 + affordable as u32) as u16;
                                    lazy.spans.push(ColSpanRecord {
                                        first: unstyled_first,
                                        last: last_u16,
                                        width,
                                        axis_measure: width_measure,
                                        style_idx: None,
                                        hidden,
                                        outline_level,
                                    });
                                }
                            } else {
                                lazy.spans.push(ColSpanRecord {
                                    first: first_u16,
                                    last: last_u16,
                                    width,
                                    axis_measure: width_measure,
                                    style_idx: None,
                                    hidden,
                                    outline_level,
                                });
                            }
                        }
                    }
                }
                b"sheetProtection" => {
                    if let Some(options) = parse_sheet_protection(&e) {
                        parsed.protect = true;
                        parsed.protect_options = options;
                    }
                }
                b"sheetView" => {
                    if attr(&e, b"tabSelected").as_deref().is_some_and(attr_true) {
                        parsed.tab_selected = true;
                    }
                    let rank = sheet_view_rank(&e);
                    in_selected_sheet_view = rank > selected_sheet_view_rank;
                    if in_selected_sheet_view {
                        selected_sheet_view_rank = rank;
                        clear_sheet_view_metadata(&mut parsed);
                        if attr(&e, b"showGridLines")
                            .as_deref()
                            .is_some_and(attr_false)
                        {
                            parsed.hide_gridlines = true;
                        }
                        if let Some(show_headers) = attr(&e, b"showRowColHeaders")
                            .as_deref()
                            .and_then(parse_bool_attr)
                        {
                            parsed.show_headers = Some(show_headers);
                        }
                        if attr(&e, b"rightToLeft").as_deref().is_some_and(attr_true) {
                            parsed.right_to_left = true;
                        }
                        if let Some(zoom) =
                            attr(&e, b"zoomScale").and_then(|s| s.parse::<u16>().ok())
                        {
                            parsed.zoom = Some(zoom);
                        }
                    }
                }
                b"pane"
                    if in_selected_sheet_view
                        && attr(&e, b"state")
                            .as_deref()
                            .is_some_and(|state| matches!(state, "frozen" | "frozenSplit")) =>
                {
                    let row = attr(&e, b"ySplit")
                        .as_deref()
                        .and_then(parse_split_u32)
                        .unwrap_or(0);
                    let col = attr(&e, b"xSplit")
                        .as_deref()
                        .and_then(parse_split_u16)
                        .unwrap_or(0);
                    if row > 0 || col > 0 {
                        parsed.freeze = Some((row, col));
                    }
                }
                b"tabColor" => {
                    parsed.tab_color = color_attr(&e, theme, &styles.indexed_colors);
                }
                b"c" => {
                    // Single-pass zero-allocation extraction of `<c r t s>`
                    // (ECMA-376 §18.3.1.4), preserving first-attribute-wins order.
                    let mut ref_pos: Option<Option<(u32, u16)>> = None;
                    if let Some(fast) = parse_c_attrs_fast(e.attributes_raw()) {
                        ref_pos = fast.ref_pos;
                        ctype = fast.ctype;
                        style_idx = fast.style_idx;
                    } else {
                        let mut r_seen = false;
                        let mut t_seen = false;
                        ctype = CellType::Number;
                        let mut s_seen = false;
                        style_idx = 0;
                        let mut attrs = e.attributes();
                        attrs.with_checks(false);
                        for attribute in attrs.flatten() {
                            let key = local(attribute.key.as_ref());
                            let decoded = match decode_attr_bounded(&attribute, &mut remaining_refs)
                            {
                                Ok(val) => val,
                                Err(()) => {
                                    wb_budget.text_remaining = 0;
                                    return ParsedSheet::default();
                                }
                            };
                            match key {
                                b"r" if !r_seen => {
                                    if let Some(val) = decoded {
                                        r_seen = true;
                                        ref_pos = Some(parse_ref(&val));
                                    }
                                }
                                b"t" if !t_seen => {
                                    if let Some(val) = decoded {
                                        t_seen = true;
                                        ctype = CellType::from_attr(&val);
                                    }
                                }
                                b"s" if !s_seen => {
                                    if let Some(val) = decoded {
                                        s_seen = true;
                                        style_idx = val.parse().unwrap_or(0);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    // Use the explicit `r` when present (and resync the implicit
                    // column to it); otherwise fall back to the running position,
                    // resolving any deferred empty `<c r="..."/>` elements first.
                    // A cell reference never repairs an invalid enclosing row:
                    // only a later valid `<row r>` may resynchronize row order.
                    if ref_pos.is_some() {
                        deferred_empty_c = None;
                        deferred_empty_after = 0;
                    } else if let Some(prev_e) = deferred_empty_c.take() {
                        let skip = 1u32.saturating_add(deferred_empty_after);
                        deferred_empty_after = 0;
                        let mut prev_ref_pos: Option<Option<(u32, u16)>> = None;
                        let mut prev_attrs = prev_e.attributes();
                        prev_attrs.with_checks(false);
                        for attribute in prev_attrs.flatten() {
                            if local(attribute.key.as_ref()) == b"r" {
                                if let Ok(Some(val)) =
                                    decode_attr_bounded(&attribute, &mut remaining_refs)
                                {
                                    prev_ref_pos = Some(parse_ref(&val));
                                    break;
                                }
                            }
                        }
                        cur_col = match prev_ref_pos {
                            Some(Some((_, col))) => u32::from(col)
                                .checked_add(skip)
                                .and_then(|c| u16::try_from(c).ok())
                                .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX),
                            Some(None) => None,
                            None => cur_col
                                .and_then(|col| u32::from(col).checked_add(skip))
                                .and_then(|c| u16::try_from(c).ok())
                                .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX),
                        };
                    }
                    rc = match (cur_row, ref_pos) {
                        (Some(_), Some(Some((row, col)))) => {
                            cur_col = col
                                .checked_add(1)
                                .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                            Some((row, col))
                        }
                        (Some(_), Some(None)) => {
                            cur_col = None;
                            None
                        }
                        (Some(row), None) => cur_col.map(|col| {
                            cur_col = col
                                .checked_add(1)
                                .filter(|column| *column <= MAX_XLSX_COLUMN_INDEX);
                            (row, col)
                        }),
                        (None, _) => None,
                    };
                    val_borrowed = None;
                    value.clear();
                    inline_value.clear();
                    inline_text_element.clear();
                    inline_text_seen = false;
                    inline_run = None;
                    inline_runs.clear();
                    formula.clear();
                    f_si = None;
                    f_array_ref = None;
                    // Reset text-capture flags so a stray one (e.g. a self-closing
                    // `<f/>` that never fires an End) cannot leak into this cell.
                    (in_v, in_f, in_is_t, in_rph) = (false, false, false, false);
                }
                // A `<v>` is a sibling of `<f>`, never inside it: entering `<v>`
                // clears `in_f` so a self-closing `<f/>` (shared-formula follower,
                // no End event) can't capture the value text as formula text.
                b"v" => (in_v, in_f) = (true, false),
                b"f" if in_sparkline => in_sparkline_formula = true,
                b"f" => {
                    in_f = true; // formula text (sibling of <v>)
                                 // A shared formula carries `t="shared" si="N"`; the master also
                                 // has the formula text + a `ref`, followers are empty `<f/>`.
                    (f_si, f_array_ref) = parse_f_attrs(&e);
                }
                b"rPh" => in_rph = true, // phonetic/ruby guide in an inline string
                b"r" if ctype == CellType::InlineString && rc.is_some() && !in_rph => {
                    inline_run = Some(crate::TextRun::default());
                }
                b"rFont" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.name = attr(&e, b"val")
                            .filter(|name| name.len() <= crate::limits::MAX_FONT_NAME_BYTES);
                    }
                }
                b"sz" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.size_pt = attr(&e, b"val")
                            .and_then(|value| value.parse::<f32>().ok())
                            .map(|value| value.round().clamp(1.0, f32::from(u16::MAX)) as u16);
                    }
                }
                b"color" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.color = color_attr(&e, theme, &styles.indexed_colors);
                    }
                }
                b"b" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.bold = true;
                    }
                }
                b"i" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.italic = true;
                    }
                }
                b"u" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.underline = true;
                    }
                }
                b"strike" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.strikethrough = true;
                    }
                }
                b"vertAlign" if inline_run.is_some() => {
                    if let Some(run) = inline_run.as_mut() {
                        run.font.script = match attr(&e, b"val").as_deref() {
                            Some("superscript") => FormatScript::Superscript,
                            Some("subscript") => FormatScript::Subscript,
                            _ => FormatScript::None,
                        };
                    }
                }
                b"t" => {
                    in_is_t = true; // inline-string text (within <is>)
                    inline_text_element.clear();
                    if !in_rph {
                        inline_text_seen = true;
                    }
                }
                // `<mergeCell ref="A1:C3"/>` — usually self-closing (Empty), but
                // accept Start too.
                b"mergeCell" => {
                    if let Some(rng) = attr(&e, b"ref").as_deref().and_then(parse_range) {
                        if wb_budget.try_push_merge(parsed.merges.len()) {
                            parsed.merges.push(rng);
                        }
                    }
                }
                b"autoFilter" => {
                    if let Some(rng) = attr(&e, b"ref").as_deref().and_then(parse_range) {
                        parsed.autofilter = Some(rng);
                    }
                }
                b"printOptions" => {
                    let gridlines = print_bool_attr(&e, b"gridLines", &mut parsed.print_metadata);
                    let headings = print_bool_attr(&e, b"headings", &mut parsed.print_metadata);
                    let horizontal =
                        print_bool_attr(&e, b"horizontalCentered", &mut parsed.print_metadata);
                    let vertical =
                        print_bool_attr(&e, b"verticalCentered", &mut parsed.print_metadata);
                    parsed.print_metadata.set_print_gridlines(gridlines);
                    parsed.print_metadata.set_print_headings(headings);
                    parsed.print_metadata.set_center_horizontally(horizontal);
                    parsed.print_metadata.set_center_vertically(vertical);
                    if gridlines {
                        parsed.print_gridlines = true;
                    }
                    if headings {
                        parsed.print_headings = true;
                    }
                    if horizontal {
                        page_setup_mut(&mut parsed).center_horizontally = true;
                    }
                    if vertical {
                        page_setup_mut(&mut parsed).center_vertically = true;
                    }
                }
                b"pageMargins" => {
                    let margins = (
                        attr_f64(&e, b"left"),
                        attr_f64(&e, b"right"),
                        attr_f64(&e, b"top"),
                        attr_f64(&e, b"bottom"),
                        attr_f64(&e, b"header"),
                        attr_f64(&e, b"footer"),
                    );
                    if let (
                        Some(left),
                        Some(right),
                        Some(top),
                        Some(bottom),
                        Some(header),
                        Some(footer),
                    ) = margins
                    {
                        page_setup_mut(&mut parsed).margins =
                            Some((left, right, top, bottom, header, footer));
                    }
                }
                b"pageSetup" => {
                    // A missing pageSetUpPr/fitToPage is percentage mode, even
                    // when stale fit counts remain on pageSetup.
                    if parsed.print_metadata.fit_to_page().is_none() {
                        parsed.print_metadata.set_fit_to_page(false);
                    }
                    match attr(&e, b"pageOrder").as_deref() {
                        Some("overThenDown") => parsed
                            .print_metadata
                            .set_page_order(PrintPageOrder::OverThenDown),
                        Some("downThenOver") | None => parsed
                            .print_metadata
                            .set_page_order(PrintPageOrder::DownThenOver),
                        Some(_) => parsed
                            .print_metadata
                            .add_loss(PrintLossKind::UnsupportedProperty),
                    }
                    let fit_to_width =
                        print_fit_count_attr(&e, b"fitToWidth", &mut parsed.print_metadata);
                    let fit_to_height =
                        print_fit_count_attr(&e, b"fitToHeight", &mut parsed.print_metadata);
                    let ps = page_setup_mut(&mut parsed);
                    ps.landscape = attr(&e, b"orientation")
                        .as_deref()
                        .is_some_and(|orientation| orientation.eq_ignore_ascii_case("landscape"));
                    ps.paper_size = attr_u16(&e, b"paperSize");
                    ps.scale = attr_u16(&e, b"scale");
                    ps.fit_to_width = fit_to_width;
                    ps.fit_to_height = fit_to_height;
                    ps.first_page_number = attr(&e, b"useFirstPageNumber")
                        .as_deref()
                        .is_some_and(attr_true)
                        .then(|| attr_u16(&e, b"firstPageNumber"))
                        .flatten();
                }
                b"headerFooter" => {
                    let different_odd_even = header_footer_bool_attr(
                        &e,
                        b"differentOddEven",
                        false,
                        &mut parsed.print_metadata,
                    );
                    let different_first = header_footer_bool_attr(
                        &e,
                        b"differentFirst",
                        false,
                        &mut parsed.print_metadata,
                    );
                    let scale_with_document = header_footer_bool_attr(
                        &e,
                        b"scaleWithDoc",
                        true,
                        &mut parsed.print_metadata,
                    );
                    let align_with_margins = header_footer_bool_attr(
                        &e,
                        b"alignWithMargins",
                        true,
                        &mut parsed.print_metadata,
                    );
                    parsed.print_metadata.set_header_footer_flag(
                        Some(different_odd_even),
                        Some(different_first),
                        Some(scale_with_document),
                        Some(align_with_margins),
                    );
                }
                b"oddHeader" | b"firstHeader" | b"evenHeader" | b"oddFooter" | b"firstFooter"
                | b"evenFooter" => {
                    if let Some((kind, field, preferred)) =
                        header_footer_field(local(e.name().as_ref()))
                    {
                        header_footer_capture = Some(begin_header_footer_capture(
                            &mut parsed,
                            kind,
                            field,
                            preferred,
                        ));
                    }
                }
                b"rowBreaks" => page_break_axis = Some(PageBreakAxis::Row),
                b"colBreaks" => page_break_axis = Some(PageBreakAxis::Column),
                b"brk" if page_break_axis.is_some() => {
                    parse_manual_page_break(&e, page_break_axis, &mut parsed.print_metadata);
                }
                b"sparklineGroup" => {
                    current_sparkline_kind = attr(&e, b"type")
                        .as_deref()
                        .map(parse_sparkline_kind)
                        .unwrap_or(SparklineKind::Line);
                }
                b"sparkline" => {
                    in_sparkline = true;
                    current_sparkline_range.clear();
                    current_sparkline_location.clear();
                }
                b"dataValidation" => {
                    push_current_data_validation(
                        &mut parsed,
                        current_dv.take(),
                        &mut current_dv_extra_ranges,
                        wb_budget,
                    );
                    if let Some((dv, ranges)) = parse_data_validation(&e) {
                        current_dv = Some(dv);
                        current_dv_extra_ranges = ranges;
                    }
                }
                b"conditionalFormatting" => {
                    push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                    current_cf_ranges =
                        if wb_budget.cond_formats < crate::limits::MAX_WORKBOOK_COND_FORMATS {
                            attr(&e, b"sqref")
                                .map(|sqref| {
                                    let ranges: Vec<SheetRange> = sqref
                                        .split_whitespace()
                                        .filter_map(parse_range)
                                        .take(1 << 16)
                                        .collect();
                                    Rc::from(ranges)
                                })
                                .unwrap_or_else(|| Rc::clone(&empty_cf_ranges))
                        } else {
                            Rc::clone(&empty_cf_ranges)
                        };
                }
                b"cfRule" => {
                    push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                    current_cf = if !current_cf_ranges.is_empty()
                        && wb_budget.cond_formats < crate::limits::MAX_WORKBOOK_COND_FORMATS
                    {
                        parse_conditional_rule(&e, &current_cf_ranges, styles)
                    } else {
                        None
                    };
                }
                b"formula" if current_cf.is_some() => {
                    if let Some(cf) = current_cf.as_mut() {
                        cf.formulas.push(String::new());
                    }
                    in_cf_formula = true;
                }
                b"sqref" if in_sparkline => in_sparkline_sqref = true,
                b"color" if current_cf.is_some() => {
                    if let (Some(cf), Some(color)) = (
                        current_cf.as_mut(),
                        color_attr(&e, theme, &styles.indexed_colors),
                    ) {
                        cf.colors.push(color);
                    }
                }
                b"formula1" if current_dv.is_some() => in_dv_formula1 = true,
                b"formula2" if current_dv.is_some() => {
                    if let Some(dv) = current_dv.as_mut() {
                        dv.formula2.get_or_insert_with(String::new);
                    }
                    in_dv_formula2 = true;
                }
                // `<hyperlink ref="A1" r:id="rIdN"/>` — the `ref` may be a single
                // cell or a range; anchor at its top-left. The URL lives in the
                // worksheet rels (`r:id` → local "id"), resolved by the caller.
                b"hyperlink" => {
                    if let (Some((r0, c0, r1, c1)), Some(rid)) = (
                        attr(&e, b"ref").as_deref().and_then(parse_range),
                        attr(&e, b"id"),
                    ) {
                        // A `ref` may be a range (`A1:A3`) — surface every cell,
                        // bounded by the workbook-wide hyperlink limit and budget.
                        let mut n = 0usize;
                        'hl: for row in r0..=r1 {
                            for col in c0..=c1 {
                                if n >= (1 << 16) || !wb_budget.try_push_hyperlink(rid.len()) {
                                    break 'hl;
                                }
                                parsed.hyperlink_refs.push((row, col, rid.clone()));
                                n += 1;
                            }
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_v && rc.is_some() => {
                if matches!(ctype, CellType::FormulaString | CellType::InlineString) {
                    if let Some(prev) = val_borrowed.take() {
                        value.push_str(prev);
                    }
                    value.push_str(&t.xml10_content());
                } else if val_borrowed.is_none() && value.is_empty() {
                    match t.into_inner() {
                        std::borrow::Cow::Borrowed(s) => val_borrowed = Some(s),
                        std::borrow::Cow::Owned(s) => value.push_str(&s),
                    }
                } else {
                    if let Some(prev) = val_borrowed.take() {
                        value.push_str(prev);
                    }
                    value.push_str(t.as_ref());
                }
            }
            Ok(Event::Text(t)) if in_f && rc.is_some() => formula.push_str(t.as_ref()),
            Ok(Event::Text(t)) if in_is_t && !in_rph && rc.is_some() => {
                inline_text_element.push_str(&t.xml10_content());
            }
            Ok(Event::Text(t)) if header_footer_capture.is_some() => {
                if let Some(capture) = header_footer_capture {
                    append_header_footer_text(&mut parsed, capture, t.as_ref());
                }
            }
            Ok(Event::Text(t)) if in_sparkline_formula => {
                current_sparkline_range.push_str(t.as_ref());
            }
            Ok(Event::Text(t)) if in_sparkline_sqref => {
                current_sparkline_location.push_str(t.as_ref());
            }
            Ok(Event::Text(t)) if in_cf_formula => {
                if let Some(formula) = current_cf.as_mut().and_then(|cf| cf.formulas.last_mut()) {
                    formula.push_str(t.as_ref());
                }
            }
            Ok(Event::Text(t)) if in_dv_formula1 => {
                if let Some(dv) = current_dv.as_mut() {
                    dv.formula1.push_str(t.as_ref());
                }
            }
            Ok(Event::Text(t)) if in_dv_formula2 => {
                if let Some(dv) = current_dv.as_mut() {
                    if let Some(formula2) = dv.formula2.as_mut() {
                        formula2.push_str(t.as_ref());
                    }
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if !consume_general_refs(&mut remaining_refs, 1) {
                    wb_budget.text_remaining = 0;
                    return ParsedSheet::default();
                }
                with_general_ref_text(&reference, |text| {
                    if let Some(capture) = header_footer_capture {
                        append_header_footer_text(&mut parsed, capture, text);
                    } else if in_sparkline_formula {
                        current_sparkline_range.push_str(text);
                    } else if in_sparkline_sqref {
                        current_sparkline_location.push_str(text);
                    } else if in_cf_formula {
                        if let Some(formula) =
                            current_cf.as_mut().and_then(|cf| cf.formulas.last_mut())
                        {
                            formula.push_str(text);
                        }
                    } else if in_dv_formula1 {
                        if let Some(dv) = current_dv.as_mut() {
                            dv.formula1.push_str(text);
                        }
                    } else if in_dv_formula2 {
                        if let Some(formula2) =
                            current_dv.as_mut().and_then(|dv| dv.formula2.as_mut())
                        {
                            formula2.push_str(text);
                        }
                    } else if in_f && rc.is_some() {
                        formula.push_str(text);
                    } else if in_v && rc.is_some() {
                        if let Some(prev) = val_borrowed.take() {
                            value.push_str(prev);
                        }
                        value.push_str(text);
                    } else if in_is_t && !in_rph && rc.is_some() {
                        inline_text_element.push_str(text);
                    }
                });
            }
            Ok(Event::CData(t)) if header_footer_capture.is_some() => {
                if let Some(capture) = header_footer_capture {
                    let text = t.into_inner();
                    append_header_footer_text(&mut parsed, capture, text.as_ref());
                }
            }
            Ok(Event::CData(t)) if in_sparkline_formula => {
                current_sparkline_range.push_str(t.as_ref());
            }
            Ok(Event::CData(t)) if in_sparkline_sqref => {
                current_sparkline_location.push_str(t.as_ref());
            }
            Ok(Event::CData(t)) if in_cf_formula => {
                if let Some(formula) = current_cf.as_mut().and_then(|cf| cf.formulas.last_mut()) {
                    formula.push_str(t.as_ref());
                }
            }
            Ok(Event::CData(t)) if in_dv_formula1 => {
                if let Some(dv) = current_dv.as_mut() {
                    dv.formula1.push_str(t.as_ref());
                }
            }
            Ok(Event::CData(t)) if in_dv_formula2 => {
                if let Some(dv) = current_dv.as_mut() {
                    if let Some(formula2) = dv.formula2.as_mut() {
                        formula2.push_str(t.as_ref());
                    }
                }
            }
            Ok(Event::CData(t)) if in_v && rc.is_some() => {
                if let Some(prev) = val_borrowed.take() {
                    value.push_str(prev);
                }
                if matches!(ctype, CellType::FormulaString | CellType::InlineString) {
                    value.push_str(&t.xml10_content());
                } else {
                    value.push_str(t.as_ref());
                }
            }
            Ok(Event::CData(t)) if in_is_t && !in_rph && rc.is_some() => {
                inline_text_element.push_str(&t.xml10_content());
            }
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"v" => in_v = false,
                b"f" if in_sparkline_formula => in_sparkline_formula = false,
                b"f" => in_f = false,
                b"rPh" => in_rph = false,
                b"t" => {
                    if in_is_t && !in_rph {
                        let text = crate::xstring::decode(&inline_text_element);
                        inline_value.push_str(&text);
                        if let Some(run) = inline_run.as_mut() {
                            run.text.push_str(&text);
                        }
                    }
                    in_is_t = false;
                }
                b"r" if inline_run.is_some() => {
                    let Some(completed) = inline_run.take() else {
                        continue;
                    };
                    if !completed.text.is_empty()
                        && inline_runs.len() < crate::limits::MAX_RICH_RUNS_PER_CELL
                    {
                        inline_runs.push(completed);
                    }
                }
                b"sheetView" => in_selected_sheet_view = false,
                b"oddHeader" | b"firstHeader" | b"evenHeader" | b"oddFooter" | b"firstFooter"
                | b"evenFooter" => header_footer_capture = None,
                b"rowBreaks" | b"colBreaks" => page_break_axis = None,
                b"sqref" if in_sparkline_sqref => in_sparkline_sqref = false,
                b"sparkline" => {
                    in_sparkline = false;
                    if let Some(sparkline) = parse_sparkline(
                        current_sparkline_kind,
                        &current_sparkline_range,
                        &current_sparkline_location,
                    ) {
                        if wb_budget.try_push_sparkline(sparkline.range.len()) {
                            parsed.sparklines.push(sparkline);
                        }
                    }
                    current_sparkline_range.clear();
                    current_sparkline_location.clear();
                }
                b"sparklineGroup" => current_sparkline_kind = SparklineKind::Line,
                b"formula" => in_cf_formula = false,
                b"cfRule" => {
                    in_cf_formula = false;
                    push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                }
                b"conditionalFormatting" => {
                    push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
                    current_cf_ranges = Rc::clone(&empty_cf_ranges);
                }
                b"formula1" => in_dv_formula1 = false,
                b"formula2" => in_dv_formula2 = false,
                b"dataValidation" => {
                    in_dv_formula1 = false;
                    in_dv_formula2 = false;
                    push_current_data_validation(
                        &mut parsed,
                        current_dv.take(),
                        &mut current_dv_extra_ranges,
                        wb_budget,
                    );
                }
                b"row" | b"sheetData" => {
                    (in_v, in_f, in_is_t, in_rph) = (false, false, false, false);
                    val_borrowed = None;
                    rc = None;
                }
                b"c" => {
                    (in_v, in_f, in_is_t, in_rph) = (false, false, false, false);
                    let raw_borrowed = val_borrowed.take();
                    if let Some((row, col)) = rc.take() {
                        let raw_val = raw_borrowed.unwrap_or(value.as_str());
                        let cell_value = if ctype == CellType::InlineString && inline_text_seen {
                            std::borrow::Cow::Borrowed(inline_value.as_str())
                        } else if matches!(ctype, CellType::FormulaString | CellType::InlineString)
                        {
                            crate::xstring::decode(raw_val)
                        } else {
                            std::borrow::Cow::Borrowed(raw_val)
                        };
                        // Resolve a shared formula: a master (`si` + formula text)
                        // registers itself; a follower (`si`, empty text) rebuilds the
                        // formula by shifting the master's relative refs to this cell.
                        let mut resolved = match f_si {
                            Some(si) if !formula.is_empty() => {
                                let master = formula.clone();
                                shared_masters.insert(
                                    si,
                                    CompiledSharedXlsxFormula::compile(master.clone(), row, col),
                                );
                                master
                            }
                            Some(si) => match shared_masters.get(&si) {
                                Some(compiled) => compiled.render_at(row, col),
                                None => formula.clone(),
                            },
                            None => formula.clone(),
                        };
                        if resolved.is_empty()
                            && !array_formulas.is_empty()
                            && array_search_work > 0
                            && row >= array_min_row
                            && row <= array_max_row
                        {
                            let mut best: Option<usize> = None;
                            let tile_key = ((row >> 6) << 10) | u32::from(col >> 6);
                            for bucket in [
                                array_blocks
                                    .get(&tile_key)
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]),
                                array_blocks
                                    .get(&(COL_BUCKET_TAG | u32::from(col)))
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]),
                                huge_arrays.as_slice(),
                            ] {
                                for &idx in bucket.iter().rev() {
                                    if best.is_some_and(|b| b > idx) {
                                        break;
                                    }
                                    if array_search_work == 0 {
                                        wb_budget.mark_truncated();
                                        break;
                                    }
                                    array_search_work -= 1;
                                    let (r0, c0, r1, c1) = array_formulas[idx].0;
                                    if row >= r0 && row <= r1 && col >= c0 && col <= c1 {
                                        best = Some(idx);
                                        break;
                                    }
                                }
                                if array_search_work == 0 {
                                    break;
                                }
                            }
                            if let Some(idx) = best {
                                resolved = array_formulas[idx].1.clone();
                            }
                        }
                        if !formula.is_empty() {
                            if let Some(array_ref) = f_array_ref.take() {
                                let (r0, c0, r1, c1) = array_ref;
                                // Single-cell array formulas apply only to their own master cell,
                                // which already carries the formula text directly.
                                if r0 != r1 || c0 != c1 {
                                    if array_formulas.len()
                                        < crate::limits::MAX_ARRAY_FORMULAS_PER_SHEET
                                    {
                                        let idx = array_formulas.len();
                                        array_formulas.push((array_ref, resolved.clone()));
                                        array_min_row = array_min_row.min(r0);
                                        array_max_row = array_max_row.max(r1);
                                        let rb0 = r0 >> 6;
                                        let rb1 = r1 >> 6;
                                        let cb0 = u32::from(c0 >> 6);
                                        let cb1 = u32::from(c1 >> 6);
                                        let tiles = (rb1.saturating_sub(rb0).saturating_add(1)
                                            as usize)
                                            .saturating_mul(
                                                cb1.saturating_sub(cb0).saturating_add(1) as usize,
                                            );
                                        let cols =
                                            usize::from(c1.saturating_sub(c0)).saturating_add(1);
                                        if tiles <= 256
                                            && array_block_entries.saturating_add(tiles) <= 262_144
                                        {
                                            for rb in rb0..=rb1 {
                                                let row_bits = rb << 10;
                                                for cb in cb0..=cb1 {
                                                    array_blocks
                                                        .entry(row_bits | cb)
                                                        .or_default()
                                                        .push(idx);
                                                }
                                            }
                                            array_block_entries += tiles;
                                        } else if cols <= 64
                                            && large_col_entries.saturating_add(cols) <= 65_536
                                        {
                                            for c in c0..=c1 {
                                                array_blocks
                                                    .entry(COL_BUCKET_TAG | u32::from(c))
                                                    .or_default()
                                                    .push(idx);
                                            }
                                            large_col_entries += cols;
                                        } else if huge_arrays.len() < 256 {
                                            huge_arrays.push(idx);
                                        } else {
                                            wb_budget.mark_truncated();
                                        }
                                    } else {
                                        wb_budget.mark_truncated();
                                    }
                                }
                            }
                        } else {
                            f_array_ref = None;
                        }
                        let mut entry = match build_cell(
                            row,
                            col,
                            ctype,
                            style_idx,
                            &cell_value,
                            resolved,
                            shared,
                            styles,
                            date1904,
                            wb_budget.text_remaining,
                        ) {
                            BuildCell::Entry(entry) => entry,
                            BuildCell::Empty => continue,
                            BuildCell::BudgetExceeded => {
                                wb_budget.text_remaining = 0;
                                wb_budget.mark_truncated();
                                break;
                            }
                        };
                        let retained_cost = retained_cell_cost(&entry);
                        if !wb_budget.charge_cell(retained_cost) {
                            break;
                        }
                        if parsed.cells.is_empty() {
                            let reserve_cap = (xml.len() / 36)
                                .min(wb_budget.text_remaining / cells::RETAINED_CELL_RECORD_BYTES)
                                .min(65_536);
                            parsed.cells.reserve(reserve_cap);
                        }
                        entry.style_idx = intern_xlsx_cell_style(
                            style_idx,
                            styles,
                            &mut parsed.cell_styles,
                            &mut style_remap,
                            wb_budget,
                            &mut parsed.style_limit_losses,
                        );
                        // Coordinate sidecars follow the retained cell stream's
                        // last-write-wins contract too. Clear an earlier
                        // duplicate before installing the final cell's rich
                        // text or direct-format overlay.
                        if !parsed.rich.is_empty() {
                            parsed.rich.remove(&(row, col));
                        }
                        if shared_has_rich && ctype == CellType::SharedString {
                            if let Some(runs) = cell_value
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|index| shared.get(index))
                                .map(|shared| shared.runs.as_slice())
                                .filter(|runs| !runs.is_empty())
                            {
                                let run_cost = crate::limits::retained_runs_cost(runs);
                                if wb_budget.charge_metadata(run_cost) {
                                    parsed.rich.insert((row, col), runs.to_vec());
                                }
                            }
                        } else if ctype == CellType::InlineString && !inline_runs.is_empty() {
                            let run_cost = crate::limits::retained_runs_cost(&inline_runs);
                            if wb_budget.charge_metadata(run_cost) {
                                parsed.rich.insert((row, col), inline_runs.clone());
                            }
                        }
                        entry.direct_overlay_idx = intern_xlsx_cell_overlay(
                            style_idx,
                            styles,
                            &mut parsed.direct_cell_overlay_table,
                            &mut overlay_remap,
                            wb_budget,
                            &mut parsed.style_limit_losses,
                        );
                        parsed.cells.push(entry);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    push_current_conditional_format(&mut parsed, current_cf.take(), wb_budget);
    // Reclaim excess capacity when a padded sheet holds far fewer valued cells
    // than its initial reservation so multi-sheet workbooks stay within the
    // retained-memory budget.
    if parsed.cells.capacity() > parsed.cells.len().saturating_mul(2).max(1_024) {
        parsed.cells.shrink_to_fit();
    }
    parsed
}

fn print_bool_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    metadata: &mut PrintMetadata,
) -> bool {
    match attr(e, key).as_deref() {
        Some(value) => parse_bool_attr(value).unwrap_or_else(|| {
            metadata.add_loss(PrintLossKind::UnsupportedProperty);
            false
        }),
        None => false,
    }
}

fn header_footer_bool_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    default: bool,
    metadata: &mut PrintMetadata,
) -> bool {
    match attr(e, key).as_deref() {
        Some(value) => parse_bool_attr(value).unwrap_or_else(|| {
            metadata.add_loss(PrintLossKind::MalformedHeaderFooter);
            default
        }),
        None => default,
    }
}

fn parse_sheet_protection(
    e: &quick_xml::events::BytesStart<'_>,
) -> Option<Option<ProtectionOptions>> {
    if attr(e, b"sheet").as_deref().is_some_and(attr_false) {
        return None;
    }

    let mut options = ProtectionOptions::default();
    for (key, field) in [
        (b"sort".as_slice(), &mut options.sort),
        (b"autoFilter".as_slice(), &mut options.auto_filter),
        (b"formatCells".as_slice(), &mut options.format_cells),
        (b"formatColumns".as_slice(), &mut options.format_columns),
        (b"formatRows".as_slice(), &mut options.format_rows),
        (b"insertColumns".as_slice(), &mut options.insert_columns),
        (b"insertRows".as_slice(), &mut options.insert_rows),
        (
            b"insertHyperlinks".as_slice(),
            &mut options.insert_hyperlinks,
        ),
        (b"deleteColumns".as_slice(), &mut options.delete_columns),
        (b"deleteRows".as_slice(), &mut options.delete_rows),
        (b"pivotTables".as_slice(), &mut options.pivot_tables),
    ] {
        if attr(e, key).as_deref().is_some_and(attr_false) {
            *field = true;
        }
    }

    if options == ProtectionOptions::default() {
        Some(None)
    } else {
        Some(Some(options))
    }
}

fn sheet_view_rank(e: &quick_xml::events::BytesStart<'_>) -> u8 {
    match attr(e, b"workbookViewId").as_deref() {
        Some("0") | None => 2,
        Some(_) => 1,
    }
}

fn clear_sheet_view_metadata(parsed: &mut ParsedSheet) {
    parsed.freeze = None;
    parsed.hide_gridlines = false;
    parsed.zoom = None;
    parsed.show_headers = None;
    parsed.right_to_left = false;
}

fn page_setup_mut(parsed: &mut ParsedSheet) -> &mut PageSetup {
    parsed.page_setup.get_or_insert_with(PageSetup::default)
}

fn header_footer_field(name: &[u8]) -> Option<(HeaderFooterKind, HeaderFooterField, bool)> {
    match name {
        b"oddHeader" => Some((HeaderFooterKind::OddHeader, HeaderFooterField::Header, true)),
        b"firstHeader" => Some((
            HeaderFooterKind::FirstHeader,
            HeaderFooterField::Header,
            false,
        )),
        b"evenHeader" => Some((
            HeaderFooterKind::EvenHeader,
            HeaderFooterField::Header,
            false,
        )),
        b"oddFooter" => Some((HeaderFooterKind::OddFooter, HeaderFooterField::Footer, true)),
        b"firstFooter" => Some((
            HeaderFooterKind::FirstFooter,
            HeaderFooterField::Footer,
            false,
        )),
        b"evenFooter" => Some((
            HeaderFooterKind::EvenFooter,
            HeaderFooterField::Footer,
            false,
        )),
        _ => None,
    }
}

fn begin_header_footer_capture(
    parsed: &mut ParsedSheet,
    kind: HeaderFooterKind,
    field: HeaderFooterField,
    preferred: bool,
) -> HeaderFooterCapture {
    parsed.print_metadata.set_header_footer(kind, String::new());
    let page_setup = page_setup_mut(parsed);
    let slot = match field {
        HeaderFooterField::Header => &mut page_setup.header,
        HeaderFooterField::Footer => &mut page_setup.footer,
    };
    let legacy = if preferred || slot.is_none() {
        *slot = Some(String::new());
        Some(field)
    } else {
        None
    };
    HeaderFooterCapture { kind, legacy }
}

fn append_header_footer_text(parsed: &mut ParsedSheet, capture: HeaderFooterCapture, text: &str) {
    parsed
        .print_metadata
        .append_header_footer(capture.kind, text);
    match capture.legacy {
        Some(HeaderFooterField::Header) => {
            if let Some(header) = page_setup_mut(parsed).header.as_mut() {
                header.push_str(text);
            }
        }
        Some(HeaderFooterField::Footer) => {
            if let Some(footer) = page_setup_mut(parsed).footer.as_mut() {
                footer.push_str(text);
            }
        }
        None => {}
    }
}

fn parse_manual_page_break(
    e: &quick_xml::events::BytesStart<'_>,
    axis: Option<PageBreakAxis>,
    metadata: &mut PrintMetadata,
) {
    let manual = match attr(e, b"man").as_deref() {
        Some(value) => match parse_bool_attr(value) {
            Some(value) => value,
            None => {
                metadata.add_loss(PrintLossKind::InvalidPageBreak);
                return;
            }
        },
        None => false,
    };
    if !manual {
        return;
    }
    let Some(id) = attr(e, b"id").and_then(|value| value.parse::<u32>().ok()) else {
        metadata.add_loss(PrintLossKind::InvalidPageBreak);
        return;
    };
    match axis {
        Some(PageBreakAxis::Row) => metadata.push_manual_row_break(id),
        Some(PageBreakAxis::Column) => match u16::try_from(id) {
            Ok(col) => metadata.push_manual_col_break(col),
            Err(_) => metadata.add_loss(PrintLossKind::InvalidPageBreak),
        },
        None => metadata.add_loss(PrintLossKind::InvalidPageBreak),
    }
}

fn attr_f64(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<f64> {
    attr(e, key).and_then(|s| s.parse::<f64>().ok())
}

fn attr_u16(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<u16> {
    attr(e, key).and_then(|s| s.parse::<u16>().ok())
}

fn print_fit_count_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
    metadata: &mut PrintMetadata,
) -> Option<u16> {
    let value = attr(e, key)?;
    match value.parse::<u32>() {
        Ok(value) => match u16::try_from(value) {
            Ok(value) => Some(value),
            Err(_) => {
                // OOXML permits the full unsignedInt range, while the stable
                // public PageSetup model is u16. Saturation preserves a large,
                // effectively unconstrained target instead of turning it into
                // an omitted dimension, whose active-fit default is one page.
                metadata.add_loss(PrintLossKind::LimitExceeded);
                Some(u16::MAX)
            }
        },
        Err(_) => {
            metadata.add_loss(PrintLossKind::UnsupportedProperty);
            None
        }
    }
}

fn parse_sparkline_kind(value: &str) -> SparklineKind {
    match value {
        "column" => SparklineKind::Column,
        "stacked" => SparklineKind::WinLoss,
        _ => SparklineKind::Line,
    }
}

fn parse_sparkline(kind: SparklineKind, range: &str, location: &str) -> Option<Sparkline> {
    let range = range.trim();
    if range.is_empty() {
        return None;
    }
    let (row, col) = location.split_whitespace().next().and_then(parse_ref)?;
    Some(Sparkline {
        location: (row, col),
        range: range.to_string(),
        kind,
    })
}

fn parse_split_u32(value: &str) -> Option<u32> {
    let n = value.parse::<f64>().ok()?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > f64::from(u32::MAX) {
        return None;
    }
    Some(n as u32)
}

fn parse_split_u16(value: &str) -> Option<u16> {
    u16::try_from(parse_split_u32(value)?).ok()
}
