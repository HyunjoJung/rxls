//! Shared workbook-wide resource budgets and defensive input limits.
//!
//! All four readers (`.xls`, `.xlsx`, `.xlsb`, `.ods`) share these bounds so
//! retained cells, styles, images, metadata collections, and decompiled
//! formulas remain bounded proportionally across the whole workbook.

#[cfg(any(feature = "xlsb", feature = "ods"))]
use crate::model::Cell;
#[cfg(feature = "xlsb")]
use crate::model::CellEntry;
#[cfg(any(feature = "xlsx", feature = "ods"))]
use crate::model::CellStyle;
#[cfg(feature = "xlsx")]
use crate::model::CondFormat;
use crate::model::{Comment, DataValidation, TextRun};

/// Maximum sheets accepted in one workbook across all container formats.
pub(crate) const MAX_SHEETS: usize = 4_096;

/// Workbook-wide retained style-clone budget (64 MiB).
pub(crate) const MAX_RETAINED_STYLE_BYTES: usize = 64 << 20;

/// Workbook-wide retained embedded-image budget (256 MiB).
pub(crate) const MAX_IMAGE_BYTES: usize = crate::MAX_TEXT_BYTES;

/// Workbook-wide cumulative ZIP inflated-bytes budget (512 MiB).
pub(crate) const MAX_WORKBOOK_INFLATED_BYTES: u64 = 512 << 20;

/// Maximum UTF-8 byte length for font family names across all formats.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_FONT_NAME_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length for sheet names, defined names, external names,
/// and table column names.
pub(crate) const MAX_NAME_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length for a retained hyperlink target/URL.
pub(crate) const MAX_HYPERLINK_URL_BYTES: usize = 8_192;

/// Maximum UTF-8 byte length for a comment author name.
pub(crate) const MAX_COMMENT_AUTHOR_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length for a retained comment body (accommodates Excel's
/// 32,767-character limit even for 3-byte CJK text).
#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) const MAX_COMMENT_TEXT_BYTES: usize = 131_072;

/// Maximum UTF-8 byte length for a data-validation prompt, error, or formula.
pub(crate) const MAX_DV_STRING_BYTES: usize = 8_192;

/// Maximum UTF-8 byte length for a single decompiled binary formula string.
pub(crate) const MAX_FORMULA_DECOMPILE_BYTES: usize = 65_536;

/// Maximum raw `rgce` token stream length accepted for binary formula
/// decompilation.
pub(crate) const MAX_PTG_RGCE_BYTES: usize = 65_536;

/// Maximum cumulative string work inside one `ptg::decompile` invocation.
pub(crate) const MAX_PTG_WORK_BYTES: usize = 1_048_576;

/// Workbook-wide formula decompilation work budget (256 MiB).
pub(crate) const MAX_WORKBOOK_FORMULA_DECOMPILE_BYTES: usize = 256 << 20;

/// Maximum rich-text runs retained for a single cell or shared string.
pub(crate) const MAX_RICH_RUNS_PER_CELL: usize = 4_096;

/// Maximum UTF-8 bytes accumulated for one streaming cell or comment text
/// (comfortably above Excel's 32,767-char limit and real-world 1 MiB fixtures).
#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) const MAX_CELL_TEXT_BYTES: usize = 2 << 20;

/// Workbook-wide retained hyperlink entries.
pub(crate) const MAX_WORKBOOK_HYPERLINKS: usize = 65_536;

/// Workbook-wide retained data-validation entries.
pub(crate) const MAX_WORKBOOK_DATA_VALIDATIONS: usize = 262_144;

/// Workbook-wide retained conditional-format entries.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_WORKBOOK_COND_FORMATS: usize = 65_536;

/// Workbook-wide retained comments.
pub(crate) const MAX_WORKBOOK_COMMENTS: usize = 65_536;

/// Workbook-wide retained tables / database ranges.
#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) const MAX_WORKBOOK_TABLES: usize = 4_096;

/// Workbook-wide retained table columns across all tables / database ranges.
#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) const MAX_WORKBOOK_TABLE_COLUMNS: usize = 65_536;

/// Maximum merged ranges retained for a single worksheet.
pub(crate) const MAX_SHEET_MERGES: usize = 131_072;

/// Workbook-wide retained merged ranges.
pub(crate) const MAX_WORKBOOK_MERGES: usize = 262_144;

/// Workbook-wide retained sparklines.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_WORKBOOK_SPARKLINES: usize = 16_384;

/// Workbook-wide retained defined names (global + local).
pub(crate) const MAX_WORKBOOK_DEFINED_NAMES: usize = 65_536;

/// Maximum `<col>` / `BrtColInfo` records applied per worksheet.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_COL_RECORDS_PER_SHEET: usize = 16_384;

/// Maximum column-map expansion iterations per worksheet.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_COL_EXPAND_OPS_PER_SHEET: usize = 65_536;

/// Maximum array-formula definitions tracked per worksheet.
#[cfg(feature = "xlsx")]
pub(crate) const MAX_ARRAY_FORMULAS_PER_SHEET: usize = 16_384;

/// Workbook-wide ODS row/column layout map entries.
#[cfg(feature = "ods")]
pub(crate) const MAX_ODS_LAYOUT_ENTRIES_WORKBOOK: usize = 1 << 20;

// Architecture-neutral retained-allocation allowances matching `xlsx::worksheet::cells`.
#[cfg(feature = "xlsb")]
pub(crate) const RETAINED_CELL_RECORD_BYTES: usize = 256;
#[cfg(any(feature = "xlsb", feature = "ods"))]
const RETAINED_BOXED_CELL_BYTES: usize = 64;
#[cfg(feature = "xlsb")]
const _: () = assert!(std::mem::size_of::<CellEntry>() <= RETAINED_CELL_RECORD_BYTES);
#[cfg(any(feature = "xlsb", feature = "ods"))]
const _: () = assert!(std::mem::size_of::<Cell>() <= RETAINED_BOXED_CELL_BYTES);

/// Workbook-wide shared resource budget for retained allocations and metadata.
pub(crate) struct WorkbookBudget {
    pub(crate) text_remaining: usize,
    pub(crate) style_remaining: usize,
    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) image_remaining: usize,
    pub(crate) formula_work_remaining: usize,
    pub(crate) truncated: bool,
    pub(crate) hyperlinks: usize,
    pub(crate) data_validations: usize,
    #[cfg(feature = "xlsx")]
    pub(crate) cond_formats: usize,
    pub(crate) comments: usize,
    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) tables: usize,
    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) table_columns: usize,
    pub(crate) merges: usize,
    #[cfg(feature = "xlsx")]
    pub(crate) sparklines: usize,
    pub(crate) defined_names: usize,
    #[cfg(feature = "ods")]
    pub(crate) ods_layout_entries: usize,
}

impl Default for WorkbookBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkbookBudget {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new() -> Self {
        Self::from_options(&crate::OpenOptions::default())
    }

    pub(crate) fn from_options(options: &crate::OpenOptions) -> Self {
        Self {
            text_remaining: options.retained_bytes_limit(),
            style_remaining: options.style_bytes_limit(),
            #[cfg(any(feature = "xlsx", feature = "ods"))]
            image_remaining: options.image_bytes_limit(),
            formula_work_remaining: MAX_WORKBOOK_FORMULA_DECOMPILE_BYTES,
            truncated: false,
            hyperlinks: 0,
            data_validations: 0,
            #[cfg(feature = "xlsx")]
            cond_formats: 0,
            comments: 0,
            #[cfg(any(feature = "xlsx", feature = "ods"))]
            tables: 0,
            #[cfg(any(feature = "xlsx", feature = "ods"))]
            table_columns: 0,
            merges: 0,
            #[cfg(feature = "xlsx")]
            sparklines: 0,
            defined_names: 0,
            #[cfg(feature = "ods")]
            ods_layout_entries: 0,
        }
    }

    pub(crate) fn is_text_truncated(&self) -> bool {
        self.text_remaining == 0 || self.truncated
    }

    pub(crate) fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    /// Charge a retained cell against the workbook text budget. Sets
    /// `text_remaining = 0` on exhaustion so `Workbook.text_truncated` reflects
    /// omitted cells.
    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) fn charge_cell(&mut self, cost: usize) -> bool {
        if cost > self.text_remaining {
            self.text_remaining = 0;
            false
        } else {
            self.text_remaining -= cost;
            true
        }
    }

    /// Charge non-cell retained metadata (hyperlinks, validations, comments,
    /// tables, merges, defined names, rich runs) against the workbook budget
    /// without clearing `text_remaining` to zero unless it actually reaches 0.
    pub(crate) fn charge_metadata(&mut self, cost: usize) -> bool {
        if cost > self.text_remaining {
            false
        } else {
            self.text_remaining -= cost;
            true
        }
    }

    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) fn charge_style(&mut self, cost: usize) -> bool {
        if cost > self.style_remaining {
            self.style_remaining = 0;
            false
        } else {
            self.style_remaining -= cost;
            true
        }
    }

    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) fn charge_image(&mut self, bytes: usize) -> bool {
        if bytes > self.image_remaining {
            false
        } else {
            self.image_remaining -= bytes;
            true
        }
    }

    pub(crate) fn charge_formula_work(&mut self, bytes: usize) -> bool {
        if bytes > self.formula_work_remaining {
            self.formula_work_remaining = 0;
            self.truncated = true;
            false
        } else {
            self.formula_work_remaining -= bytes;
            true
        }
    }

    pub(crate) fn try_push_hyperlink(&mut self, url_bytes: usize) -> bool {
        if self.hyperlinks >= MAX_WORKBOOK_HYPERLINKS {
            return false;
        }
        let cost = 48usize.saturating_add(url_bytes);
        if !self.charge_metadata(cost) {
            return false;
        }
        self.hyperlinks += 1;
        true
    }

    pub(crate) fn try_push_data_validation(&mut self, cost: usize) -> bool {
        if self.data_validations >= MAX_WORKBOOK_DATA_VALIDATIONS {
            return false;
        }
        if !self.charge_metadata(cost) {
            return false;
        }
        self.data_validations += 1;
        true
    }

    #[cfg(feature = "xlsx")]
    pub(crate) fn try_push_cond_format(&mut self, cost: usize) -> bool {
        if self.cond_formats >= MAX_WORKBOOK_COND_FORMATS {
            return false;
        }
        if !self.charge_metadata(cost) {
            return false;
        }
        self.cond_formats += 1;
        true
    }

    pub(crate) fn try_push_comment(&mut self, cost: usize) -> bool {
        if self.comments >= MAX_WORKBOOK_COMMENTS {
            return false;
        }
        if !self.charge_metadata(cost) {
            return false;
        }
        self.comments += 1;
        true
    }

    #[cfg(feature = "ods")]
    pub(crate) fn can_add_table(&self, column_count: usize, min_cost: usize) -> bool {
        self.tables < MAX_WORKBOOK_TABLES
            && self.table_columns.saturating_add(column_count) <= MAX_WORKBOOK_TABLE_COLUMNS
            && min_cost <= self.text_remaining
    }

    #[cfg(any(feature = "xlsx", feature = "ods"))]
    pub(crate) fn try_push_table(&mut self, column_count: usize, cost: usize) -> bool {
        if self.tables >= MAX_WORKBOOK_TABLES
            || self.table_columns.saturating_add(column_count) > MAX_WORKBOOK_TABLE_COLUMNS
        {
            return false;
        }
        if !self.charge_metadata(cost) {
            return false;
        }
        self.tables += 1;
        self.table_columns += column_count;
        true
    }

    pub(crate) fn try_push_merge(&mut self, sheet_merges: usize) -> bool {
        if sheet_merges >= MAX_SHEET_MERGES || self.merges >= MAX_WORKBOOK_MERGES {
            return false;
        }
        if !self.charge_metadata(24) {
            return false;
        }
        self.merges += 1;
        true
    }

    #[cfg(feature = "xlsx")]
    pub(crate) fn try_push_sparkline(&mut self, range_bytes: usize) -> bool {
        if self.sparklines >= MAX_WORKBOOK_SPARKLINES {
            return false;
        }
        if !self.charge_metadata(48usize.saturating_add(range_bytes)) {
            return false;
        }
        self.sparklines += 1;
        true
    }

    pub(crate) fn try_push_defined_name(&mut self, bytes: usize) -> bool {
        if self.defined_names >= MAX_WORKBOOK_DEFINED_NAMES {
            return false;
        }
        if !self.charge_metadata(64usize.saturating_add(bytes)) {
            return false;
        }
        self.defined_names += 1;
        true
    }

    #[cfg(feature = "ods")]
    pub(crate) fn try_push_ods_layout(&mut self) -> bool {
        if self.ods_layout_entries >= MAX_ODS_LAYOUT_ENTRIES_WORKBOOK {
            return false;
        }
        self.ods_layout_entries += 1;
        true
    }
}

#[cfg(any(feature = "xlsb", feature = "ods"))]
pub(crate) fn retained_cell_value_heap_bytes(mut value: &Cell) -> usize {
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

#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) fn retained_style_heap_bytes(style: Option<&CellStyle>) -> usize {
    style.map_or(0, |style| {
        style
            .font
            .as_ref()
            .and_then(|font| font.name.as_deref())
            .map_or(0, str::len)
            .saturating_add(style.num_fmt.as_deref().map_or(0, str::len))
    })
}

#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) fn retained_style_cost(style: &CellStyle) -> usize {
    std::mem::size_of::<CellStyle>().saturating_add(retained_style_heap_bytes(Some(style)))
}

#[cfg(feature = "xlsb")]
pub(crate) fn retained_cell_cost(entry: &CellEntry) -> usize {
    RETAINED_CELL_RECORD_BYTES
        .saturating_add(entry.text.explicit_len())
        .saturating_add(retained_cell_value_heap_bytes(&entry.value))
}

pub(crate) fn retained_runs_cost(runs: &[TextRun]) -> usize {
    let mut bytes = runs.len().saturating_mul(std::mem::size_of::<TextRun>());
    for run in runs {
        bytes = bytes
            .saturating_add(run.text.len())
            .saturating_add(run.font.name.as_deref().map_or(0, str::len));
    }
    bytes
}

pub(crate) fn data_validation_cost(dv: &DataValidation) -> usize {
    std::mem::size_of::<DataValidation>()
        .saturating_add(dv.formula1.len())
        .saturating_add(dv.formula2.as_deref().map_or(0, str::len))
        .saturating_add(
            dv.prompt
                .as_ref()
                .map_or(0, |(title, msg)| title.len().saturating_add(msg.len())),
        )
        .saturating_add(
            dv.error
                .as_ref()
                .map_or(0, |(title, msg)| title.len().saturating_add(msg.len())),
        )
}

#[cfg(feature = "xlsx")]
pub(crate) fn cond_format_cost(cf: &CondFormat) -> usize {
    let extra = match &cf.rule {
        crate::CfRule::CellIs {
            formula1, formula2, ..
        } => formula1
            .len()
            .saturating_add(formula2.as_deref().map_or(0, str::len)),
        crate::CfRule::Expression { formula, .. } => formula.len(),
        crate::CfRule::ColorScale2 { .. }
        | crate::CfRule::ColorScale3 { .. }
        | crate::CfRule::DataBar { .. }
        | crate::CfRule::TopBottom { .. }
        | crate::CfRule::AboveAverage { .. }
        | crate::CfRule::DuplicateValues { .. } => 0,
    };
    std::mem::size_of::<CondFormat>()
        .saturating_add(std::mem::size_of::<crate::ConditionalFormatMetadata>())
        .saturating_add(extra)
}

pub(crate) fn comment_cost(comment: &Comment) -> usize {
    std::mem::size_of::<Comment>()
        .saturating_add(comment.text.len())
        .saturating_add(comment.author.as_deref().map_or(0, str::len))
}

#[cfg(any(feature = "xlsx", feature = "ods"))]
pub(crate) fn table_cost(name: &str, columns: &[String], style: Option<&str>) -> usize {
    let mut bytes = std::mem::size_of::<crate::Table>()
        .saturating_add(name.len())
        .saturating_add(style.map_or(0, str::len))
        .saturating_add(columns.len().saturating_mul(std::mem::size_of::<String>()));
    for col in columns {
        bytes = bytes.saturating_add(col.len());
    }
    bytes
}

/// Clamp a string to at most `max_bytes` UTF-8 bytes at a character boundary.
pub(crate) fn truncate_utf8(mut s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_budget_enforces_per_sheet_and_workbook_caps() {
        let mut budget = WorkbookBudget::new();
        let start_text = budget.text_remaining;
        assert!(budget.try_push_merge(0));
        assert_eq!(budget.merges, 1);
        assert!(budget.text_remaining < start_text);

        // Per-sheet cap rejects further merges on that sheet even when
        // workbook-wide budget remains.
        assert!(!budget.try_push_merge(MAX_SHEET_MERGES));
        assert_eq!(budget.merges, 1);

        // Workbook-wide cap rejects merges across sheets.
        budget.merges = MAX_WORKBOOK_MERGES;
        assert!(!budget.try_push_merge(0));
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "a한글b".to_string();
        assert_eq!(truncate_utf8(s.clone(), 1), "a");
        assert_eq!(truncate_utf8(s.clone(), 2), "a");
        assert_eq!(truncate_utf8(s.clone(), 4), "a한");
        assert_eq!(truncate_utf8(s, 100), "a한글b");
    }
}
