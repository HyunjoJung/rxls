use std::collections::{BTreeMap, HashMap};

use crate::{format, rk_to_f64, Cell, CellEntry, CellStyle, CellText, StyleLoss, StyleLossKind};

use super::style::{add_style_loss, Styles};
use super::{
    u32le, wide_string, BrtFormulaDefinition, BrtFormulaDefinitions, SharedString, BRT_ARR_FMLA,
    BRT_CELL_BOOL, BRT_CELL_ERROR, BRT_CELL_ISST, BRT_CELL_REAL, BRT_CELL_RK, BRT_CELL_ST,
    BRT_FMLA_BOOL, BRT_FMLA_ERROR, BRT_FMLA_NUM, BRT_FMLA_STRING, BRT_SHR_FMLA, MAX_XLSB_COL_INDEX,
    MAX_XLSB_ROW_INDEX,
};

pub(crate) fn parse_brt_parsed_formula(p: &[u8], offset: usize) -> Option<(&[u8], &[u8])> {
    let cce = usize::try_from(u32le(p, offset)?).ok()?;
    if cce > crate::limits::MAX_PTG_RGCE_BYTES {
        return None;
    }
    let rgce_start = offset.checked_add(4)?;
    let rgce_end = rgce_start.checked_add(cce)?;
    let rgce = p.get(rgce_start..rgce_end)?;
    let cb = usize::try_from(u32le(p, rgce_end)?).ok()?;
    if cb > crate::limits::MAX_PTG_RGCE_BYTES {
        return None;
    }
    let extra_start = rgce_end.checked_add(4)?;
    let extra_end = extra_start.checked_add(cb)?;
    Some((rgce, p.get(extra_start..extra_end)?))
}

pub(crate) fn parse_brt_formula_definition(
    rt: u32,
    p: &[u8],
    last_formula_cell: Option<(u32, u16)>,
) -> Option<BrtFormulaDefinition> {
    let row_first = u32le(p, 0)?;
    let row_last = u32le(p, 4)?;
    let col_first = u16::try_from(u32le(p, 8)?).ok()?;
    let col_last = u16::try_from(u32le(p, 12)?).ok()?;
    if row_first > row_last
        || col_first > col_last
        || row_last > MAX_XLSB_ROW_INDEX
        || u32::from(col_last) > MAX_XLSB_COL_INDEX
    {
        return None;
    }
    let (is_array, formula_offset) = match rt {
        BRT_ARR_FMLA => (true, 17),
        BRT_SHR_FMLA => (false, 16),
        _ => return None,
    };
    let (rgce, rgb_extra) = parse_brt_parsed_formula(p, formula_offset)?;
    let anchor = if is_array {
        (row_first, col_first)
    } else {
        last_formula_cell.unwrap_or((row_first, col_first))
    };
    Some(BrtFormulaDefinition {
        anchor,
        range: (row_first, col_first, row_last, col_last),
        rgce: rgce.to_vec(),
        rgb_extra: rgb_extra.to_vec(),
        is_array,
    })
}

pub(crate) fn decompile_brt_formula_source(
    rgce: &[u8],
    rgb_extra: &[u8],
    context: &crate::ptg::Context<'_>,
    definitions: &BrtFormulaDefinitions,
) -> (Option<String>, usize) {
    let (tokens, extra, base_row, base_col) =
        if let Some(anchor) = crate::ptg::exp_anchor(rgce, rgb_extra, true) {
            let Some(definition) = definitions.get(&anchor) else {
                return (None, 0);
            };
            let (row_first, col_first, row_last, col_last) = definition.range;
            if context.base_row < row_first
                || context.base_row > row_last
                || context.base_col < col_first
                || context.base_col > col_last
            {
                return (None, 0);
            }
            let base = if definition.is_array {
                definition.anchor
            } else {
                (context.base_row, context.base_col)
            };
            (
                definition.rgce.as_slice(),
                definition.rgb_extra.as_slice(),
                base.0,
                base.1,
            )
        } else {
            (rgce, rgb_extra, context.base_row, context.base_col)
        };
    let resolved = crate::ptg::Context {
        base_row,
        base_col,
        ..*context
    };
    let (formula, _, work_bytes) = crate::ptg::decompile_parsed_with_meta(tokens, extra, &resolved);
    let cost = work_bytes.max(formula.len()).max(tokens.len()).max(16);
    ((!formula.is_empty()).then_some(formula), cost)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_brt_formula_definition_indexed(
    definition: &BrtFormulaDefinition,
    cells: &mut [CellEntry],
    formula_cell_indices: &HashMap<(u32, u16), usize>,
    wb_budget: &mut crate::limits::WorkbookBudget,
    sheet_names: &[String],
    extern_sheets: &[crate::ptg::ExternSheet],
    external_names: &[Vec<String>],
    defined_names: &[String],
) {
    if wb_budget.formula_work_remaining == 0 {
        return;
    }
    let context = crate::ptg::Context {
        biff12: true,
        biff5: false,
        name_formula: false,
        base_row: definition.anchor.0,
        base_col: definition.anchor.1,
        sheet_names,
        extern_sheets,
        external_names,
        defined_names,
    };
    let (formula, _, work_bytes) =
        crate::ptg::decompile_parsed_with_meta(&definition.rgce, &definition.rgb_extra, &context);
    let work_cost = work_bytes
        .max(formula.len())
        .max(definition.rgce.len())
        .max(16);
    if !wb_budget.charge_formula_work(work_cost) || formula.is_empty() {
        return;
    }
    let target_cell = if let Some(last) = cells
        .last_mut()
        .filter(|cell| (cell.row, cell.col) == definition.anchor)
    {
        Some(last)
    } else {
        formula_cell_indices
            .get(&definition.anchor)
            .copied()
            .and_then(|idx| cells.get_mut(idx))
            .filter(|cell| (cell.row, cell.col) == definition.anchor)
    };
    if let Some(cell) = target_cell {
        match &mut cell.value {
            Cell::Formula {
                formula: source, ..
            } => {
                let growth = formula.len().saturating_sub(source.len());
                if wb_budget.charge_cell(growth) {
                    *source = formula;
                }
            }
            cached => {
                let growth = formula.len().saturating_add(std::mem::size_of::<Cell>());
                if wb_budget.charge_cell(growth) {
                    let prev = std::mem::replace(cached, Cell::Bool(false));
                    cell.value = Cell::Formula {
                        formula,
                        cached: Box::new(prev),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn decode_cell(
    rt: u32,
    p: &[u8],
    col: u16,
    style_idx: usize,
    row: u32,
    shared: &[SharedString],
    styles: &Styles,
    date1904: bool,
    cells: &mut Vec<CellEntry>,
    xlsb_cell_font_sizes_pt: &mut Vec<Option<u16>>,
    rich: &mut BTreeMap<(u32, u16), Vec<crate::TextRun>>,
    budget: &mut usize,
    sheet_names: &[String],
    extern_sheets: &[crate::ptg::ExternSheet],
    external_names: &[Vec<String>],
    defined_names: &[String],
    formula_definitions: &BrtFormulaDefinitions,
) {
    let mut wb_budget = crate::limits::WorkbookBudget::new();
    wb_budget.text_remaining = *budget;
    let mut indices = HashMap::new();
    let mut style_losses = Vec::new();
    let mut cell_styles = Vec::new();
    let mut style_remap = Vec::new();
    decode_cell_bounded(
        rt,
        p,
        col,
        style_idx,
        row,
        shared,
        styles,
        date1904,
        cells,
        &mut cell_styles,
        &mut style_remap,
        &mut indices,
        xlsb_cell_font_sizes_pt,
        rich,
        &mut style_losses,
        &mut wb_budget,
        sheet_names,
        extern_sheets,
        external_names,
        defined_names,
        formula_definitions,
    );
    *budget = wb_budget.text_remaining;
}

fn intern_xlsb_cell_style(
    style_idx: usize,
    styles: &Styles,
    cell_styles: &mut Vec<CellStyle>,
    style_remap: &mut Vec<Option<Option<u32>>>,
    style_losses: &mut Vec<StyleLoss>,
    wb_budget: &mut crate::limits::WorkbookBudget,
) -> Option<u32> {
    if style_idx == 0 {
        return None;
    }
    let st = styles.cell_style(style_idx)?;
    if style_idx >= style_remap.len() {
        style_remap.resize(style_idx + 1, None);
    }
    if let Some(mapped) = style_remap[style_idx] {
        return mapped;
    }
    let cost = crate::limits::retained_style_cost(st);
    let mapped = if wb_budget.charge_style(cost) {
        u32::try_from(cell_styles.len()).ok().inspect(|_| {
            cell_styles.push(st.clone());
        })
    } else {
        add_style_loss(style_losses, StyleLossKind::LimitExceeded, 1);
        None
    };
    style_remap[style_idx] = Some(mapped);
    mapped
}

#[allow(clippy::too_many_arguments)]
pub(super) fn decode_cell_bounded(
    rt: u32,
    p: &[u8],
    col: u16,
    style_idx: usize,
    row: u32,
    shared: &[SharedString],
    styles: &Styles,
    date1904: bool,
    cells: &mut Vec<CellEntry>,
    cell_styles: &mut Vec<CellStyle>,
    style_remap: &mut Vec<Option<Option<u32>>>,
    formula_cell_indices: &mut HashMap<(u32, u16), usize>,
    xlsb_cell_font_sizes_pt: &mut Vec<Option<u16>>,
    rich: &mut BTreeMap<(u32, u16), Vec<crate::TextRun>>,
    style_losses: &mut Vec<StyleLoss>,
    wb_budget: &mut crate::limits::WorkbookBudget,
    sheet_names: &[String],
    extern_sheets: &[crate::ptg::ExternSheet],
    external_names: &[Vec<String>],
    defined_names: &[String],
    formula_definitions: &BrtFormulaDefinitions,
) {
    let formula_context = crate::ptg::Context {
        biff12: true,
        biff5: false,
        name_formula: false,
        base_row: row,
        base_col: col,
        sheet_names,
        extern_sheets,
        external_names,
        defined_names,
    };
    let is_formula = matches!(
        rt,
        BRT_FMLA_NUM | BRT_FMLA_STRING | BRT_FMLA_BOOL | BRT_FMLA_ERROR
    );
    let mut push = |cells: &mut Vec<CellEntry>,
                    wb_budget: &mut crate::limits::WorkbookBudget,
                    value: Cell,
                    text: CellText|
     -> bool {
        let interned_style_idx = intern_xlsb_cell_style(
            style_idx,
            styles,
            cell_styles,
            style_remap,
            style_losses,
            wb_budget,
        );
        let entry = CellEntry {
            row,
            col,
            value,
            text,
            style_idx: interned_style_idx,
            direct_overlay_idx: None,
            xlsx_font_size_pt: None,
            hyperlink: None,
        };
        let cost = crate::limits::retained_cell_cost(&entry);
        if !wb_budget.charge_cell(cost) {
            return false;
        }
        cells.push(entry);
        if is_formula {
            formula_cell_indices.insert((row, col), cells.len() - 1);
        }
        xlsb_cell_font_sizes_pt.push(styles.xlsb_cell_font_size_pt(style_idx));
        true
    };
    let mut number =
        |f: f64, cells: &mut Vec<CellEntry>, wb_budget: &mut crate::limits::WorkbookBudget| {
            let (cell, display) = if let Some(code) = styles.custom_format(style_idx) {
                let kind = styles.kind(style_idx);
                let cell = if kind.is_datetime() {
                    Cell::Date(f)
                } else {
                    Cell::Number(f)
                };
                (
                    cell,
                    CellText::Explicit(format::render_format(f, code, date1904)),
                )
            } else {
                let fmt_id = styles.format_id(style_idx);
                if matches!(fmt_id, 0 | 49) {
                    (Cell::Number(f), CellText::LazyNumber)
                } else {
                    let kind = styles.kind(style_idx);
                    let cell = if kind.is_datetime() {
                        Cell::Date(f)
                    } else {
                        Cell::Number(f)
                    };
                    (
                        cell,
                        CellText::Explicit(format::render_indexed(f, fmt_id, date1904)),
                    )
                }
            };
            let _ = push(cells, wb_budget, cell, display);
        };
    match rt {
        BRT_CELL_REAL => {
            if let Some(s) = p.get(8..16) {
                number(
                    f64::from_le_bytes(s.try_into().unwrap_or([0; 8])),
                    cells,
                    wb_budget,
                );
            }
        }
        BRT_FMLA_NUM => {
            if let Some(s) = p.get(8..16) {
                let f = f64::from_le_bytes(s.try_into().unwrap_or([0; 8]));
                let (cached, display) = if let Some(code) = styles.custom_format(style_idx) {
                    let kind = styles.kind(style_idx);
                    let cell = if kind.is_datetime() {
                        Cell::Date(f)
                    } else {
                        Cell::Number(f)
                    };
                    (
                        cell,
                        CellText::Explicit(format::render_format(f, code, date1904)),
                    )
                } else {
                    let fmt_id = styles.format_id(style_idx);
                    if matches!(fmt_id, 0 | 49) {
                        (Cell::Number(f), CellText::LazyNumber)
                    } else {
                        let kind = styles.kind(style_idx);
                        let cell = if kind.is_datetime() {
                            Cell::Date(f)
                        } else {
                            Cell::Number(f)
                        };
                        (
                            cell,
                            CellText::Explicit(format::render_indexed(f, fmt_id, date1904)),
                        )
                    }
                };
                let val = wrap_fmla(
                    p,
                    16,
                    cached,
                    &formula_context,
                    formula_definitions,
                    wb_budget,
                );
                let _ = push(cells, wb_budget, val, display);
            }
        }
        BRT_CELL_RK => {
            if let Some(rk) = u32le(p, 8) {
                number(rk_to_f64(rk), cells, wb_budget);
            }
        }
        BRT_CELL_ISST => {
            if let Some(isst) = u32le(p, 8) {
                if let Some(s) = shared.get(isst as usize) {
                    let display = match styles.custom_format(style_idx) {
                        Some(code) => CellText::Explicit(format::render_text_format(&s.text, code)),
                        None => CellText::SameAsValue,
                    };
                    if push(cells, wb_budget, Cell::Text(s.text.clone()), display)
                        && !s.runs.is_empty()
                    {
                        let run_cost = crate::limits::retained_runs_cost(&s.runs);
                        if wb_budget.charge_metadata(run_cost) {
                            rich.insert((row, col), s.runs.clone());
                        }
                    }
                }
            }
        }
        BRT_CELL_ST => {
            if let Some((s, _)) = wide_string(p, 8) {
                let display = match styles.custom_format(style_idx) {
                    Some(code) => CellText::Explicit(format::render_text_format(&s, code)),
                    None => CellText::SameAsValue,
                };
                let _ = push(cells, wb_budget, Cell::Text(s), display);
            }
        }
        BRT_FMLA_STRING => {
            if let Some((s, used)) = wide_string(p, 8) {
                let display = match styles.custom_format(style_idx) {
                    Some(code) => CellText::Explicit(format::render_text_format(&s, code)),
                    None => CellText::SameAsValue,
                };
                let val = wrap_fmla(
                    p,
                    8 + used,
                    Cell::Text(s),
                    &formula_context,
                    formula_definitions,
                    wb_budget,
                );
                let _ = push(cells, wb_budget, val, display);
            }
        }
        BRT_CELL_BOOL => {
            let b = p.get(8).copied().unwrap_or(0) != 0;
            let _ = push(cells, wb_budget, Cell::Bool(b), CellText::SameAsValue);
        }
        BRT_FMLA_BOOL => {
            let b = p.get(8).copied().unwrap_or(0) != 0;
            let val = wrap_fmla(
                p,
                9,
                Cell::Bool(b),
                &formula_context,
                formula_definitions,
                wb_budget,
            );
            let _ = push(cells, wb_budget, val, CellText::SameAsValue);
        }
        BRT_CELL_ERROR => {
            let code = crate::error_code(p.get(8).copied().unwrap_or(0)).to_string();
            let _ = push(cells, wb_budget, Cell::Error(code), CellText::SameAsValue);
        }
        BRT_FMLA_ERROR => {
            let code = crate::error_code(p.get(8).copied().unwrap_or(0)).to_string();
            let val = wrap_fmla(
                p,
                9,
                Cell::Error(code),
                &formula_context,
                formula_definitions,
                wb_budget,
            );
            let _ = push(cells, wb_budget, val, CellText::SameAsValue);
        }
        _ => {}
    }
}

/// Wrap a cached value as `Cell::Formula` by decoding the `BrtFmla*` formula that
/// follows it. Layout after the cached value: `grbitFlags:u16`, then a
/// `CellParsedFormula` (`cce:u32`, `rgce[cce]`, …). `value_end` is the byte offset
/// just past the cached value. Falls back to the bare cached value if the rgce is
/// absent or decompiles to nothing.
fn wrap_fmla(
    p: &[u8],
    value_end: usize,
    cached: Cell,
    context: &crate::ptg::Context<'_>,
    formula_definitions: &BrtFormulaDefinitions,
    wb_budget: &mut crate::limits::WorkbookBudget,
) -> Cell {
    if wb_budget.formula_work_remaining == 0 {
        return cached;
    }
    let Some((rgce, rgb_extra)) = parse_brt_parsed_formula(p, value_end.saturating_add(2)) else {
        return cached;
    };
    let (formula, work_cost) =
        decompile_brt_formula_source(rgce, rgb_extra, context, formula_definitions);
    if !wb_budget.charge_formula_work(work_cost) {
        return cached;
    }
    match formula {
        Some(f) if !f.is_empty() => Cell::Formula {
            formula: f,
            cached: Box::new(cached),
        },
        _ => cached,
    }
}
