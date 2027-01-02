//! Cell value, formula, append, and range-clear mutations.

use crate::write::xml::{a1, esc_text, num_str};
use crate::xmltree::{NodeId, XmlTree};
use crate::{Cell, Error, Result};

use super::{
    invalidate_calc_chain, newly_touched, peek_part_tree, remember_edited_part,
    validate_edit_cell_text, validate_xml_value, workbook_path, worksheet_path, Spreadsheet,
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_EDIT_RANGE_CELLS: u64 = 10_000;
type EditRange = (u32, u16, u32, u16);

#[derive(Default)]
struct SharedFormulaGroup {
    reference: Option<EditRange>,
    members: Option<EditRange>,
}

impl Spreadsheet {
    /// Replace a nonempty rectangular cell range in one package transaction.
    ///
    /// The range starts at the zero-based row and column. `Some` writes a typed
    /// value; `None` clears only value/formula content, retaining cell metadata.
    /// At most 10,000 cells and 1 MiB of aggregate UTF-8 text are accepted. Ragged
    /// rows, invalid values, grid overflow, ambiguous targets, and merged-cell
    /// interiors are rejected without changing the package. Shared or array
    /// formula groups may only be replaced in their entirety. Formula values must
    /// carry explicit caches; this method does not evaluate formulas. Styles,
    /// unrelated parts, and the parsed workbook view are preserved.
    pub fn set_cell_range_values(
        &mut self,
        sheet_name: &str,
        start_row: u32,
        start_col: u16,
        values: &[Vec<Option<Cell>>],
    ) -> Result<()> {
        self.ensure_editable()?;
        let columns = values.first().map_or(0, Vec::len);
        if columns == 0
            || values.len().saturating_mul(columns) as u64 > MAX_EDIT_RANGE_CELLS
            || values.iter().any(|row| row.len() != columns)
        {
            return Err(Error::Zip(
                "cell range must be rectangular and contain 1 to 10000 cells",
            ));
        }
        let last_row = u64::from(start_row) + values.len() as u64 - 1;
        let last_col = u64::from(start_col) + columns as u64 - 1;
        if last_row > 1_048_575 || last_col > 16_383 {
            return Err(Error::Zip("cell range is outside the Excel grid"));
        }
        let mut text_bytes = 0_usize;
        for value in values.iter().flatten().flatten() {
            validate_edit_cell_value(value)?;
            text_bytes = text_bytes.saturating_add(edit_value_text_bytes(value));
            if text_bytes > 1 << 20 {
                return Err(Error::Zip("cell range text exceeds 1 MiB"));
            }
        }
        let package = self.package.as_ref().ok_or(Error::MissingWorkbook)?;
        let mut names = BTreeSet::new();
        for name in &self.workbook.sheets {
            if !names.insert(name.name.to_ascii_lowercase()) {
                return Err(Error::Zip("cell range requires unambiguous sheet names"));
            }
        }
        let path = worksheet_path(package, sheet_name)?;
        let range = (start_row, start_col, last_row as u32, last_col as u16);
        peek_part_tree(package, &path, Error::MissingWorkbook, |tree| {
            validate_range_targets(tree, range)
        })?;
        self.mutate_atomic(|candidate| {
            let package = candidate.package.as_mut().ok_or(Error::MissingWorkbook)?;
            let before = package.touched_parts();
            let tree = package.part_tree_mut(&path)?;
            let dimension = if values.iter().flatten().any(Option::is_some) {
                sml_dimension_to_omit(tree)?
            } else {
                None
            };
            sml_edit_cell_range(tree, start_row, start_col, values)?;
            sml_omit_dimension(tree, dimension)?;
            for part in newly_touched(&before, package) {
                remember_edited_part(&mut candidate.edited_parts, part);
            }
            for part in invalidate_calc_chain(package)? {
                remember_edited_part(&mut candidate.edited_parts, part);
            }
            Ok(())
        })
    }

    /// Set a worksheet cell in the retained OOXML package.
    ///
    /// The parsed [`crate::Workbook`] view is intentionally not mutated; reopen the
    /// saved bytes to observe edited values through read APIs. A cell within a
    /// shared or array formula group can only be replaced if it is the entire
    /// group; use [`Spreadsheet::set_cell_range_values`] for larger groups.
    pub fn set_cell_value(
        &mut self,
        sheet_name: &str,
        row: u32,
        col: u16,
        value: Cell,
    ) -> Result<()> {
        if row > 1_048_575 || col > 16_383 {
            return Err(Error::Zip("cell is outside the Excel grid"));
        }
        validate_edit_cell_value(&value)?;
        let sheet_name = sheet_name.to_string();
        self.mutate_atomic(move |candidate| {
            candidate.set_cell_value_in_place(&sheet_name, row, col, &value)
        })
    }

    /// Refresh caches of up to 10,000 distinct formula cells in one transaction.
    ///
    /// Each tuple contains a sheet name, zero-based row and column, and typed
    /// scalar cached value. Coordinates, unambiguous sheet names, existing formula
    /// targets, duplicates, and cell-value limits are validated before mutation.
    /// Original formula nodes, including shared/array attributes and source text,
    /// are preserved. A failed update or final serialization leaves the retained
    /// package and edited-part list unchanged. This method does not evaluate cells.
    /// The parsed workbook view is unchanged until the saved bytes are reopened.
    pub fn set_formula_cached_values(&mut self, updates: &[(&str, u32, u16, Cell)]) -> Result<()> {
        self.ensure_editable()?;
        if updates.len() as u64 > MAX_EDIT_RANGE_CELLS {
            return Err(Error::Zip("cell update batch exceeds 10000 cells"));
        }
        let package = self.package.as_ref().ok_or(Error::Zip(
            "spreadsheet is read-only for package-preserving edit",
        ))?;
        if updates.is_empty() {
            return Ok(());
        }
        peek_part_tree(
            package,
            &workbook_path(package),
            Error::MissingWorkbook,
            |tree| {
                let root = tree.root_element().ok_or(Error::MissingWorkbook)?;
                let sheets = tree
                    .child_by_name(root, b"sheets")
                    .ok_or(Error::MissingWorkbook)?;
                let mut names = BTreeSet::new();
                for &sheet in tree.children_of(sheets) {
                    if let Some(name) = tree.attr_value(sheet, b"name") {
                        if !names.insert(name.to_ascii_lowercase()) {
                            return Err(Error::Zip(
                                "formula cache batch requires unambiguous sheet names",
                            ));
                        }
                    }
                }
                Ok(())
            },
        )?;
        let mut sheet_paths: BTreeMap<&str, String> = BTreeMap::new();
        let mut targets: BTreeMap<String, BTreeMap<(u32, u16), usize>> = BTreeMap::new();
        for (index, (sheet_name, row, col, value)) in updates.iter().enumerate() {
            if *row > 1_048_575 || *col > 16_383 {
                return Err(Error::Zip("cell is outside the Excel grid"));
            }
            if matches!(value, Cell::Formula { .. }) {
                return Err(Error::Zip("formula cache must be a scalar cell value"));
            }
            validate_edit_cell_value(value)?;
            let path = match sheet_paths.entry(*sheet_name) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(worksheet_path(package, sheet_name)?)
                }
            };
            if targets
                .entry(path.clone())
                .or_default()
                .insert((*row, *col), index)
                .is_some()
            {
                return Err(Error::Zip("cell update batch contains a duplicate target"));
            }
        }
        for (path, requested) in &targets {
            peek_part_tree(package, path, Error::MissingWorkbook, |tree| {
                sml_formula_cache_targets(tree, requested).map(|_| ())
            })?;
        }
        self.mutate_atomic(|candidate| {
            let package = candidate.package.as_mut().ok_or(Error::MissingWorkbook)?;
            let before = package.touched_parts();
            for (path, requested) in &targets {
                let tree = package.part_tree_mut(path)?;
                for (index, cell) in sml_formula_cache_targets(tree, requested)? {
                    sml_set_formula_cached_value(tree, cell, &updates[index].3)?;
                }
            }
            for part in newly_touched(&before, package) {
                remember_edited_part(&mut candidate.edited_parts, part);
            }
            for part in invalidate_calc_chain(package)? {
                remember_edited_part(&mut candidate.edited_parts, part);
            }
            Ok(())
        })
    }

    fn set_cell_value_in_place(
        &mut self,
        sheet_name: &str,
        row: u32,
        col: u16,
        value: &Cell,
    ) -> Result<()> {
        self.ensure_editable()?;
        let package = self.package.as_mut().ok_or(Error::Zip(
            "spreadsheet is read-only for package-preserving edit",
        ))?;
        let path = worksheet_path(package, sheet_name)?;
        peek_part_tree(package, &path, Error::MissingWorkbook, |tree| {
            validate_range_targets(tree, (row, col, row, col))
        })?;
        let before = package.touched_parts();
        let tree = package.part_tree_mut(&path)?;
        let dimension = sml_dimension_to_omit(tree)?;
        sml_edit_cell(tree, row, col, value)?;
        sml_omit_dimension(tree, dimension)?;
        for touched in newly_touched(&before, package) {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        for touched in invalidate_calc_chain(package)? {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        Ok(())
    }

    /// Set a worksheet formula and cached value in the retained OOXML package.
    pub fn set_cell_formula(
        &mut self,
        sheet_name: &str,
        row: u32,
        col: u16,
        formula: impl AsRef<str>,
        cached: impl Into<Cell>,
    ) -> Result<()> {
        self.set_cell_value(
            sheet_name,
            row,
            col,
            Cell::Formula {
                formula: formula.as_ref().trim_start_matches('=').to_string(),
                cached: Box::new(cached.into()),
            },
        )
    }

    /// Clear a worksheet cell's value or formula while retaining its style and
    /// other non-value cell metadata.
    ///
    /// Unlike [`Spreadsheet::clear_range`], this keeps the existing `<c>` node
    /// and removes only its value representation. A missing or already blank
    /// cell is left untouched. A shared or array formula group may only be
    /// cleared in its entirety.
    pub fn clear_cell_value(&mut self, sheet_name: &str, row: u32, col: u16) -> Result<()> {
        if row > 1_048_575 || col > 16_383 {
            return Err(Error::Zip("cell is outside the Excel grid"));
        }
        let sheet_name = sheet_name.to_string();
        self.mutate_atomic(move |candidate| {
            candidate.clear_cell_value_in_place(&sheet_name, row, col)
        })
    }

    fn clear_cell_value_in_place(&mut self, sheet_name: &str, row: u32, col: u16) -> Result<()> {
        self.ensure_editable()?;
        let package = self.package.as_mut().ok_or(Error::Zip(
            "spreadsheet is read-only for package-preserving edit",
        ))?;
        let path = worksheet_path(package, sheet_name)?;
        let has_value = peek_part_tree(
            package,
            &path,
            Error::Zip("worksheet XML is missing"),
            |tree| {
                validate_range_targets(tree, (row, col, row, col))?;
                Ok(sml_cell_has_value(tree, row, col))
            },
        )?;
        if !has_value {
            return Ok(());
        }

        let before = package.touched_parts();
        let tree = package.part_tree_mut(&path)?;
        sml_clear_cell_value(tree, row, col)?;
        for touched in newly_touched(&before, package) {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        for touched in invalidate_calc_chain(package)? {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        Ok(())
    }

    /// Append one row of cells to the target worksheet XML part.
    ///
    /// Returns the appended zero-based row index. Text is written as inline
    /// strings, matching [`Spreadsheet::set_cell_value`].
    pub fn append_row<I>(&mut self, sheet_name: &str, values: I) -> Result<u32>
    where
        I: IntoIterator<Item = Cell>,
    {
        let values: Vec<Cell> = values.into_iter().collect();
        if values.len() > 16_384 {
            return Err(Error::Zip("row is outside the Excel grid"));
        }
        for value in &values {
            validate_edit_cell_value(value)?;
        }
        let sheet_name = sheet_name.to_string();
        self.mutate_atomic(move |candidate| candidate.append_row_in_place(&sheet_name, &values))
    }

    fn append_row_in_place(&mut self, sheet_name: &str, values: &[Cell]) -> Result<u32> {
        self.ensure_editable()?;
        let package = self.package.as_mut().ok_or(Error::Zip(
            "spreadsheet is read-only for package-preserving edit",
        ))?;
        let path = worksheet_path(package, sheet_name)?;
        // Compute the append row from a read-only peek *before* promoting the
        // part for editing: if the bounds check below fails, the part must
        // stay completely untouched (no promotion, no `touched`/re-serialize),
        // matching the read-then-validate-then-mutate ordering the old
        // string-splicing code got for free by only calling `replace_part`
        // after every fallible step succeeded.
        let row = peek_part_tree(
            package,
            &path,
            Error::Zip("worksheet XML is missing"),
            |tree| Ok(sml_next_append_row(tree)),
        )?;
        if row > 1_048_575 {
            return Err(Error::Zip("row is outside the Excel grid"));
        }
        if !values.is_empty() {
            peek_part_tree(package, &path, Error::MissingWorkbook, |tree| {
                validate_range_targets(tree, (row, 0, row, values.len() as u16 - 1))
            })?;
        }
        let before = package.touched_parts();
        let tree = package.part_tree_mut(&path)?;
        let dimension = if values.is_empty() {
            None
        } else {
            sml_dimension_to_omit(tree)?
        };
        for (col, value) in values.iter().enumerate() {
            sml_edit_cell(tree, row, col as u16, value)?;
        }
        sml_omit_dimension(tree, dimension)?;
        for touched in newly_touched(&before, package) {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        for touched in invalidate_calc_chain(package)? {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        Ok(row)
    }

    /// Clear cells in an inclusive target range. Shared and array formula groups
    /// may only be cleared in their entirety.
    pub fn clear_range(
        &mut self,
        sheet_name: &str,
        start_row: u32,
        start_col: u16,
        end_row: u32,
        end_col: u16,
    ) -> Result<()> {
        let row0 = start_row.min(end_row);
        let row1 = start_row.max(end_row);
        let col0 = start_col.min(end_col);
        let col1 = start_col.max(end_col);
        if row1 > 1_048_575 || col1 > 16_383 {
            return Err(Error::Zip("range is outside the Excel grid"));
        }
        let row_count = row1.saturating_sub(row0).saturating_add(1) as u64;
        let col_count = u64::from(col1.saturating_sub(col0).saturating_add(1));
        if row_count.saturating_mul(col_count) > MAX_EDIT_RANGE_CELLS {
            return Err(Error::Zip("range is too large for package-preserving edit"));
        }

        let sheet_name = sheet_name.to_string();
        self.mutate_atomic(move |candidate| {
            candidate.clear_range_in_place(&sheet_name, row0, col0, row1, col1)
        })
    }

    fn clear_range_in_place(
        &mut self,
        sheet_name: &str,
        row0: u32,
        col0: u16,
        row1: u32,
        col1: u16,
    ) -> Result<()> {
        self.ensure_editable()?;
        let package = self.package.as_mut().ok_or(Error::Zip(
            "spreadsheet is read-only for package-preserving edit",
        ))?;
        let path = worksheet_path(package, sheet_name)?;
        peek_part_tree(package, &path, Error::MissingWorkbook, |tree| {
            validate_range_targets(tree, (row0, col0, row1, col1))
        })?;
        let before = package.touched_parts();
        let tree = package.part_tree_mut(&path)?;
        for row in row0..=row1 {
            for col in col0..=col1 {
                sml_clear_cell(tree, row, col)?;
            }
        }
        for touched in newly_touched(&before, package) {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        for touched in invalidate_calc_chain(package)? {
            remember_edited_part(&mut self.edited_parts, touched);
        }
        Ok(())
    }
}

/// Plan omission once per value-writing operation, rather than per cell.
/// ECMA-376 18.3.1.35: the optional dimension includes styled/blank cells too,
/// so rebuilding it from parsed values could understate the used range.
/// https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.spreadsheet.sheetdimension
fn sml_dimension_to_omit(tree: &XmlTree) -> Result<Option<(NodeId, NodeId)>> {
    const MAIN: &[u8] = b"http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const STRICT: &[u8] = b"http://purl.oclc.org/ooxml/spreadsheetml/main";

    let root = tree.root_element().ok_or(Error::MissingWorkbook)?;
    // Borrow only root namespace declarations. Lookup remains bounded even
    // when many foreign dimension aliases share a root with many attributes.
    let mut namespaces = BTreeMap::<&[u8], &[u8]>::new();
    if let Some(attrs) = tree.attributes(root) {
        for (name, value) in attrs {
            let prefix = if name == b"xmlns" {
                b"".as_slice()
            } else if let Some(prefix) = name.strip_prefix(b"xmlns:") {
                prefix
            } else {
                continue;
            };
            namespaces.entry(prefix).or_insert(value);
        }
    }
    // Preserve the editor's existing bare-worksheet compatibility. An empty
    // namespace reset beneath a namespaced worksheet is foreign content.
    let bare_root = tree.element_name(root) == Some(b"worksheet")
        && namespaces
            .get(b"".as_slice())
            .is_none_or(|uri| uri.is_empty());
    let mut dimension = None;
    for &child in tree.children_of(root) {
        let Some(name) = tree.element_name(child) else {
            continue;
        };
        let (prefix, local) = match name.iter().position(|&byte| byte == b':') {
            Some(colon) => (&name[..colon], &name[colon + 1..]),
            None => (b"".as_slice(), name),
        };
        if local != b"dimension" {
            continue;
        }
        let namespace = tree
            .attributes(child)
            .and_then(|attrs| {
                attrs.iter().find_map(|(key, value)| {
                    let declares_prefix = if prefix.is_empty() {
                        key == b"xmlns"
                    } else {
                        key.strip_prefix(b"xmlns:") == Some(prefix)
                    };
                    declares_prefix.then_some(value.as_slice())
                })
            })
            .or_else(|| namespaces.get(prefix).copied());
        let recognized = matches!(namespace, Some(MAIN | STRICT))
            || (prefix.is_empty() && bare_root && namespace.is_none_or(|uri| uri.is_empty()));
        if recognized {
            if dimension.is_some() {
                return Err(Error::Zip("worksheet contains duplicate dimensions"));
            }
            dimension = Some((root, child));
        }
    }
    Ok(dimension)
}

fn sml_omit_dimension(tree: &mut XmlTree, dimension: Option<(NodeId, NodeId)>) -> Result<()> {
    if let Some((root, child)) = dimension {
        tree.remove_child(root, child)?;
    }
    Ok(())
}

fn validate_formula_cached_value(value: &Cell) -> Result<()> {
    match value {
        Cell::Text(text) => validate_edit_cell_text(text),
        Cell::Error(error) => validate_xml_value(
            error,
            "formula cached error contains invalid XML characters",
        ),
        Cell::Number(number) | Cell::Date(number) if !number.is_finite() => {
            Err(Error::Zip("formula cached numeric value must be finite"))
        }
        Cell::Formula { .. } => Err(Error::Zip(
            "formula cached value cannot contain another formula",
        )),
        Cell::Number(_) | Cell::Date(_) | Cell::Bool(_) => Ok(()),
    }
}

fn edit_value_text_bytes(value: &Cell) -> usize {
    match value {
        Cell::Text(text) | Cell::Error(text) => text.len(),
        Cell::Formula { formula, cached } => {
            formula.len().saturating_add(edit_value_text_bytes(cached))
        }
        _ => 0,
    }
}

fn validate_range_targets(tree: &XmlTree, range: (u32, u16, u32, u16)) -> Result<()> {
    let root = tree.root_element().ok_or(Error::MissingWorkbook)?;
    if let Some(merges) = tree.child_by_name(root, b"mergeCells") {
        for &merge in tree.children_of(merges) {
            if tree.element_name(merge).is_none() {
                continue;
            }
            let (r0, c0, r1, c1) = tree
                .attr_value(merge, b"ref")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(super::selection::parse_a1_range)
                .ok_or(Error::Zip(
                    "cell range cannot edit malformed merged metadata",
                ))?;
            let first_row = r0.max(range.0);
            let first_col = c0.max(range.1);
            let last_row = r1.min(range.2);
            let last_col = c1.min(range.3);
            if first_row <= last_row
                && first_col <= last_col
                && (first_row != r0 || first_col != c0 || last_row != r0 || last_col != c0)
            {
                return Err(Error::Zip("cell range includes a merged-cell interior"));
            }
        }
    }
    validate_formula_group_replacement(tree, range)
}

fn validate_source_targets(tree: &XmlTree, data: NodeId, range: EditRange) -> Result<()> {
    let mut targets = BTreeSet::new();
    let mut target_rows = BTreeSet::new();
    let mut next_row = 0;
    for &row in tree.children_of(data) {
        let source_row = sml_row_ref(tree, row);
        let row_index = source_row.and_then(|row| row.checked_sub(1));
        let inferred_row = row_index.or_else(|| {
            (tree.element_name(row).map(super::local) == Some(b"row")).then_some(next_row)
        });
        if tree.element_name(row).map(super::local) == Some(b"row") {
            next_row = inferred_row.unwrap_or(next_row).saturating_add(1);
        }
        let target_row = inferred_row.is_some_and(|index| index >= range.0 && index <= range.2);
        // The reader can infer omitted references, but the editor locates
        // explicit ones. Never approve a group edit that cannot reach its cells.
        if target_row && row_index.is_none() {
            return Err(Error::Zip("cell range contains an ambiguous source row"));
        }
        if let Some(index) = source_row.and_then(|row| row.checked_sub(1)) {
            if index >= range.0 && index <= range.2 && !target_rows.insert(index) {
                return Err(Error::Zip("cell range contains an ambiguous source row"));
            }
        }
        for &cell in tree.children_of(row) {
            let coordinate = tree
                .attr_value(cell, b"r")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(super::selection::parse_a1_cell);
            if target_row
                && tree.element_name(cell).map(super::local) == Some(b"c")
                && coordinate.is_none()
            {
                return Err(Error::Zip("cell range contains an ambiguous source target"));
            }
            if let Some(coordinate) = coordinate {
                if coordinate.0 >= range.0
                    && coordinate.0 <= range.2
                    && coordinate.1 >= range.1
                    && coordinate.1 <= range.3
                    && (source_row != Some(coordinate.0 + 1)
                        || tree.attr_value(cell, b"r")
                            != Some(a1(coordinate.0, coordinate.1).as_bytes())
                        || !targets.insert(coordinate))
                {
                    return Err(Error::Zip("cell range contains an ambiguous source target"));
                }
            }
        }
    }
    Ok(())
}

fn range_contains(outer: EditRange, inner: EditRange) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && outer.2 >= inner.2 && outer.3 >= inner.3
}

fn formula_nodes(tree: &XmlTree, data: NodeId) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
    tree.children_of(data)
        .iter()
        .flat_map(move |&row| tree.children_of(row))
        .flat_map(move |&cell| {
            tree.children_of(cell).iter().filter_map(move |&formula| {
                (tree.element_name(formula).map(super::local) == Some(b"f"))
                    .then_some((cell, formula))
            })
        })
}

fn formula_reference(tree: &XmlTree, formula: NodeId) -> Result<Option<EditRange>> {
    tree.attr_value(formula, b"ref")
        .map(|reference| {
            std::str::from_utf8(reference)
                .ok()
                .and_then(super::selection::parse_a1_range)
                .ok_or(Error::Zip(
                    "cell edit cannot resolve formula group metadata",
                ))
        })
        .transpose()
}

fn shared_formula_index(tree: &XmlTree, formula: NodeId) -> Option<u32> {
    std::str::from_utf8(tree.attr_value(formula, b"si")?)
        .ok()?
        .parse()
        .ok()
}

/// ECMA-376 §18.3.1.40: shared followers depend on the master's `si` and `ref`;
/// array followers need not contain `<f>` at all. Replacing only part of either
/// group would leave formula state that cannot be reconstructed on reopen.
fn validate_formula_group_replacement(tree: &XmlTree, range: EditRange) -> Result<()> {
    let root = tree.root_element().ok_or(Error::MissingWorkbook)?;
    let mut data_nodes = tree
        .children_of(root)
        .iter()
        .copied()
        .filter(|&node| tree.element_name(node).map(super::local) == Some(b"sheetData"));
    let Some(data) = data_nodes.next() else {
        return Ok(());
    };
    if data_nodes.next().is_some() {
        return Err(Error::Zip("cell edit requires unambiguous sheet data"));
    }
    validate_source_targets(tree, data, range)?;
    // Index only groups intersecting the edit. The number of entries is bounded
    // by the edit-cell limit even for adversarial, overlapping declarations.
    let mut groups: BTreeMap<u32, SharedFormulaGroup> = BTreeMap::new();
    let mut array_cells = BTreeSet::new();
    let mut array_references = BTreeSet::new();
    let mut array_followers = BTreeSet::new();
    let mut array_follower_references = BTreeSet::new();
    for (cell, formula) in formula_nodes(tree, data) {
        let kind = tree.attr_value(formula, b"t");
        if !matches!(kind, Some(b"shared" | b"array")) {
            continue;
        }
        let reference = formula_reference(tree, formula)?;
        let coordinate = tree
            .attr_value(cell, b"r")
            .and_then(|value| std::str::from_utf8(value).ok())
            .and_then(super::selection::parse_a1_cell);
        if !coordinate.is_some_and(|(row, col)| range_contains(range, (row, col, row, col)))
            && !reference.is_some_and(|group| super::selection::ranges_overlap(range, group))
        {
            continue;
        }
        let coordinate = coordinate.ok_or(Error::Zip(
            "cell edit cannot resolve formula group metadata",
        ))?;
        let point = (coordinate.0, coordinate.1, coordinate.0, coordinate.1);
        if tree
            .children_of(cell)
            .iter()
            .filter(|&&node| tree.element_name(node).map(super::local) == Some(b"f"))
            .count()
            != 1
        {
            return Err(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ));
        }
        // Value replacement currently edits unqualified SpreadsheetML names.
        // Detect aliases for protection, but do not remove unknown namespace
        // children by local name or leave an aliased formula behind on replace.
        if tree.element_name(formula) != Some(b"f") || tree.element_name(data) != Some(b"sheetData")
        {
            return Err(Error::Zip(
                "cell edit cannot resolve prefixed formula group metadata",
            ));
        }
        if reference.is_some_and(|group| !range_contains(range, group)) {
            return Err(Error::Zip(
                "cell edit cannot partially replace a shared or array formula",
            ));
        }
        if kind == Some(b"shared") {
            let index = shared_formula_index(tree, formula).ok_or(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ))?;
            if groups.len() >= MAX_EDIT_RANGE_CELLS as usize && !groups.contains_key(&index) {
                return Err(Error::Zip("cell edit formula group limit exceeded"));
            }
            groups.entry(index).or_default();
        } else if !tree.text_of(formula).trim().is_empty() {
            let group = reference.ok_or(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ))?;
            if !range_contains(group, point) {
                return Err(Error::Zip(
                    "cell edit cannot resolve formula group metadata",
                ));
            }
            array_references.insert(group);
            // Covered groups fit within the edit limit. Reject overlaps before
            // scanning another rectangle, keeping work and allocation bounded.
            for row in group.0..=group.2 {
                for col in group.1..=group.3 {
                    if !array_cells.insert((row, col)) {
                        return Err(Error::Zip(
                            "cell edit cannot resolve formula group metadata",
                        ));
                    }
                    if array_cells.len() > MAX_EDIT_RANGE_CELLS as usize {
                        return Err(Error::Zip("cell edit formula group limit exceeded"));
                    }
                }
            }
        } else {
            if !array_followers.insert(coordinate)
                || reference.is_some_and(|group| !range_contains(group, point))
            {
                return Err(Error::Zip(
                    "cell edit cannot resolve formula group metadata",
                ));
            }
            if array_followers.len() > MAX_EDIT_RANGE_CELLS as usize {
                return Err(Error::Zip("cell edit formula group limit exceeded"));
            }
            if let Some(group) = reference {
                array_follower_references.insert(group);
            }
        }
    }
    if !array_followers.is_subset(&array_cells)
        || !array_follower_references.is_subset(&array_references)
    {
        return Err(Error::Zip(
            "cell edit cannot resolve formula group metadata",
        ));
    }
    // Locate each selected shared group's master and actual members. This also
    // catches undeclared masters, orphan followers, and followers outside `ref`.
    for (cell, formula) in formula_nodes(tree, data) {
        if tree.attr_value(formula, b"t") != Some(b"shared") {
            continue;
        }
        let Some(group) = shared_formula_index(tree, formula).and_then(|si| groups.get_mut(&si))
        else {
            continue;
        };
        let coordinate = tree
            .attr_value(cell, b"r")
            .and_then(|value| std::str::from_utf8(value).ok())
            .and_then(super::selection::parse_a1_cell)
            .ok_or(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ))?;
        let point = (coordinate.0, coordinate.1, coordinate.0, coordinate.1);
        group.members = Some(match group.members {
            Some(bounds) => (
                bounds.0.min(point.0),
                bounds.1.min(point.1),
                bounds.2.max(point.2),
                bounds.3.max(point.3),
            ),
            None => point,
        });
        let reference = formula_reference(tree, formula)?;
        if let Some(reference) = reference {
            if group.reference.is_some() || tree.text_of(formula).trim().is_empty() {
                return Err(Error::Zip(
                    "cell edit cannot resolve formula group metadata",
                ));
            }
            group.reference = Some(reference);
        } else if !tree.text_of(formula).trim().is_empty() {
            return Err(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ));
        }
    }
    for group in groups.values() {
        if !group
            .reference
            .zip(group.members)
            .is_some_and(|(reference, members)| {
                range_contains(reference, members) && range_contains(range, reference)
            })
        {
            return Err(Error::Zip(
                "cell edit cannot resolve formula group metadata",
            ));
        }
    }
    Ok(())
}

fn sml_edit_cell_range(
    tree: &mut XmlTree,
    start_row: u32,
    start_col: u16,
    values: &[Vec<Option<Cell>>],
) -> Result<()> {
    let data = sml_sheet_data(tree)?;
    let (rows, row_positions) = range_node_plan(tree, data, start_row, values.len(), |node| {
        sml_row_ref(tree, node)?
            .checked_sub(1)
            .map(|row| (row, true))
    });
    let mut inserted_rows = 0;
    for (row_offset, values) in values.iter().enumerate() {
        let row = start_row + row_offset as u32;
        let row_node = match rows[row_offset] {
            Some(node) => node,
            None if values.iter().all(Option::is_none) => continue,
            None => {
                let fragment = format!(r#"<row r="{}"></row>"#, row + 1);
                let node = tree.insert_fragment_at(
                    data,
                    row_positions[row_offset + 1] + inserted_rows,
                    fragment.as_bytes(),
                )?;
                inserted_rows += 1;
                node
            }
        };
        let (cells, cell_positions) =
            range_node_plan(tree, row_node, u32::from(start_col), values.len(), |node| {
                let reference = tree.attr_value(node, b"r")?;
                let col = sml_col_of_ref(reference)?;
                let exact = std::str::from_utf8(reference)
                    .ok()
                    .and_then(super::selection::parse_a1_cell)
                    .is_some_and(|(cell_row, cell_col)| {
                        cell_row == row && u32::from(cell_col) == col
                    });
                Some((col, exact))
            });
        let mut inserted_cells = 0;
        for (offset, value) in values.iter().enumerate() {
            let col = start_col + offset as u16;
            let cell = match (cells[offset], value) {
                (Some(cell), _) => cell,
                (None, None) => continue,
                (None, Some(_)) => {
                    let fragment = format!(r#"<c r="{}"></c>"#, a1(row, col));
                    let node = tree.insert_fragment_at(
                        row_node,
                        cell_positions[offset + 1] + inserted_cells,
                        fragment.as_bytes(),
                    )?;
                    inserted_cells += 1;
                    node
                }
            };
            if let Some(value) = value {
                sml_set_cell_value(tree, cell, value)?;
            } else {
                for name in [b"v".as_slice(), b"f".as_slice(), b"is".as_slice()] {
                    while let Some(child) = tree.child_by_name(cell, name) {
                        tree.remove_child(cell, child)?;
                    }
                }
                tree.remove_attr(cell, b"t");
                tree.remove_attr(cell, b"cm");
                tree.remove_attr(cell, b"vm");
            }
        }
    }
    Ok(())
}

/// Index only the bounded target span, retaining document-order insertion
/// semantics even when source siblings are unsorted. Suffix minima locate the
/// first original sibling above each target; increasing target coordinates then
/// require only a running count of prior insertions, not repeated source scans.
fn range_node_plan(
    tree: &XmlTree,
    parent: NodeId,
    start: u32,
    count: usize,
    coordinate: impl Fn(NodeId) -> Option<(u32, bool)>,
) -> (Vec<Option<NodeId>>, Vec<usize>) {
    let children = tree.children_of(parent);
    let mut nodes = vec![None; count];
    let mut positions = vec![children.len(); count + 1];
    for (position, &node) in children.iter().enumerate() {
        if let Some((key, exact)) = coordinate(node) {
            if let Some(offset) = key.checked_sub(start) {
                let offset = (offset as usize).min(count);
                positions[offset] = positions[offset].min(position);
                if exact && offset < count {
                    nodes[offset] = Some(node);
                }
            }
        }
    }
    for offset in (0..count).rev() {
        positions[offset] = positions[offset].min(positions[offset + 1]);
    }
    (nodes, positions)
}

fn validate_edit_cell_value(value: &Cell) -> Result<()> {
    match value {
        Cell::Text(text) => validate_edit_cell_text(text),
        Cell::Error(error) => {
            validate_xml_value(error, "cell error contains invalid XML characters")
        }
        Cell::Number(number) | Cell::Date(number) if !number.is_finite() => {
            Err(Error::Zip("cell numeric value must be finite"))
        }
        Cell::Formula { formula, cached } => {
            validate_xml_value(formula, "formula contains invalid XML characters")?;
            validate_formula_cached_value(cached)
        }
        Cell::Number(_) | Cell::Date(_) | Cell::Bool(_) => Ok(()),
    }
}
// --- SpreadsheetML tree finders/builders (cell-editing path) ---
//
// The functions below are the SpreadsheetML-specific layer above the
// format-agnostic `XmlTree`: they know what a `<row>`/`<c>` looks like and
// how a `Cell` value encodes onto one, but all structural mutation goes
// through `XmlTree`'s generic node operations. Because there is no manual
// `>`-scanning anywhere in this layer -- `XmlTree::parse` already rejects
// malformed/adversarial XML up front, never panics -- the whole "quoted `>`
// after a multibyte character" bug class from the old string-splicing
// implementation cannot recur here by construction.

/// Find (or create at its ECMA-376 Part 1 §18.3.1.99 `CT_Worksheet` schema
/// slot) the target worksheet's `<sheetData>` element.
pub(super) fn sml_sheet_data(tree: &mut XmlTree) -> Result<NodeId> {
    let worksheet = tree
        .root_element()
        .ok_or(Error::Zip("worksheet XML is malformed"))?;
    if let Some(sheet_data) = tree.child_by_name(worksheet, b"sheetData") {
        return Ok(sheet_data);
    }
    // ECMA-376 Part 1 §18.3.1.99 (CT_Worksheet): <sheetData> has rank 5
    // (after <cols>, before <sheetCalcPr>/<mergeCells>/<pageMargins>/<extLst>).
    super::sheet_layout::insert_worksheet_fragment(tree, worksheet, 5, b"<sheetData></sheetData>")
}

/// A `<row>` child's parsed `r=` (1-based row number), or `None` if absent or
/// non-numeric.
pub(super) fn sml_row_ref(tree: &XmlTree, child: NodeId) -> Option<u32> {
    tree.attr_value(child, b"r")
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.parse::<u32>().ok())
}

/// Find (or create, inserted in ascending `r=` order) the `<row r="N">`
/// child of `sheet_data` for 0-based `row`.
///
/// Two separate passes, deliberately not fused into one early-exiting scan:
/// `XmlTree::parse` is schema-agnostic and does not enforce ascending `r=`
/// order, so a worksheet with out-of-order rows (valid XML, just not Excel's
/// usual convention) must not have an existing row missed merely because a
/// higher-numbered row happens to appear earlier in document order.
pub(super) fn sml_row_node(tree: &mut XmlTree, sheet_data: NodeId, row: u32) -> Result<NodeId> {
    let row_ref = row + 1;
    // Pass 1: full linear scan for an EXACT match across ALL children -- no
    // early break, so it cannot miss an out-of-order sibling.
    for &child in tree.children_of(sheet_data) {
        if sml_row_ref(tree, child) == Some(row_ref) {
            return Ok(child);
        }
    }
    // Pass 2 (only reached when no exact match exists): compute the
    // ascending-order insertion index for a NEW row. Early-breaking on the
    // first larger `r=` is safe here -- this pass only locates where a new
    // element belongs, it no longer needs to detect an existing match.
    let mut insert_idx = tree.children_of(sheet_data).len();
    for (i, &child) in tree.children_of(sheet_data).iter().enumerate() {
        if sml_row_ref(tree, child).is_some_and(|r| r > row_ref) {
            insert_idx = i;
            break;
        }
    }
    let frag = format!(r#"<row r="{row_ref}"></row>"#);
    tree.insert_fragment_at(sheet_data, insert_idx, frag.as_bytes())
}

/// Find (or create, inserted in ascending column order) the `<c r="A1">`
/// child of `row_node` for 0-based `(row, col)`. A newly created cell carries
/// only its `r` attribute -- no `s` (style), matching the old create-path
/// behavior of `inline_cell_xml(.., style: None)`; an existing cell's `s` (or
/// any other attribute this module doesn't know about) is left untouched by
/// construction, since it's never rebuilt from scratch.
///
/// Same two-pass shape as [`sml_row_node`] and for the same reason: a `<row>`
/// with out-of-order `<c>` children (valid XML, non-conforming OOXML) must
/// not have an existing cell missed by an early-break scan.
fn sml_cell_node(tree: &mut XmlTree, row_node: NodeId, row: u32, col: u16) -> Result<NodeId> {
    let cell_ref = a1(row, col);
    // Pass 1: full linear scan for an EXACT match across ALL children -- no
    // early break, so it cannot miss an out-of-order sibling.
    for &child in tree.children_of(row_node) {
        if tree.attr_value(child, b"r") == Some(cell_ref.as_bytes()) {
            return Ok(child);
        }
    }
    // Pass 2 (only reached when no exact match exists): compute the
    // ascending-column insertion index for a NEW cell. Early-breaking on the
    // first larger column is safe here -- this pass only locates where a new
    // element belongs, it no longer needs to detect an existing match.
    let mut insert_idx = tree.children_of(row_node).len();
    for (i, &child) in tree.children_of(row_node).iter().enumerate() {
        let Some(r) = tree.attr_value(child, b"r") else {
            continue;
        };
        if let Some(existing_col) = sml_col_of_ref(r) {
            if existing_col > u32::from(col) {
                insert_idx = i;
                break;
            }
        }
    }
    let frag = format!(r#"<c r="{cell_ref}"></c>"#);
    tree.insert_fragment_at(row_node, insert_idx, frag.as_bytes())
}

/// Parse a `<c r="...">` reference's leading column letters into a 0-based
/// column number, for insertion-order comparisons only: a malformed/absent
/// column just returns `None` (such a sibling is left in its current
/// position, never causing a panic or a wrong-but-crashing comparison).
fn sml_col_of_ref(r: &[u8]) -> Option<u32> {
    let mut col: u32 = 0;
    for &b in r {
        if b.is_ascii_alphabetic() {
            col = col
                .checked_mul(26)?
                .checked_add(u32::from(b.to_ascii_uppercase() - b'A') + 1)?;
        } else {
            break;
        }
    }
    col.checked_sub(1)
}

/// Whether -- and how -- `sml_set_cell_value` must change `cell`'s `t`
/// attribute for a given value. Decided up front (before any mutation) so it
/// can be preflighted via [`XmlTree::can_set_attr`].
#[derive(Clone, Copy)]
enum CellTypeAttr {
    Set(&'static [u8]),
    Remove,
}

/// Apply `value`'s SpreadsheetML encoding onto `cell` -- ports
/// `inline_cell_xml`'s value-encoding decisions (text -> inline string,
/// number/date -> plain `<v>`, bool -> `t="b"`, error -> `t="e"`, formula ->
/// `<f>` plus a cached `<v>` typed from the cached value's shape) onto tree
/// mutation. Only ever touches the value-carrying `t` attribute and the
/// `<v>`/`<f>`/`<is>` children: an existing `s` (style) attribute -- or any
/// other attribute/child this function doesn't model -- rides along
/// untouched, because the `<c>` tag is never rebuilt from scratch.
///
/// Every fallible step (the attribute write's budget, and the value
/// fragment's node budget) is preflighted BEFORE the old `<v>`/`<f>`/`<is>`
/// child is removed, so an `Err` return always means "nothing changed" --
/// never "old value gone, new value never written." This mirrors the
/// canonical edit recipe's "preflight on a throwaway parse" + "budget
/// preflight" steps: `XmlTree::insert_fragment_at` itself first parses the
/// fragment, then checks the combined node count against the budget before
/// committing anything, so redoing that same check here first (with the
/// tree untouched) is exact, not approximate -- `XmlTree::remove_child` only
/// ever shrinks a parent's child list, never the arena `node_count()` counts
/// against the budget, and neither it nor `remove_attr` can change whether
/// `can_set_attr` would answer differently later.
pub(super) fn sml_set_cell_value(tree: &mut XmlTree, cell: NodeId, value: &Cell) -> Result<()> {
    let (type_attr, frag): (CellTypeAttr, String) = match value {
        // ponytail: edited text uses inline strings; rewrite sharedStrings when
        // SST index preservation becomes necessary.
        Cell::Text(t) => (
            CellTypeAttr::Set(b"inlineStr"),
            format!(
                r#"<is><t xml:space="preserve">{}</t></is>"#,
                crate::xstring::escape_xml(t)
            ),
        ),
        Cell::Number(n) | Cell::Date(n) => {
            (CellTypeAttr::Remove, format!("<v>{}</v>", num_str(*n)))
        }
        Cell::Bool(b) => (
            CellTypeAttr::Set(b"b"),
            format!("<v>{}</v>", if *b { 1 } else { 0 }),
        ),
        Cell::Error(e) => (CellTypeAttr::Set(b"e"), format!("<v>{}</v>", esc_text(e))),
        Cell::Formula { formula, cached } => {
            let (t_attr, v): (Option<&'static [u8]>, String) = match cached.as_ref() {
                Cell::Text(t) => (Some(b"str"), crate::xstring::escape_xml(t)),
                Cell::Bool(b) => (Some(b"b"), if *b { "1" } else { "0" }.to_string()),
                Cell::Error(e) => (Some(b"e"), esc_text(e)),
                Cell::Number(n) | Cell::Date(n) => (None, num_str(*n)),
                Cell::Formula { .. } => (None, "0".to_string()),
            };
            let type_attr = match t_attr {
                Some(t) => CellTypeAttr::Set(t),
                None => CellTypeAttr::Remove,
            };
            // ECMA-376 Part 1 §18.3.1.96 (v, ST_Xstring): `<v>` is a simple
            // type and permits no attributes (`xml:space` is valid only on `<t>`).
            (type_attr, format!("<f>{}</f><v>{v}</v>", esc_text(formula)))
        }
    };

    sml_replace_cell_value(tree, cell, type_attr, &frag, true)
}

fn sml_set_formula_cached_value(tree: &mut XmlTree, cell: NodeId, value: &Cell) -> Result<()> {
    let (type_attr, encoded) = match value {
        Cell::Text(text) => (CellTypeAttr::Set(b"str"), crate::xstring::escape_xml(text)),
        Cell::Number(number) | Cell::Date(number) => (CellTypeAttr::Remove, num_str(*number)),
        Cell::Bool(value) => (
            CellTypeAttr::Set(b"b"),
            if *value { "1" } else { "0" }.to_string(),
        ),
        Cell::Error(error) => (CellTypeAttr::Set(b"e"), esc_text(error)),
        Cell::Formula { .. } => {
            return Err(Error::Zip("formula cache must be a scalar cell value"))
        }
    };
    // ECMA-376 Part 1 §18.3.1.96 (v, ST_Xstring): `<v>` permits no attributes.
    sml_replace_cell_value(tree, cell, type_attr, &format!("<v>{encoded}</v>"), false)
}

fn sml_replace_cell_value(
    tree: &mut XmlTree,
    cell: NodeId,
    type_attr: CellTypeAttr,
    frag: &str,
    replace_formula: bool,
) -> Result<()> {
    // Preflight 1: the value fragment must fit under the node budget. Parse
    // it as a throwaway tree (exactly what `insert_fragment_at` does
    // internally) and compare against `tree`'s CURRENT node count -- valid
    // both now and after the upcoming `remove_child` calls, since removal
    // never shrinks `node_count()`.
    let frag_tree = XmlTree::parse(frag.as_bytes())?;
    if tree.node_count().saturating_add(frag_tree.node_count()) > crate::xmltree::node_budget() {
        return Err(Error::Xml("edit would exceed the node budget"));
    }
    // Preflight 2: a new `t` attribute value must fit under the attribute
    // budget (replacing an existing `t` always succeeds, so this only
    // rejects the "adding a brand-new attribute" case).
    if let CellTypeAttr::Set(_) = type_attr {
        if !tree.can_set_attr(cell, b"t") {
            return Err(Error::Xml("element has too many attributes to add another"));
        }
    }

    // Both preflights passed: it is now safe to drop the old value before
    // writing the new one.
    for name in [b"v".as_slice(), b"f".as_slice(), b"is".as_slice()] {
        if name == b"f" && !replace_formula {
            continue;
        }
        if let Some(child) = tree.child_by_name(cell, name) {
            tree.remove_child(cell, child)?;
        }
    }
    match type_attr {
        CellTypeAttr::Set(val) => tree.set_attr(cell, b"t", val)?,
        CellTypeAttr::Remove => tree.remove_attr(cell, b"t"),
    }
    if replace_formula {
        // ECMA-376 Part 1 §18.3.1.4 (CT_Cell): strip stale cell/value metadata
        // indices (`cm`/`vm`) when replacing a cell's value or formula.
        tree.remove_attr(cell, b"cm");
        tree.remove_attr(cell, b"vm");
    }
    // ECMA-376 Part 1 §18.3.1.4 (CT_Cell): child sequence is `<f>?`, `<v>?`,
    // `<is>?`, `<extLst>?`. Always insert value elements before `<extLst>`,
    // and insert `<v>` after `<f>` when refreshing a formula cache in place.
    let children = tree.children_of(cell);
    let ext_lst_pos = children
        .iter()
        .position(|&node| tree.element_name(node).map(super::local) == Some(b"extLst"));
    let idx = if !replace_formula {
        let after_f = children
            .iter()
            .position(|&node| tree.element_name(node).map(super::local) == Some(b"f"))
            .map(|pos| pos + 1);
        match (after_f, ext_lst_pos) {
            (Some(f_next), Some(ext_pos)) => f_next.min(ext_pos),
            (Some(f_next), None) => f_next,
            (None, Some(ext_pos)) => ext_pos,
            (None, None) => children.len(),
        }
    } else {
        ext_lst_pos.unwrap_or(children.len())
    };
    tree.insert_fragment_at(cell, idx, frag.as_bytes())?;
    Ok(())
}

fn sml_formula_cache_targets(
    tree: &XmlTree,
    requested: &BTreeMap<(u32, u16), usize>,
) -> Result<Vec<(usize, NodeId)>> {
    let root = tree.root_element().ok_or(Error::MissingWorkbook)?;
    let data = tree
        .child_by_name(root, b"sheetData")
        .ok_or(Error::MissingWorkbook)?;
    let mut found = Vec::with_capacity(requested.len());
    let mut seen = BTreeSet::new();
    // Scan the retained cell tree once per sheet, not once per cache update.
    for &row in tree.children_of(data) {
        for &cell in tree.children_of(row) {
            let coordinate = tree
                .attr_value(cell, b"r")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(super::selection::parse_a1_cell);
            if let Some((coordinate, index)) = coordinate
                .and_then(|coordinate| requested.get(&coordinate).map(|index| (coordinate, *index)))
            {
                if !seen.insert(coordinate) || tree.child_by_name(cell, b"f").is_none() {
                    return Err(Error::Zip(
                        "formula cache target must be one existing formula cell",
                    ));
                }
                found.push((index, cell));
            }
        }
    }
    if found.len() != requested.len() {
        return Err(Error::Zip(
            "formula cache target must be one existing formula cell",
        ));
    }
    Ok(found)
}

/// Find-or-create the `<c>` for 0-based `(row, col)` in `tree`'s worksheet
/// and apply `value`'s encoding to it. The single entry point
/// `set_cell_value`/`append_row` both drive.
fn sml_edit_cell(tree: &mut XmlTree, row: u32, col: u16, value: &Cell) -> Result<()> {
    let sheet_data = sml_sheet_data(tree)?;
    let row_node = sml_row_node(tree, sheet_data, row)?;
    let cell = sml_cell_node(tree, row_node, row, col)?;
    sml_set_cell_value(tree, cell, value)
}

fn sml_existing_cell(tree: &XmlTree, row: u32, col: u16) -> Option<(NodeId, NodeId)> {
    let worksheet = tree.root_element()?;
    let sheet_data = tree.child_by_name(worksheet, b"sheetData")?;
    let row_ref = row + 1;
    let row_node = tree
        .children_of(sheet_data)
        .iter()
        .copied()
        .find(|&child| {
            tree.attr_value(child, b"r")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(|value| value.parse::<u32>().ok())
                == Some(row_ref)
        })?;
    let cell_ref = a1(row, col);
    let cell_node = tree
        .children_of(row_node)
        .iter()
        .copied()
        .find(|&child| tree.attr_value(child, b"r") == Some(cell_ref.as_bytes()))?;
    Some((row_node, cell_node))
}

fn sml_cell_has_value(tree: &XmlTree, row: u32, col: u16) -> bool {
    let Some((_, cell)) = sml_existing_cell(tree, row, col) else {
        return false;
    };
    [b"v".as_slice(), b"f".as_slice(), b"is".as_slice()]
        .into_iter()
        .any(|name| tree.child_by_name(cell, name).is_some())
}

fn sml_clear_cell_value(tree: &mut XmlTree, row: u32, col: u16) -> Result<()> {
    let Some((_, cell)) = sml_existing_cell(tree, row, col) else {
        return Ok(());
    };
    for name in [b"v".as_slice(), b"f".as_slice(), b"is".as_slice()] {
        while let Some(child) = tree.child_by_name(cell, name) {
            tree.remove_child(cell, child)?;
        }
    }
    tree.remove_attr(cell, b"t");
    tree.remove_attr(cell, b"cm");
    tree.remove_attr(cell, b"vm");
    Ok(())
}

/// Remove the `<c>` for 0-based `(row, col)` entirely (not just its value),
/// if present -- a no-op if the row or cell doesn't exist. Mirrors the old
/// string-splicing `clear_range`'s `find_cell_bounds` + whole-span removal.
fn sml_clear_cell(tree: &mut XmlTree, row: u32, col: u16) -> Result<()> {
    let Some((row_node, cell_node)) = sml_existing_cell(tree, row, col) else {
        return Ok(());
    };
    tree.remove_child(row_node, cell_node)
}

/// The 0-based row `append_row` should target: one past the highest existing
/// `<row r=N>` under `<sheetData>` (0 if the sheet has no rows yet).
fn sml_next_append_row(tree: &XmlTree) -> u32 {
    let Some(worksheet) = tree.root_element() else {
        return 0;
    };
    let Some(sheet_data) = tree.child_by_name(worksheet, b"sheetData") else {
        return 0;
    };
    tree.children_of(sheet_data)
        .iter()
        .filter_map(|&c| tree.attr_value(c, b"r"))
        .filter_map(|r| std::str::from_utf8(r).ok())
        .filter_map(|s| s.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}
