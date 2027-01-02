//! `.xlsx` (SpreadsheetML / OOXML) reading.
//!
//! A `.xlsx` is a ZIP of XML parts: a workbook part (usually
//! `xl/workbook.xml`, but discoverable through `_rels/.rels`), workbook
//! relationships (relationship-id → worksheet path), shared strings, styles
//! (number formats, for date detection), and worksheet parts.
//!
//! The number-format classification and serial-date arithmetic are shared with
//! the `.xls` path ([`crate::format`]), so dates/percentages render identically.

mod chart;
mod comments;
mod drawing;
mod refs;
mod relationships;
mod style;
mod tables;
mod theme;
mod workbook;
mod worksheet;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Read, Seek};

use quick_xml::events::{BytesRef, Event};
use quick_xml::Reader;

#[cfg(test)]
use chart::parse_chart_rgb;
pub(crate) use chart::ChartImportBudget;
#[cfg(feature = "xlsb")]
pub(crate) use chart::{
    parse_chart_with_theme, MAX_XLSX_CHART_XML_BYTES, XLSX_CHART_XML_SCAN_PASSES,
};
#[cfg(test)]
use comments::parse_comments;
use comments::{comments_target_from_rels, parse_comments_bounded};
#[cfg(test)]
use drawing::read_sheet_drawings;
use drawing::{add_drawing_loss, read_sheet_drawings_bounded};
#[cfg(test)]
pub(crate) use refs::shift_formula;
pub(crate) use refs::{parse_range, parse_ref, CompiledSharedXlsxFormula, SheetRange};

#[cfg(feature = "xlsb")]
pub(crate) use relationships::internal_relationship_target_by_id;
pub(crate) use relationships::OoxmlRelationship;
pub(crate) use relationships::{
    parse_ooxml_relationships, parse_ooxml_relationships_preserving_extensions,
    relationship_type_matches, resolve_internal_relationship_part,
    unique_internal_relationship_target, unique_internal_relationship_target_in,
    RelationshipTarget,
};
use relationships::{
    OOXML_RELATIONSHIPS_NAMESPACE_STRICT, OOXML_RELATIONSHIPS_NAMESPACE_TRANSITIONAL,
};
pub(crate) use style::parse_stream_number_formats;
#[cfg(test)]
pub(crate) use style::parse_styles;
#[cfg(not(test))]
use style::parse_styles;
#[cfg(test)]
use style::{
    built_in_table_header_style, built_in_table_style, parse_font_table, parse_table_styles,
    retain_xlsx_style_record, verified_xlsx_normal_font_size, DifferentialStyle, Styles,
    MAX_XLSX_FORMAT_CODE_BYTES, MAX_XLSX_INDEXED_COLORS, MAX_XLSX_STYLE_RECORDS,
};
use tables::{parse_table, resolve_table_styles, table_targets_from_rels, ResolvedTables};
#[cfg(feature = "xlsb")]
pub(crate) use theme::chart_theme;
#[cfg(any(feature = "xlsb", test))]
pub(crate) use theme::CALC_IMPORTED_CHART_LATIN_FONT_FAMILY;
#[cfg(test)]
use theme::MAX_IMPORTED_CHART_LATIN_FONT_FAMILY_BYTES;
pub(crate) use theme::{bounded_imported_chart_latin_font_family, parse_theme, ThemeColors};
use theme::{color_attr, theme_color_slot};
use workbook::apply_sheet_defined_names;
#[cfg(test)]
use workbook::parse_repeat_rows;
#[cfg(test)]
use workbook::parse_workbook;
#[cfg(test)]
use workbook::SheetDefinedName;
pub(crate) use workbook::{parse_workbook_with_limit, ParsedWorkbook, SheetRef, Visibility};
#[cfg(test)]
use worksheet::parse_sheet;
pub(crate) use worksheet::{parse_c_attrs_fast, parse_xlsx_number, CellType};
use worksheet::{parse_sheet_bounded, ParsedSheet};
#[cfg(test)]
use worksheet::{retained_cell_cost, RETAINED_CELL_RECORD_BYTES};

use crate::error::{Error, Result};
#[cfg(test)]
use crate::model::{CellStyleOverlay, ImportedAxisMeasure, TableStyleRegion};
use crate::model::{OoxmlImplicitColumnWidth, OoxmlImplicitRowHeight};
#[cfg(test)]
use crate::{Alignment, BorderStyle, HAlign};
#[cfg(test)]
use crate::{
    Cell, CellStyle, DvKind, DvOp, PrintLossKind, PrintPageOrder, StyleLoss, StyleLossKind,
};
use crate::{Color, DocProperties, FormatScript, Sheet, SheetType, StyleFidelity, Workbook};

/// Detect the ZIP/OOXML magic (`PK\x03\x04`).
pub(crate) fn is_xlsx(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

pub(crate) fn open(bytes: &[u8]) -> Result<Workbook> {
    open_with_options(bytes, &crate::OpenOptions::default())
}

pub(crate) fn open_with_options(bytes: &[u8], options: &crate::OpenOptions) -> Result<Workbook> {
    crate::ziputil::check_zip_entry_budget(bytes, crate::ziputil::MAX_ZIP_ENTRIES)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|_| Error::Zip("not a valid spreadsheet ZIP container"))?;
    crate::ziputil::validate_compression_with_limit(&mut zip, options.inflated_bytes_limit())?;
    let mut inflate_budget = crate::ziputil::ZipInflateBudget::with_limit_and_source_len(
        options.inflated_bytes_limit(),
        bytes.len() as u64,
    );
    let parts = ZipPartLookup::build(&mut zip);

    let discovered_workbook_path =
        office_document_path_indexed(&mut zip, &parts, &mut inflate_budget)?;
    let workbook_path = discovered_workbook_path
        .clone()
        .unwrap_or_else(|| "xl/workbook.xml".to_string());
    let workbook_xml =
        part_with_budget_indexed(&mut zip, &parts, &workbook_path, &mut inflate_budget)
            .ok_or(Error::MissingWorkbook)?;
    let workbook_rels_xml = part_with_budget_indexed(
        &mut zip,
        &parts,
        &sheet_rels_path(&workbook_path),
        &mut inflate_budget,
    )
    .unwrap_or_default();
    let workbook_rels_empty = workbook_rels_xml.trim().is_empty();
    let workbook_relationships = if workbook_rels_empty {
        None
    } else {
        parse_ooxml_relationships(&workbook_rels_xml)
    };
    let workbook_rels_state = if workbook_rels_empty {
        None
    } else {
        Some(workbook_relationships.as_deref().ok_or(()))
    };
    let shared_xml = match workbook_related_part_indexed(
        &mut zip,
        &parts,
        &workbook_path,
        workbook_rels_state,
        "sharedStrings",
        &mut inflate_budget,
    ) {
        RelatedPartRead::Present(xml) => xml,
        RelatedPartRead::MissingRelationship => part_with_budget_indexed(
            &mut zip,
            &parts,
            &normalize_part_target(&workbook_path, "sharedStrings.xml"),
            &mut inflate_budget,
        )
        .unwrap_or_default(),
        RelatedPartRead::Invalid => {
            return Err(Error::Zip("invalid shared-strings relationship"));
        }
    };
    let theme = match workbook_related_part_indexed(
        &mut zip,
        &parts,
        &workbook_path,
        workbook_rels_state,
        "theme",
        &mut inflate_budget,
    ) {
        RelatedPartRead::Present(xml) => parse_theme(&xml),
        RelatedPartRead::MissingRelationship => part_with_budget_indexed(
            &mut zip,
            &parts,
            &normalize_part_target(&workbook_path, "theme/theme1.xml"),
            &mut inflate_budget,
        )
        .map(|xml| parse_theme(&xml))
        .unwrap_or_default(),
        RelatedPartRead::Invalid => ThemeColors {
            source_valid: false,
            ..ThemeColors::default()
        },
    };
    let styles = match workbook_related_part_indexed(
        &mut zip,
        &parts,
        &workbook_path,
        workbook_rels_state,
        "styles",
        &mut inflate_budget,
    ) {
        RelatedPartRead::Present(xml) => parse_styles(&xml, &theme),
        RelatedPartRead::MissingRelationship => part_with_budget_indexed(
            &mut zip,
            &parts,
            &normalize_part_target(&workbook_path, "styles.xml"),
            &mut inflate_budget,
        )
        .map(|xml| parse_styles(&xml, &theme))
        .unwrap_or_default(),
        RelatedPartRead::Invalid => return Err(Error::Zip("invalid styles relationship")),
    };
    let shared = parse_shared_strings(&shared_xml, &theme, &styles.indexed_colors);
    let parsed = parse_workbook_with_limit(&workbook_xml, options.sheet_limit());
    let ParsedWorkbook {
        sheets: sheet_refs,
        date1904,
        structure_protected,
        active_sheet,
        defined_names,
        local_defined_names,
        sheet_defined_names,
    } = parsed;
    if sheet_refs.len() > options.sheet_limit() {
        return Err(Error::Zip("workbook has too many sheets"));
    }
    let properties = parse_doc_properties(
        part_with_budget_indexed(&mut zip, &parts, "docProps/core.xml", &mut inflate_budget)
            .as_deref(),
        part_with_budget_indexed(&mut zip, &parts, "docProps/app.xml", &mut inflate_budget)
            .as_deref(),
    );

    // Per-workbook retained-allocation and metadata budget shared across sheets.
    let mut wb_budget = crate::limits::WorkbookBudget::from_options(options);
    let mut chart_budget = ChartImportBudget::default();
    let mut seen_sheet_parts: HashSet<String> = HashSet::new();
    let mut sheets = Vec::with_capacity(sheet_refs.len().min(options.sheet_limit()));
    let mut active_sheet_mapped = None;
    let mut tab_selected_sheet = None;
    for (
        sheet_idx,
        SheetRef {
            name,
            rid,
            visibility,
        },
    ) in sheet_refs.into_iter().enumerate()
    {
        let relationship = workbook_relationships.as_deref().and_then(|relationships| {
            relationships
                .iter()
                .find(|relationship| relationship.id == rid)
        });
        let path = relationship
            .filter(|relationship| !relationship.external)
            .and_then(|relationship| {
                resolve_internal_relationship_part(&workbook_path, &relationship.target)
            })
            .unwrap_or_default();
        let sheet_type = match relationship.filter(|relationship| {
            !relationship.external
                && resolve_internal_relationship_part(&workbook_path, &relationship.target)
                    .is_some()
        }) {
            None => SheetType::Vba,
            Some(relationship) => match relationship.rel_type.as_deref() {
                // Missing Type remains a compatibility concession, but only
                // for a real, internal, resolvable relationship.
                None => SheetType::WorkSheet,
                Some(rel_type) if relationship_type_matches(rel_type, "worksheet") => {
                    SheetType::WorkSheet
                }
                Some(rel_type) if relationship_type_matches(rel_type, "chartsheet") => {
                    SheetType::ChartSheet
                }
                Some(rel_type) if relationship_type_matches(rel_type, "dialogsheet") => {
                    SheetType::DialogSheet
                }
                Some(rel_type)
                    if relationship_type_matches(rel_type, "macrosheet")
                        || matches!(
                            rel_type,
                            "http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet"
                                | "http://schemas.microsoft.com/office/2006/relationships/xlIntlMacrosheet"
                        ) =>
                {
                    SheetType::MacroSheet
                }
                Some(_) => SheetType::Vba,
            },
        };
        let is_worksheet = sheet_type == SheetType::WorkSheet;
        if is_worksheet && !path.is_empty() && !seen_sheet_parts.insert(path.to_ascii_lowercase()) {
            return Err(Error::Zip("duplicate worksheet part reference"));
        }
        if !options.includes_sheet(&name) {
            continue;
        }
        let out_sheet_idx = sheets.len();
        if active_sheet == Some(sheet_idx) {
            active_sheet_mapped = Some(out_sheet_idx);
        }
        let parsed_sheet = if is_worksheet {
            part_raw_with_budget_indexed(&mut zip, &parts, &path, &mut inflate_budget)
                .map(|s| {
                    parse_sheet_bounded(&s, &shared, &styles, &theme, date1904, &mut wb_budget)
                })
                .unwrap_or_default()
        } else {
            ParsedSheet::default()
        };
        let ParsedSheet {
            cells,
            cell_styles,
            direct_cell_formats,
            direct_cell_overlay_table,
            lazy_col_spans,
            lazy_row_styles,
            rich,
            merges,
            hyperlink_refs,
            freeze,
            mut autofilter,
            data_validations,
            cond_formats,
            cond_format_metadata,
            mut page_setup,
            mut print_metadata,
            sparklines,
            tab_color,
            print_gridlines,
            print_headings,
            row_outline,
            col_outline,
            col_widths,
            row_heights,
            automatic_row_height_candidates,
            imported_column_axis_measures,
            imported_row_axis_measures,
            col_formats,
            row_formats,
            hidden_cols,
            hidden_rows,
            default_rows_hidden,
            explicit_visible_rows,
            default_row_height,
            automatic_default_row_height_candidate,
            default_col_width,
            imported_default_row_axis_measure,
            imported_default_column_axis_measure,
            base_col_width,
            defaulted_base_col_width,
            collapsed_rows,
            outline_summary_below,
            outline_summary_right,
            protect,
            protect_options,
            hide_gridlines,
            zoom,
            show_headers,
            right_to_left,
            tab_selected,
            style_limit_losses,
        } = parsed_sheet;
        let ooxml_implicit_col_width = if !is_worksheet || default_col_width.is_some() {
            OoxmlImplicitColumnWidth::None
        } else if let Some(chars) = base_col_width {
            OoxmlImplicitColumnWidth::BaseCharacters(chars)
        } else {
            OoxmlImplicitColumnWidth::ApplicationDefault
        };
        let ooxml_implicit_row_height = if is_worksheet && default_row_height.is_none() {
            OoxmlImplicitRowHeight::XlsxApplicationDefault
        } else {
            OoxmlImplicitRowHeight::None
        };
        let default_hidden_row_exceptions =
            (is_worksheet && default_rows_hidden).then_some(explicit_visible_rows);
        if tab_selected && tab_selected_sheet.is_none() {
            tab_selected_sheet = Some(out_sheet_idx);
        }
        // The worksheet rels (`xl/worksheets/_rels/sheetN.xml.rels`) carry
        // hyperlink URLs, comments, tables, and drawing references. Read and
        // parse the part once per sheet and reuse the parsed list everywhere.
        let sheet_rels_xml = is_worksheet
            .then(|| {
                part_with_budget_indexed(
                    &mut zip,
                    &parts,
                    &sheet_rels_path(&path),
                    &mut inflate_budget,
                )
            })
            .flatten();
        let sheet_rels_nonempty = sheet_rels_xml
            .as_deref()
            .filter(|xml| !xml.trim().is_empty());
        let sheet_relationships = sheet_rels_nonempty.and_then(parse_ooxml_relationships);
        let sheet_rels_state =
            sheet_rels_nonempty.map(|_| sheet_relationships.as_deref().ok_or(()));
        let read_hyperlinks =
            if hyperlink_refs.is_empty() {
                Vec::new()
            } else {
                let mut rel_map: HashMap<&str, &str> = HashMap::new();
                if let Some(relationships) = sheet_relationships.as_deref() {
                    for relationship in relationships {
                        if relationship.rel_type.as_deref().is_some_and(|rel_type| {
                            relationship_type_matches(rel_type, "hyperlink")
                        }) {
                            rel_map
                                .entry(relationship.id.as_str())
                                .or_insert(relationship.target.as_str());
                        }
                    }
                }
                let mut resolved = Vec::new();
                for (row, col, rid) in hyperlink_refs {
                    if let Some(&target) = rel_map.get(rid.as_str()) {
                        let target = crate::limits::truncate_utf8(
                            target.to_string(),
                            crate::limits::MAX_HYPERLINK_URL_BYTES,
                        );
                        let extra = target.len().saturating_sub(rid.len());
                        if wb_budget.charge_metadata(extra) {
                            resolved.push((row, col, target));
                        }
                    }
                }
                resolved
            };
        // Resolve a `comments{N}.xml` part (relationship Type `.../comments`) and
        // parse it into the authoring `comments` storage (round-trip friendly).
        let comments = sheet_relationships
            .as_deref()
            .and_then(comments_target_from_rels)
            .map(|target| normalize_part_target(&path, &target))
            .and_then(|p| part_with_budget_indexed(&mut zip, &parts, &p, &mut inflate_budget))
            .map(|s| parse_comments_bounded(&s, &mut wb_budget))
            .unwrap_or_default();
        // Resolve every unique `table{N}.xml` part (relationship Type `.../table`)
        // and parse each into the authoring `tables` storage (round-trip friendly).
        let mut seen_table_paths: HashSet<String> = HashSet::new();
        let mut parsed_tables = Vec::new();
        for target in sheet_relationships
            .as_deref()
            .map(table_targets_from_rels)
            .unwrap_or_default()
        {
            let part_path = normalize_part_target(&path, &target);
            if part_path.is_empty() || !seen_table_paths.insert(part_path.to_ascii_lowercase()) {
                continue;
            }
            let Some(xml) =
                part_with_budget_indexed(&mut zip, &parts, &part_path, &mut inflate_budget)
            else {
                continue;
            };
            let Some(parsed_table) = parse_table(&xml) else {
                continue;
            };
            let cost = crate::limits::table_cost(
                &parsed_table.table.name,
                &parsed_table.table.columns,
                parsed_table.table.style.as_deref(),
            );
            if !wb_budget.try_push_table(parsed_table.table.columns.len(), cost) {
                break;
            }
            parsed_tables.push(parsed_table);
        }
        let ResolvedTables {
            tables,
            table_header_formats,
            table_region_formats,
            style_losses: table_style_losses,
        } = resolve_table_styles(parsed_tables, &styles, &theme);
        let (images, charts, drawing_metadata, mut drawing_losses) = read_sheet_drawings_bounded(
            &mut zip,
            &parts,
            &path,
            sheet_rels_state,
            &theme,
            &mut chart_budget,
            &mut wb_budget,
            &mut inflate_budget,
        );
        for loss in table_style_losses {
            add_drawing_loss(&mut drawing_losses, loss.kind, loss.occurrences);
        }
        if style_limit_losses > 0 {
            add_drawing_loss(
                &mut drawing_losses,
                crate::StyleLossKind::LimitExceeded,
                style_limit_losses,
            );
        }
        apply_sheet_defined_names(
            &mut page_setup,
            &mut print_metadata,
            &mut autofilter,
            sheet_defined_names
                .iter()
                .filter(|name| name.local_sheet_id == sheet_idx),
        );
        sheets.push(Sheet {
            name,
            is_worksheet,
            style_fidelity: StyleFidelity::Partial,
            sheet_type: Some(sheet_type),
            cells,
            cell_styles,
            rich,
            read_merges: merges,
            read_hyperlinks,
            comments,
            tables,
            table_header_formats,
            table_region_formats,
            direct_cell_formats,
            direct_cell_overlay_table,
            lazy_col_spans,
            lazy_row_styles,
            images,
            charts,
            drawing_metadata,
            style_losses: drawing_losses,
            freeze,
            autofilter,
            page_setup,
            print_metadata,
            data_validations,
            cond_formats,
            cond_format_metadata,
            sparklines,
            tab_color,
            print_gridlines,
            print_headings,
            row_outline,
            col_outline,
            col_widths,
            row_heights,
            automatic_row_height_candidates,
            imported_column_axis_measures,
            imported_default_column_axis_measure,
            imported_row_axis_measures,
            imported_default_row_axis_measure,
            col_formats,
            row_formats,
            default_format: styles.cell_styles.first().cloned(),
            hidden_cols,
            hidden_rows,
            default_hidden_row_exceptions,
            default_row_height,
            automatic_default_row_height_candidate,
            default_col_width,
            ooxml_implicit_col_width,
            ooxml_defaulted_base_col_width: defaulted_base_col_width,
            ooxml_implicit_row_height,
            xlsx_normal_font_size_pt: is_worksheet
                .then_some(styles.xlsx_normal_font_size_pt)
                .flatten(),
            collapsed_rows,
            outline_summary_below: outline_summary_below.unwrap_or(true),
            outline_summary_right: outline_summary_right.unwrap_or(true),
            protect,
            protect_options,
            hide_gridlines,
            zoom,
            show_headers,
            right_to_left,
            hidden: visibility == Visibility::Hidden,
            very_hidden: visibility == Visibility::VeryHidden,
            ..Default::default()
        });
    }
    let local_defined_names = if options.selected_sheet_names().is_some() {
        local_defined_names
            .into_iter()
            .filter(|local| sheets.iter().any(|sheet| sheet.name == local.sheet))
            .collect()
    } else {
        local_defined_names
    };
    let resolved_active_sheet = if options.selected_sheet_names().is_some() {
        active_sheet_mapped
            .or(tab_selected_sheet)
            .unwrap_or_default()
    } else {
        active_sheet.or(tab_selected_sheet).unwrap_or_default()
    };
    Ok(Workbook {
        sheets,
        date1904,
        protect_structure: structure_protected,
        active_sheet: resolved_active_sheet,
        text_truncated: wb_budget.is_text_truncated(),
        container_parse_mode: crate::ContainerParseMode::Primary,
        properties,
        defined_names,
        local_defined_names,
        ..Default::default()
    })
}

/// Pre-built O(1) lookup table for ZIP package parts matching `part_index`
/// semantics (exact last-entry-wins, then unique canonical path, then unique
/// ASCII case-insensitive canonical path).
pub(crate) struct ZipPartLookup {
    exact: HashMap<String, usize>,
    canonical: HashMap<String, Option<usize>>,
    canonical_ci: HashMap<String, Option<usize>>,
}

impl ZipPartLookup {
    pub(crate) fn build<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Self {
        let len = zip.len();
        let mut exact = HashMap::with_capacity(len);
        let mut canonical: HashMap<String, Option<usize>> = HashMap::with_capacity(len);
        let mut canonical_ci: HashMap<String, Option<usize>> = HashMap::with_capacity(len);
        for idx in 0..len {
            let Ok(file) = zip.by_index_raw(idx) else {
                continue;
            };
            let name = crate::zipname::entry_name(file.name_raw(), file.flags().as_u16());
            let canon = canonical_part_name(&name);
            let canon_ci = canon.to_ascii_lowercase();
            exact.insert(name.into_owned(), idx);
            canonical
                .entry(canon)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(idx));
            canonical_ci
                .entry(canon_ci)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(idx));
        }
        Self {
            exact,
            canonical,
            canonical_ci,
        }
    }

    pub(crate) fn index(&self, name: &str) -> Option<usize> {
        if let Some(&idx) = self.exact.get(name) {
            return Some(idx);
        }
        let wanted = canonical_part_name(name);
        if let Some(idx) = self.canonical.get(&wanted).copied().flatten() {
            return Some(idx);
        }
        self.canonical_ci
            .get(&wanted.to_ascii_lowercase())
            .copied()
            .flatten()
    }
}

pub(crate) fn part_with_budget_indexed<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    parts: &ZipPartLookup,
    name: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Option<String> {
    let text = part_raw_with_budget_indexed(zip, parts, name, inflate_budget)?;
    crate::xml_reference_work_within_budget(&text).then_some(text)
}

fn part_raw_with_budget_indexed<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    parts: &ZipPartLookup,
    name: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Option<String> {
    let idx = parts.index(name)?;
    let max_part = inflate_budget.max_part();
    inflate_budget.read_string(zip, idx, max_part)
}

/// Read a ZIP entry to a UTF-8 string bounded by both per-part and workbook
/// inflation budgets.
#[cfg(feature = "xlsb")]
pub(crate) fn part_with_budget<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Option<String> {
    let text = part_raw_with_budget(zip, name, inflate_budget)?;
    crate::xml_reference_work_within_budget(&text).then_some(text)
}

#[cfg(feature = "xlsb")]
fn part_raw_with_budget<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Option<String> {
    let idx = part_index(zip, name)?;
    let max_part = inflate_budget.max_part();
    inflate_budget.read_string(zip, idx, max_part)
}

/// Read a ZIP entry to a UTF-8 string, if present. Capped to guard against a
/// zip bomb (a tiny entry that decompresses to gigabytes).
#[cfg(test)]
fn part(zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str) -> Option<String> {
    let text = part_raw(zip, name)?;
    crate::xml_reference_work_within_budget(&text).then_some(text)
}

#[cfg(test)]
fn part_raw(zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str) -> Option<String> {
    const MAX_PART: u64 = 256 << 20; // 256 MiB per entry
    let idx = part_index(zip, name)?;
    let f = zip.by_index(idx).ok()?;
    let mut s = String::new();
    f.take(MAX_PART).read_to_string(&mut s).ok()?;
    Some(s)
}

#[cfg(any(test, feature = "xlsb"))]
pub(crate) fn part_index<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Option<usize> {
    if name.is_ascii() {
        if let Some(idx) = zip.index_for_name(name) {
            return Some(idx);
        }
    } else {
        // ZIP 9 indexes raw bytes. Non-ASCII names must be compared after
        // decoding, with the previous last-entry-wins exact-match behavior.
        for idx in (0..zip.len()).rev() {
            let Ok(file) = zip.by_index_data(idx) else {
                continue;
            };
            if crate::zipname::entry_name(file.name_raw(), file.flags().as_u16()) == name {
                return Some(idx);
            }
        }
    }
    let wanted = canonical_part_name(name);
    if let Some(idx) = unique_part_index(zip, |candidate| canonical_part_name(candidate) == wanted)
    {
        return Some(idx);
    }

    // Real-world producers sometimes vary ASCII case despite OPC part names
    // being case-sensitive. Accept that extension only when it is unambiguous.
    unique_part_index(zip, |candidate| {
        canonical_part_name(candidate).eq_ignore_ascii_case(&wanted)
    })
}

#[cfg(any(test, feature = "xlsb"))]
fn unique_part_index<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    mut matches: impl FnMut(&str) -> bool,
) -> Option<usize> {
    let mut found = None;
    for idx in 0..zip.len() {
        let Ok(file) = zip.by_index_raw(idx) else {
            continue;
        };
        let name = crate::zipname::entry_name(file.name_raw(), file.flags().as_u16());
        if matches(&name) {
            if found.is_some() {
                return None;
            }
            found = Some(idx);
        }
    }
    found
}

fn canonical_part_name(name: &str) -> String {
    name.replace('\\', "/").trim_start_matches('/').to_string()
}

pub(crate) fn office_document_path_indexed<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    parts: &ZipPartLookup,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Result<Option<String>> {
    let Some(root_rels) = part_with_budget_indexed(zip, parts, "_rels/.rels", inflate_budget)
    else {
        return Ok(None);
    };
    match unique_internal_relationship_target(&root_rels, "officeDocument") {
        RelationshipTarget::Missing => Ok(None),
        RelationshipTarget::Internal(target) => resolve_internal_relationship_part("", &target)
            .map(Some)
            .ok_or(Error::Zip("invalid office-document relationship target")),
        RelationshipTarget::Invalid => Err(Error::Zip("invalid office-document relationship")),
    }
}

pub(crate) enum RelatedPartRead {
    MissingRelationship,
    Present(String),
    Invalid,
}

pub(crate) fn workbook_related_part_indexed<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    parts: &ZipPartLookup,
    workbook_path: &str,
    workbook_rels: Option<std::result::Result<&[OoxmlRelationship], ()>>,
    rel_kind: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> RelatedPartRead {
    let target = match workbook_rels {
        None => RelationshipTarget::Missing,
        Some(Err(())) => RelationshipTarget::Invalid,
        Some(Ok(rels)) => unique_internal_relationship_target_in(rels, rel_kind),
    };
    match target {
        RelationshipTarget::Missing => RelatedPartRead::MissingRelationship,
        RelationshipTarget::Internal(target) => {
            let Some(path) = resolve_internal_relationship_part(workbook_path, &target) else {
                return RelatedPartRead::Invalid;
            };
            part_with_budget_indexed(zip, parts, &path, inflate_budget)
                .map_or(RelatedPartRead::Invalid, RelatedPartRead::Present)
        }
        RelationshipTarget::Invalid => RelatedPartRead::Invalid,
    }
}

/// The rels path for a source part: `xl/worksheets/sheet1.xml` →
/// `xl/worksheets/_rels/sheet1.xml.rels`. Splits at the final `/` and inserts
/// the `_rels/` segment before the file name.
pub(crate) fn sheet_rels_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    match path.rfind('/') {
        Some(i) => format!("{}/_rels/{}.rels", &path[..i], &path[i + 1..]),
        None => format!("_rels/{path}.rels"),
    }
}

pub(crate) const MAX_XLSX_COLUMN_INDEX: u16 = 16_383;
pub(crate) const MAX_XLSX_ROW_INDEX: u32 = 1_048_575;
#[inline]
pub(crate) fn local<N: AsRef<[u8]> + ?Sized>(name: &N) -> &[u8] {
    let name = name.as_ref();
    if name.len() <= 1 {
        return name;
    }
    match name.iter().rposition(|&b| b == b':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

const OOXML_CHART_NAMESPACE_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/chart";
const OOXML_CHART_NAMESPACE_STRICT: &str = "http://purl.oclc.org/ooxml/drawingml/chart";
const OOXML_DRAWING_NAMESPACE_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/main";
const OOXML_DRAWING_NAMESPACE_STRICT: &str = "http://purl.oclc.org/ooxml/drawingml/main";
const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

fn chart_element_namespace_is_supported(namespace: &str) -> bool {
    matches!(
        namespace,
        OOXML_CHART_NAMESPACE_TRANSITIONAL
            | OOXML_CHART_NAMESPACE_STRICT
            | OOXML_DRAWING_NAMESPACE_TRANSITIONAL
            | OOXML_DRAWING_NAMESPACE_STRICT
    )
}

fn drawing_element_namespace_is_supported(namespace: &str) -> bool {
    matches!(
        namespace,
        OOXML_DRAWING_NAMESPACE_TRANSITIONAL | OOXML_DRAWING_NAMESPACE_STRICT
    )
}

fn qualified_prefix(name: &[u8]) -> Option<&[u8]> {
    name.iter()
        .position(|byte| *byte == b':')
        .map(|index| &name[..index])
}

/// Validate namespace scoping before any local-name chart pass runs. Extension
/// namespaces and Markup Compatibility branches fail closed because selecting
/// `mc:Choice` versus `mc:Fallback` requires feature negotiation; traversing
/// both would combine mutually exclusive chart semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkupNamespacePolicy {
    Chart,
    DrawingOnly,
}

fn markup_is_supported(xml: &str, policy: MarkupNamespacePolicy) -> bool {
    fn check_element_name(
        element: &quick_xml::events::BytesStart<'_>,
        namespaces: &HashMap<Vec<u8>, String>,
        policy: MarkupNamespacePolicy,
    ) -> bool {
        let element_name = element.name();
        let element_name = element_name.as_ref().as_bytes();
        let element_prefix = qualified_prefix(element_name).unwrap_or_default();
        let element_namespace = namespaces.get(element_prefix).map(String::as_str);
        match policy {
            MarkupNamespacePolicy::Chart => match element_namespace {
                Some(namespace) if chart_element_namespace_is_supported(namespace) => {}
                None if element_prefix.is_empty() => {}
                _ => return false,
            },
            MarkupNamespacePolicy::DrawingOnly => match element_namespace {
                Some(namespace) if drawing_element_namespace_is_supported(namespace) => {}
                _ => return false,
            },
        }
        !matches!(
            local(element_name),
            b"AlternateContent" | b"Choice" | b"Fallback"
        )
    }

    fn check_prefixed_attr(name: &[u8], namespaces: &HashMap<Vec<u8>, String>) -> bool {
        let Some(prefix) = qualified_prefix(name) else {
            return true;
        };
        let Some(namespace) = namespaces.get(prefix) else {
            return false;
        };
        let attribute_local_name = local(name);
        (matches!(
            namespace.as_str(),
            OOXML_RELATIONSHIPS_NAMESPACE_TRANSITIONAL | OOXML_RELATIONSHIPS_NAMESPACE_STRICT
        ) && attribute_local_name == b"id")
            || (namespace == XML_NAMESPACE && attribute_local_name == b"space")
    }

    fn inspect_element(
        element: &quick_xml::events::BytesStart<'_>,
        namespaces: &mut HashMap<Vec<u8>, String>,
        undo_stack: &mut Vec<(Vec<u8>, Option<String>)>,
        policy: MarkupNamespacePolicy,
    ) -> Option<usize> {
        let raw_attrs = element.attributes_raw();
        if !raw_attrs.contains("xmlns") {
            // Fast path: 99%+ of chart/theme elements declare no namespaces;
            // validate syntax, element namespace, and prefixed attributes in
            // one pass with zero heap allocations.
            if !check_element_name(element, namespaces, policy) {
                return None;
            }
            if !raw_attrs.is_empty() {
                for attribute in element.attributes() {
                    let attribute = attribute.ok()?;
                    if !check_prefixed_attr(attribute.key.as_ref().as_bytes(), namespaces) {
                        return None;
                    }
                }
            }
            return Some(0);
        }

        let start_len = undo_stack.len();
        let mut declared = BTreeSet::new();
        let attributes = element
            .attributes()
            .collect::<std::result::Result<Vec<_>, _>>()
            .ok()?;
        for attribute in &attributes {
            let name = attribute.key.as_ref().as_bytes();
            let prefix = if name == b"xmlns" {
                Some(Vec::new())
            } else {
                name.strip_prefix(b"xmlns:").map(<[u8]>::to_vec)
            };
            let Some(prefix) = prefix else {
                continue;
            };
            if !declared.insert(prefix.clone()) {
                return None;
            }
            let value = crate::xmlattr::decode(attribute)?;
            let previous = namespaces.insert(prefix.clone(), value);
            undo_stack.push((prefix, previous));
        }

        if !check_element_name(element, namespaces, policy) {
            return None;
        }

        for attribute in &attributes {
            let name = attribute.key.as_ref().as_bytes();
            if name == b"xmlns" || name.starts_with(b"xmlns:") {
                continue;
            }
            if !check_prefixed_attr(name, namespaces) {
                return None;
            }
        }
        Some(undo_stack.len() - start_len)
    }

    fn restore_namespaces(
        namespaces: &mut HashMap<Vec<u8>, String>,
        undo_stack: &mut Vec<(Vec<u8>, Option<String>)>,
        count: usize,
    ) {
        for _ in 0..count {
            if let Some((prefix, previous)) = undo_stack.pop() {
                if let Some(previous) = previous {
                    namespaces.insert(prefix, previous);
                } else {
                    namespaces.remove(&prefix);
                }
            }
        }
    }

    let mut reader = Reader::from_str(xml);
    let mut namespaces = HashMap::new();
    let mut undo_stack = Vec::new();
    let mut scopes: Vec<usize> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) => {
                let Some(pushed) =
                    inspect_element(&element, &mut namespaces, &mut undo_stack, policy)
                else {
                    return false;
                };
                scopes.push(pushed);
            }
            Ok(Event::Empty(element)) => {
                let Some(pushed) =
                    inspect_element(&element, &mut namespaces, &mut undo_stack, policy)
                else {
                    return false;
                };
                if pushed > 0 {
                    restore_namespaces(&mut namespaces, &mut undo_stack, pushed);
                }
            }
            Ok(Event::End(_)) => {
                let Some(pushed) = scopes.pop() else {
                    return false;
                };
                if pushed > 0 {
                    restore_namespaces(&mut namespaces, &mut undo_stack, pushed);
                }
            }
            Ok(Event::Eof) => return scopes.is_empty(),
            Err(_) => return false,
            _ => {}
        }
    }
}

fn chart_markup_is_supported(xml: &str) -> bool {
    markup_is_supported(xml, MarkupNamespacePolicy::Chart)
}

fn theme_markup_is_supported(xml: &str) -> bool {
    markup_is_supported(xml, MarkupNamespacePolicy::DrawingOnly)
}

pub(crate) fn attr(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    attrs.flatten().find_map(|a| {
        if local(a.key.as_ref()) == key {
            crate::xmlattr::decode(&a)
        } else {
            None
        }
    })
}

fn unique_attr(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
) -> std::result::Result<Option<String>, ()> {
    let mut value = None;
    for attribute in e.attributes() {
        let attribute = attribute.map_err(|_| ())?;
        if local(attribute.key.as_ref()) != key {
            continue;
        }
        if value.is_some() {
            return Err(());
        }
        value = Some(crate::xmlattr::decode(&attribute).ok_or(())?);
    }
    Ok(value)
}

fn unique_parsed_attr<T: std::str::FromStr>(
    e: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
) -> std::result::Result<Option<T>, ()> {
    unique_attr(e, key)?
        .map(|value| value.parse::<T>().map_err(|_| ()))
        .transpose()
}

fn text_of(e: &quick_xml::events::BytesText<'_>) -> String {
    e.as_ref().to_owned()
}

pub(crate) fn with_general_ref_text(reference: &BytesRef<'_>, mut append: impl FnMut(&str)) {
    match reference.resolve_char_ref() {
        Ok(Some(ch)) if is_xml_10_char(ch) => {
            let mut encoded = [0u8; 4];
            append(ch.encode_utf8(&mut encoded));
        }
        Ok(None) => {
            if let Some(value) = quick_xml::escape::resolve_xml_entity(reference.as_ref()) {
                append(value);
                return;
            }
            append_raw_general_ref(reference, append);
        }
        Ok(Some(_)) | Err(_) => append_raw_general_ref(reference, append),
    }
}

fn append_raw_general_ref(reference: &BytesRef<'_>, mut append: impl FnMut(&str)) {
    append("&");
    append(reference.as_ref());
    append(";");
}

fn append_general_ref(out: &mut String, reference: &BytesRef<'_>) {
    with_general_ref_text(reference, |value| out.push_str(value));
}

fn is_xml_10_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}'
    ) || ('\u{10000}'..='\u{10FFFF}').contains(&ch)
}

fn assign_doc_property(props: &mut DocProperties, tag: &[u8], value: String) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let value = value.to_string();
    match tag {
        b"title" => props.title = Some(value),
        b"subject" => props.subject = Some(value),
        b"creator" => props.creator = Some(value),
        b"keywords" => props.keywords = Some(value),
        b"description" => props.description = Some(value),
        b"lastModifiedBy" => props.last_modified_by = Some(value),
        b"created" => props.created = Some(value),
        b"modified" if props.created.is_none() => props.created = Some(value),
        b"Company" => props.company = Some(value),
        _ => {}
    }
}

pub(crate) fn parse_doc_properties(core_xml: Option<&str>, app_xml: Option<&str>) -> DocProperties {
    let mut props = DocProperties::default();
    for xml in [core_xml, app_xml].into_iter().flatten() {
        let mut r = Reader::from_str(xml);
        let mut current: Option<Vec<u8>> = None;
        let mut text = String::new();
        loop {
            match r.read_event() {
                Ok(Event::Start(e)) => {
                    current = Some(local(e.name().as_ref()).to_vec());
                    text.clear();
                }
                Ok(Event::Text(t)) if current.is_some() => text.push_str(&text_of(&t)),
                Ok(Event::GeneralRef(reference)) if current.is_some() => {
                    append_general_ref(&mut text, &reference);
                }
                Ok(Event::End(e)) => {
                    if let Some(tag) = current.take() {
                        if tag.as_slice() == local(e.name().as_ref()) {
                            assign_doc_property(&mut props, &tag, std::mem::take(&mut text));
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }
    props
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SharedString {
    text: String,
    runs: Vec<crate::TextRun>,
}

/// `<sst><si>…<t>text</t>…</si>` — concatenate `<t>` runs within each `<si>`,
/// but skip `<rPh>` (East Asian phonetic / ruby guide) text, which is not part of
/// the displayed string.
fn parse_shared_strings<'a>(
    xml: &'a str,
    theme: &ThemeColors,
    indexed: &[Color],
) -> Vec<SharedString> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut cur = SharedString::default();
    let mut run: Option<crate::TextRun> = None;
    let mut in_si = false;
    let mut in_t = false;
    let mut in_rph = false;
    let mut t_borrowed: Option<&'a str> = None;
    let mut text_element = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => match local(e.name().as_ref()) {
                b"si" => {
                    in_si = true;
                    cur = SharedString::default();
                }
                b"r" if in_si && !in_rph => run = Some(crate::TextRun::default()),
                b"rPh" => in_rph = true,
                b"t" => {
                    in_t = true;
                    t_borrowed = None;
                    text_element.clear();
                }
                b"rFont" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.name = attr(&e, b"val")
                            .filter(|name| name.len() <= crate::limits::MAX_FONT_NAME_BYTES);
                    }
                }
                b"sz" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.size_pt = attr(&e, b"val")
                            .and_then(|value| value.parse::<f32>().ok())
                            .map(|value| value.round().clamp(1.0, f32::from(u16::MAX)) as u16);
                    }
                }
                b"color" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.color = color_attr(&e, theme, indexed);
                    }
                }
                b"b" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.bold = true;
                    }
                }
                b"i" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.italic = true;
                    }
                }
                b"u" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.underline = true;
                    }
                }
                b"strike" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.strikethrough = true;
                    }
                }
                b"vertAlign" if run.is_some() => {
                    if let Some(run) = run.as_mut() {
                        run.font.script = match attr(&e, b"val").as_deref() {
                            Some("superscript") => FormatScript::Superscript,
                            Some("subscript") => FormatScript::Subscript,
                            _ => FormatScript::None,
                        };
                    }
                }
                _ => {}
            },
            // A self-closing `<si/>` is an empty string — it must still occupy an
            // index slot, or every later shared-string reference shifts.
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"si" => {
                out.push(SharedString::default());
            }
            Ok(Event::Empty(e)) if in_si && run.is_some() => {
                let Some(crate::TextRun { font, .. }) = run.as_mut() else {
                    continue;
                };
                match local(e.name().as_ref()) {
                    b"rFont" => {
                        font.name = attr(&e, b"val")
                            .filter(|name| name.len() <= crate::limits::MAX_FONT_NAME_BYTES);
                    }
                    b"sz" => {
                        font.size_pt = attr(&e, b"val")
                            .and_then(|value| value.parse::<f32>().ok())
                            .map(|value| value.round().clamp(1.0, f32::from(u16::MAX)) as u16);
                    }
                    b"color" => font.color = color_attr(&e, theme, indexed),
                    b"b" => font.bold = true,
                    b"i" => font.italic = true,
                    b"u" => font.underline = true,
                    b"strike" => font.strikethrough = true,
                    b"vertAlign" => {
                        font.script = match attr(&e, b"val").as_deref() {
                            Some("superscript") => FormatScript::Superscript,
                            Some("subscript") => FormatScript::Subscript,
                            _ => FormatScript::None,
                        };
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"si" => {
                    in_si = false;
                    out.push(std::mem::take(&mut cur));
                }
                b"r" if run.is_some() => {
                    let Some(completed) = run.take() else {
                        continue;
                    };
                    if !completed.text.is_empty()
                        && cur.runs.len() < crate::limits::MAX_RICH_RUNS_PER_CELL
                    {
                        cur.runs.push(completed);
                    }
                }
                b"rPh" => in_rph = false,
                b"t" => {
                    if in_si && in_t && !in_rph {
                        let raw = t_borrowed.take().unwrap_or(text_element.as_str());
                        let text = crate::xstring::decode(raw);
                        if cur.text.is_empty() && run.is_none() {
                            match text {
                                std::borrow::Cow::Borrowed(s) => cur.text = s.to_owned(),
                                std::borrow::Cow::Owned(s) => cur.text = s,
                            }
                        } else {
                            cur.text.push_str(&text);
                            if let Some(run) = run.as_mut() {
                                run.text.push_str(&text);
                            }
                        }
                    }
                    in_t = false;
                    t_borrowed = None;
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_si && in_t && !in_rph => {
                // Fast path: borrow the single text chunk directly when it has
                // no CR characters needing XML 1.0 line-ending normalization.
                if t_borrowed.is_none() && text_element.is_empty() {
                    match t.into_inner() {
                        std::borrow::Cow::Borrowed(s) if !s.as_bytes().contains(&b'\r') => {
                            t_borrowed = Some(s);
                        }
                        other => {
                            let bt = quick_xml::events::BytesText::from_escaped(other);
                            text_element.push_str(&bt.xml10_content());
                        }
                    }
                } else {
                    if let Some(prev) = t_borrowed.take() {
                        text_element.push_str(prev);
                    }
                    text_element.push_str(&t.xml10_content());
                }
            }
            Ok(Event::GeneralRef(reference)) if in_si && in_t && !in_rph => {
                if let Some(prev) = t_borrowed.take() {
                    text_element.push_str(prev);
                }
                append_general_ref(&mut text_element, &reference);
            }
            Ok(Event::CData(t)) if in_si && in_t && !in_rph => {
                if let Some(prev) = t_borrowed.take() {
                    text_element.push_str(prev);
                }
                text_element.push_str(&t.xml10_content());
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// Read a ZIP entry to a UTF-8 string bounded by the workbook inflation budget
/// (shared with the `.xlsb` reader).
#[cfg(feature = "xlsb")]
pub(crate) fn part_str_with_budget<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    inflate_budget: &mut crate::ziputil::ZipInflateBudget,
) -> Option<String> {
    part_with_budget(zip, name, inflate_budget)
}

/// `xl/_rels/workbook.xml.rels`: `<Relationship Id Target/>`. Shared with `.xlsb`.
#[cfg(test)]
pub(crate) fn parse_rels(xml: &str) -> HashMap<String, String> {
    parse_ooxml_relationships(xml)
        .unwrap_or_default()
        .into_iter()
        .map(|relationship| (relationship.id, relationship.target))
        .collect()
}

/// Resolve a rels `Target` (relative to the source part's directory) to a ZIP
/// part path. A leading `/` is workbook-root-absolute; otherwise the target is
/// relative to the directory of `base` (the worksheet path), resolving any
/// leading `../` segments. Excess parent segments clamp at the package root
/// under RFC 3986 section 5.2.4. E.g. base `xl/worksheets/sheet1.xml` + target
/// `../comments1.xml` → `xl/comments1.xml`.
pub(crate) fn normalize_part_target(base: &str, target: &str) -> String {
    resolve_internal_relationship_part(base, target).unwrap_or_default()
}

fn attr_true(value: &str) -> bool {
    value == "1" || value.eq_ignore_ascii_case("true")
}

fn attr_false(value: &str) -> bool {
    value == "0" || value.eq_ignore_ascii_case("false")
}

fn parse_bool_attr(value: &str) -> Option<bool> {
    if attr_true(value) {
        Some(true)
    } else if attr_false(value) {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
