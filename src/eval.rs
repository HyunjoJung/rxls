//! Deterministic formula evaluation for the safe MVP subset.

use std::borrow::Cow;
use std::cell::Cell as CounterCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::{Cell, CellErrorType, Workbook};

const MAX_RANGE_CELLS: u64 = 10_000;
const MAX_RANGE_SCAN_CELLS: usize = 1_000_000;

/// Maximum semantic parser/evaluator work units for one top-level evaluation,
/// shared by all formulas reached through references. Operands, operators,
/// postfix operations, and function dispatch each consume one unit. Range
/// traversal has its own independent `MAX_RANGE_CELLS` limit.
const MAX_EVALUATION_OPERATIONS: usize = 10_000;

const MAX_TEXT_VALUE_BYTES: usize = 1024 * 1024;
const MAX_EVALUATION_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of formula bodies entered through one top-level evaluation.
/// This is independent of expression nesting: each referenced formula starts a
/// fresh parser, so a shared dependency-depth guard is required to keep long
/// acyclic reference/name chains from exhausting the process stack.
pub(crate) const MAX_FORMULA_DEPENDENCY_DEPTH: usize = 64;

/// Canonical Excel error literal strings recognized when parsing a `#...`
/// token in formula text (e.g. the `#N/A` inside `ISNA(#N/A)`). The first
/// seven are pulled straight from `CellErrorType::as_str`, the crate's
/// single source of truth for error-code display strings, so this list
/// can't drift from it. `#GETTING_DATA` is the legacy literal spelling
/// `CellErrorType::from_excel_error` also accepts as input (its canonical
/// *display* form is `#DATA!`, already covered by the `GettingData` slot
/// below); it's listed explicitly since that's the historical spelling
/// formulas actually use as a literal.
fn error_literals() -> [&'static str; 8] {
    [
        CellErrorType::Null.as_str(),
        CellErrorType::Div0.as_str(),
        CellErrorType::Value.as_str(),
        CellErrorType::Ref.as_str(),
        CellErrorType::Name.as_str(),
        CellErrorType::Num.as_str(),
        CellErrorType::NA.as_str(),
        "#GETTING_DATA",
    ]
}

/// Bound on recursive-descent parser nesting (parentheses, function-call
/// arguments, and chained unary operators). Each nested level costs roughly
/// eight stack frames walking the precedence chain
/// (parse_comparison -> parse_concat -> parse_add -> parse_mul ->
/// parse_power -> parse_unary -> parse_postfix -> parse_primary), and this
/// crate's small, mostly-scalar locals keep debug-build frames well under
/// 1 KiB each. 128 levels is therefore at most ~1k frames / ~1 MiB of stack
/// in the worst case -- generous for real-world formulas (which rarely
/// nest more than a handful of levels deep) while staying far inside even a
/// constrained 2 MiB thread stack.
const MAX_EXPR_DEPTH: usize = 128;

/// Result of evaluating a formula cell.
#[derive(Debug, Clone, PartialEq)]
#[must_use = "formula evaluation returns either a computed value or a typed fallback"]
#[non_exhaustive]
pub enum FormulaEvaluation {
    /// The formula was evaluated deterministically.
    Computed(Cell),
    /// The evaluator returned the reader's cached value and a typed reason.
    Fallback {
        /// Cached value stored in the workbook.
        cached: Cell,
        /// Why the formula was not evaluated.
        reason: FormulaUnsupportedReason,
    },
}

/// Why a formula could not be evaluated deterministically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FormulaUnsupportedReason {
    /// Function is not implemented by the deterministic evaluator.
    UnsupportedFunction,
    /// Function is volatile or environment-dependent.
    Volatile,
    /// Formula references an external workbook.
    ExternalRef,
    /// Circular dependency detected.
    CircularReference,
    /// Defined name or bare identifier could not be resolved.
    UnresolvedName,
    /// Formula text is outside the MVP grammar.
    UnparsableExpression,
    /// Array or dynamic-array semantics are required.
    ArraySemantics,
    /// Reference range exceeded the evaluator's bounded traversal limit.
    RangeTooLarge,
    /// Referenced worksheet does not exist.
    SheetNotFound,
    /// Formula nesting (parentheses, function calls, or unary operators)
    /// exceeded the evaluator's bounded recursion depth.
    ExpressionTooComplex,
    /// Formula evaluation exceeded the bounded semantic-operation budget.
    OperationLimitExceeded,
    /// Formula evaluation exceeded the bounded dependency-chain depth.
    DependencyDepthExceeded,
    /// Text production exceeded 1 MiB per value or the shared 8 MiB UTF-8 budget.
    TextLimitExceeded,
}

impl FormulaUnsupportedReason {
    /// Stable machine-readable reason code shared by library and reports.
    pub fn code(self) -> &'static str {
        match self {
            Self::UnsupportedFunction => "unsupported_function",
            Self::Volatile => "volatile",
            Self::ExternalRef => "external_reference",
            Self::CircularReference => "circular_reference",
            Self::UnresolvedName => "unresolved_name",
            Self::UnparsableExpression => "unparsable_expression",
            Self::ArraySemantics => "array_semantics",
            Self::RangeTooLarge => "range_too_large",
            Self::SheetNotFound => "sheet_not_found",
            Self::ExpressionTooComplex => "expression_too_complex",
            Self::OperationLimitExceeded => "operation_limit_exceeded",
            Self::DependencyDepthExceeded => "dependency_depth_exceeded",
            Self::TextLimitExceeded => "text_limit_exceeded",
        }
    }
}

impl Workbook {
    /// Evaluate one worksheet cell.
    ///
    /// Evaluates the documented deterministic subset, including literals,
    /// references, bounded ranges, defined names, and supported functions.
    /// Unsupported semantics return a typed reason and preserve any cached
    /// fallback value.
    ///
    /// # Examples
    ///
    /// ```
    /// let mut workbook = rxls::Workbook::new();
    /// workbook.add_sheet("Data").write_formula(0, 0, "1+1", 2.0);
    /// match workbook.evaluate_cell("Data", 0, 0) {
    ///     rxls::FormulaEvaluation::Computed(rxls::Cell::Number(value)) => {
    ///         assert_eq!(value, 2.0);
    ///     }
    ///     other => panic!("unexpected evaluation: {other:?}"),
    /// }
    /// ```
    pub fn evaluate_cell(&self, sheet: &str, row: u32, col: u16) -> FormulaEvaluation {
        let Some(sheet) = self.sheet_by_name(sheet) else {
            return FormulaEvaluation::Fallback {
                cached: Cell::Text(String::new()),
                reason: FormulaUnsupportedReason::SheetNotFound,
            };
        };
        let Some(cell) = sheet.cell(row, col) else {
            return FormulaEvaluation::Computed(Cell::Text(String::new()));
        };
        let Cell::Formula { formula: _, cached } = cell else {
            return FormulaEvaluation::Computed(cell.clone());
        };
        let mut state = EvalState::default();
        match evaluate_cell_inner(self, sheet.name.as_str(), row, col, &mut state) {
            Ok(cell) => FormulaEvaluation::Computed(cell),
            Err(reason) => FormulaEvaluation::Fallback {
                cached: (**cached).clone(),
                reason,
            },
        }
    }

    /// Evaluate at most 10,000 targets with one shared operation, text, and memo budget.
    ///
    /// Results preserve target order. Unsupported semantics retain the original
    /// cached value with a typed reason; exhausted resource budgets abort the
    /// entire batch. This method does not modify cells or their stored caches.
    ///
    /// # Errors
    ///
    /// Returns a typed limit reason if target count, semantic work, dependency
    /// depth, range traversal, or text allocation exceeds the evaluator budget.
    pub fn evaluate_cells(
        &self,
        targets: &[(&str, u32, u16)],
    ) -> std::result::Result<Vec<FormulaEvaluation>, FormulaUnsupportedReason> {
        if targets.len() > MAX_EVALUATION_OPERATIONS {
            return Err(FormulaUnsupportedReason::OperationLimitExceeded);
        }
        let mut state = EvalState::default();
        let mut results = Vec::with_capacity(targets.len());
        for &(sheet, row, col) in targets {
            state.operation_budget.charge()?;
            match evaluate_cell_inner(self, sheet, row, col, &mut state) {
                Ok(value) => results.push(FormulaEvaluation::Computed(value)),
                Err(reason) => {
                    if matches!(
                        reason,
                        FormulaUnsupportedReason::OperationLimitExceeded
                            | FormulaUnsupportedReason::TextLimitExceeded
                            | FormulaUnsupportedReason::DependencyDepthExceeded
                            | FormulaUnsupportedReason::ExpressionTooComplex
                            | FormulaUnsupportedReason::RangeTooLarge
                    ) {
                        return Err(reason);
                    }
                    let original = self
                        .sheet_by_name(sheet)
                        .and_then(|sheet| sheet.cell(row, col));
                    let cached = match original {
                        Some(Cell::Formula { cached, .. }) => {
                            state.operation_budget.clone_cell(cached)?
                        }
                        Some(value) => state.operation_budget.clone_cell(value)?,
                        None => Cell::Text(String::new()),
                    };
                    results.push(FormulaEvaluation::Fallback { cached, reason });
                }
            }
        }
        Ok(results)
    }
}

#[derive(Debug, Default)]
struct EvalState {
    visiting: HashSet<(String, u32, u16)>,
    visiting_names: HashSet<String>,
    memo: HashMap<(String, u32, u16), Cell>,
    name_memo: HashMap<String, Value>,
    operation_budget: OperationBudget,
    formula_dependency_depth: usize,
}

#[derive(Debug, Clone)]
struct OperationBudget {
    used: Rc<CounterCell<usize>>,
    text_used: Rc<CounterCell<usize>>,
    max_text_value: usize,
    max_text_total: usize,
    range_used: Rc<CounterCell<u64>>,
    range_scanned: Rc<CounterCell<usize>>,
}

impl Default for OperationBudget {
    fn default() -> Self {
        Self {
            used: Rc::default(),
            text_used: Rc::default(),
            max_text_value: MAX_TEXT_VALUE_BYTES,
            max_text_total: MAX_EVALUATION_TEXT_BYTES,
            range_used: Rc::default(),
            range_scanned: Rc::default(),
        }
    }
}

impl OperationBudget {
    fn charge_range(&self, cells: u64) -> std::result::Result<(), FormulaUnsupportedReason> {
        let total = self.range_used.get().saturating_add(cells);
        if total > MAX_RANGE_CELLS {
            return Err(FormulaUnsupportedReason::RangeTooLarge);
        }
        self.range_used.set(total);
        Ok(())
    }

    fn scan_range_cell(&self) -> std::result::Result<(), FormulaUnsupportedReason> {
        let total = self.range_scanned.get().saturating_add(1);
        if total > MAX_RANGE_SCAN_CELLS {
            return Err(FormulaUnsupportedReason::RangeTooLarge);
        }
        self.range_scanned.set(total);
        Ok(())
    }
    fn charge(&self) -> std::result::Result<(), FormulaUnsupportedReason> {
        let used = self.used.get() + 1;
        self.used.set(used);
        if used > MAX_EVALUATION_OPERATIONS {
            return Err(FormulaUnsupportedReason::OperationLimitExceeded);
        }
        Ok(())
    }

    fn grow_text(
        &self,
        current: usize,
        added: usize,
    ) -> std::result::Result<(), FormulaUnsupportedReason> {
        let size = current
            .checked_add(added)
            .ok_or(FormulaUnsupportedReason::TextLimitExceeded)?;
        if size > self.max_text_value {
            return Err(FormulaUnsupportedReason::TextLimitExceeded);
        }
        self.charge_text_storage(added)
    }

    fn charge_text_storage(
        &self,
        added: usize,
    ) -> std::result::Result<(), FormulaUnsupportedReason> {
        let total = self
            .text_used
            .get()
            .checked_add(added)
            .ok_or(FormulaUnsupportedReason::TextLimitExceeded)?;
        if total > self.max_text_total {
            return Err(FormulaUnsupportedReason::TextLimitExceeded);
        }
        self.text_used.set(total);
        Ok(())
    }

    fn clone_cell(&self, cell: &Cell) -> std::result::Result<Cell, FormulaUnsupportedReason> {
        match cell {
            Cell::Text(text) | Cell::Error(text) => self.grow_text(0, text.len())?,
            Cell::Formula { .. } => return Err(FormulaUnsupportedReason::ArraySemantics),
            _ => {}
        }
        Ok(cell.clone())
    }

    // Reserve a conservative copy allowance before functions that may select,
    // coerce, or propagate text arguments. Nested ranges share the same cap.
    fn reserve_value_copy(
        &self,
        value: &Value,
    ) -> std::result::Result<(), FormulaUnsupportedReason> {
        match value {
            Value::Text(text) | Value::Error(text) => self.grow_text(0, text.len()),
            Value::Reference(value) | Value::SingleCellRange(value) => {
                self.reserve_value_copy(value)
            }
            Value::Range(values) => values
                .iter()
                .try_for_each(|value| self.reserve_value_copy(value)),
            _ => Ok(()),
        }
    }
}

fn evaluate_cell_inner(
    workbook: &Workbook,
    sheet_name: &str,
    row: u32,
    col: u16,
    state: &mut EvalState,
) -> std::result::Result<Cell, FormulaUnsupportedReason> {
    state.operation_budget.grow_text(0, sheet_name.len())?;
    let key = (sheet_name.to_string(), row, col);
    if let Some(cell) = state.memo.get(&key) {
        return state.operation_budget.clone_cell(cell);
    }
    state.operation_budget.grow_text(0, sheet_name.len())?;
    if !state.visiting.insert(key.clone()) {
        return Err(FormulaUnsupportedReason::CircularReference);
    }
    let result = (|| {
        let sheet = workbook
            .sheet_by_name(sheet_name)
            .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
        let Some(cell) = sheet.cell(row, col) else {
            return Ok(Cell::Text(String::new()));
        };
        match cell {
            Cell::Formula { formula, .. } => {
                evaluate_formula_in_context(workbook, sheet_name, formula, state)
            }
            _ => state.operation_budget.clone_cell(cell),
        }
    })();
    state.visiting.remove(&key);
    if let Ok(cell) = &result {
        state
            .memo
            .insert(key, state.operation_budget.clone_cell(cell)?);
    }
    result
}

fn evaluate_formula_in_context(
    workbook: &Workbook,
    sheet_name: &str,
    formula: &str,
    state: &mut EvalState,
) -> std::result::Result<Cell, FormulaUnsupportedReason> {
    evaluate_formula_value_in_context(workbook, sheet_name, formula, state).map(Value::into_cell)
}

fn evaluate_formula_value_in_context(
    workbook: &Workbook,
    sheet_name: &str,
    formula: &str,
    state: &mut EvalState,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if state.formula_dependency_depth >= MAX_FORMULA_DEPENDENCY_DEPTH {
        return Err(FormulaUnsupportedReason::DependencyDepthExceeded);
    }
    state.formula_dependency_depth += 1;
    let operation_budget = state.operation_budget.clone();
    let result = evaluate_formula_value_with_refs(formula, operation_budget, |request| {
        resolve_reference(workbook, sheet_name, state, request)
    });
    state.formula_dependency_depth -= 1;
    result
}

fn resolve_reference(
    workbook: &Workbook,
    current_sheet: &str,
    state: &mut EvalState,
    request: RefRequest,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    match request {
        RefRequest::Name { name } => {
            let local = workbook.local_defined_names.iter().find(|candidate| {
                candidate.sheet.eq_ignore_ascii_case(current_sheet)
                    && candidate.name.eq_ignore_ascii_case(&name)
            });
            let global = workbook
                .defined_names
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&name));
            let (canonical, refers_to, local_scope) = if let Some(local) = local {
                (local.name.as_str(), local.refers_to.as_str(), true)
            } else if let Some((global, refers_to)) = global {
                (global.as_str(), refers_to.as_str(), false)
            } else {
                return Err(FormulaUnsupportedReason::UnresolvedName);
            };
            let key_bytes = canonical
                .len()
                .checked_add(if local_scope {
                    current_sheet.len() + 1
                } else {
                    1
                })
                .ok_or(FormulaUnsupportedReason::TextLimitExceeded)?;
            let memo_key_bytes = current_sheet
                .len()
                .checked_add(1)
                .and_then(|n| n.checked_add(canonical.len()))
                .ok_or(FormulaUnsupportedReason::TextLimitExceeded)?;
            state.operation_budget.grow_text(0, memo_key_bytes)?;
            let memo_key = format!(
                "{}!{}",
                current_sheet.to_ascii_uppercase(),
                canonical.to_ascii_uppercase()
            );
            if let Some(cached) = state.name_memo.get(&memo_key) {
                if let Value::Range(values) = cached {
                    state.operation_budget.charge_range(values.len() as u64)?;
                }
                state.operation_budget.reserve_value_copy(cached)?;
                return Ok(cached.clone());
            }
            // ASCII-normalized pieces, formatted key, and visiting-set copy.
            for _ in 0..3 {
                state.operation_budget.grow_text(0, key_bytes)?;
            }
            let key = if local_scope {
                memo_key.clone()
            } else {
                format!("!{}", canonical.to_ascii_uppercase())
            };
            if !state.visiting_names.insert(key.clone()) {
                return Err(FormulaUnsupportedReason::CircularReference);
            }
            let result =
                evaluate_formula_value_in_context(workbook, current_sheet, refers_to, state);
            state.visiting_names.remove(&key);
            if let Ok(value) = &result {
                state.operation_budget.reserve_value_copy(value)?;
                state.name_memo.insert(memo_key, value.clone());
            }
            result
        }
        RefRequest::Cell { sheet, reference } => {
            let target_names = target_sheet_names(workbook, current_sheet, sheet.as_deref())?;
            if target_names.len() > 1 {
                state
                    .operation_budget
                    .charge_range(target_names.len() as u64)?;
            }
            let (row, col) =
                parse_a1_ref(&reference).ok_or(FormulaUnsupportedReason::UnparsableExpression)?;
            let mut values = Vec::with_capacity(target_names.len());
            for target_name in target_names {
                let target = workbook
                    .sheet_by_name(target_name)
                    .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
                let value = if target.cell(row, col).is_some() {
                    cell_to_value(evaluate_cell_inner(workbook, target_name, row, col, state)?)
                } else {
                    Value::Blank
                };
                values.push(value);
            }
            if values.len() == 1 {
                Ok(Value::Reference(Box::new(
                    values.pop().unwrap_or(Value::Blank),
                )))
            } else {
                Ok(Value::Range(values))
            }
        }
        RefRequest::Range { sheet, start, end } => {
            let target_names = target_sheet_names(workbook, current_sheet, sheet.as_deref())?;
            let range = parse_reference_range(&start, &end)
                .ok_or(FormulaUnsupportedReason::UnparsableExpression)?;
            let single_cell = target_names.len() == 1
                && matches!(range,
                ReferenceRange::Cells { start_row, start_col, end_row, end_col }
                    if start_row == end_row && start_col == end_col);
            let mut values = Vec::new();
            for target_name in target_names {
                let target = workbook
                    .sheet_by_name(target_name)
                    .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
                match range {
                    ReferenceRange::Cells {
                        start_row,
                        start_col,
                        end_row,
                        end_col,
                    } => {
                        let row_count = u64::from(end_row - start_row + 1);
                        let col_count = u64::from(end_col - start_col + 1);
                        if (values.len() as u64).saturating_add(row_count.saturating_mul(col_count))
                            > MAX_RANGE_CELLS
                        {
                            return Err(FormulaUnsupportedReason::RangeTooLarge);
                        }
                        state
                            .operation_budget
                            .charge_range(row_count.saturating_mul(col_count))?;
                        for row in start_row..=end_row {
                            for col in start_col..=end_col {
                                let value = if target.cell(row, col).is_some() {
                                    cell_to_value(evaluate_cell_inner(
                                        workbook,
                                        target_name,
                                        row,
                                        col,
                                        state,
                                    )?)
                                } else {
                                    Value::Blank
                                };
                                values.push(value);
                            }
                        }
                    }
                    ReferenceRange::Rows { start, end } => {
                        append_sparse_range_values(
                            workbook,
                            target_name,
                            state,
                            &mut values,
                            |row, _| (start..=end).contains(&row),
                        )?;
                    }
                    ReferenceRange::Columns { start, end } => {
                        append_sparse_range_values(
                            workbook,
                            target_name,
                            state,
                            &mut values,
                            |_, col| (start..=end).contains(&col),
                        )?;
                    }
                }
            }
            if single_cell {
                Ok(Value::SingleCellRange(Box::new(
                    values.pop().unwrap_or(Value::Blank),
                )))
            } else {
                Ok(Value::Range(values))
            }
        }
    }
}

fn append_sparse_range_values(
    workbook: &Workbook,
    sheet_name: &str,
    state: &mut EvalState,
    values: &mut Vec<Value>,
    includes: impl Fn(u32, u16) -> bool,
) -> std::result::Result<(), FormulaUnsupportedReason> {
    let sheet = workbook
        .sheet_by_name(sheet_name)
        .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
    let mut effective = std::collections::BTreeSet::new();
    for entry in sheet.cells.iter().rev() {
        state.operation_budget.scan_range_cell()?;
        if includes(entry.row, entry.col) && !effective.contains(&(entry.row, entry.col)) {
            if (values.len() as u64).saturating_add(effective.len() as u64) >= MAX_RANGE_CELLS {
                return Err(FormulaUnsupportedReason::RangeTooLarge);
            }
            state.operation_budget.charge_range(1)?;
            effective.insert((entry.row, entry.col));
        }
    }
    for (row, col) in effective {
        let cell = evaluate_cell_inner(workbook, sheet_name, row, col, state)?;
        values.push(cell_to_value(cell));
    }
    Ok(())
}

fn target_sheet_names<'a>(
    workbook: &'a Workbook,
    current_sheet: &str,
    selector: Option<&str>,
) -> std::result::Result<Vec<&'a str>, FormulaUnsupportedReason> {
    let Some(selector) = selector else {
        return workbook
            .sheet_by_name(current_sheet)
            .map(|sheet| vec![sheet.name.as_str()])
            .ok_or(FormulaUnsupportedReason::SheetNotFound);
    };
    let Some((first, last)) = selector.split_once(':') else {
        return workbook
            .sheet_by_name(selector)
            .map(|sheet| vec![sheet.name.as_str()])
            .ok_or(FormulaUnsupportedReason::SheetNotFound);
    };
    let first_index = workbook
        .sheets
        .iter()
        .position(|sheet| sheet.name.eq_ignore_ascii_case(first))
        .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
    let last_index = workbook
        .sheets
        .iter()
        .position(|sheet| sheet.name.eq_ignore_ascii_case(last))
        .ok_or(FormulaUnsupportedReason::SheetNotFound)?;
    let (start, end) = if first_index <= last_index {
        (first_index, last_index)
    } else {
        (last_index, first_index)
    };
    if end - start + 1 > MAX_RANGE_CELLS as usize {
        return Err(FormulaUnsupportedReason::RangeTooLarge);
    }
    Ok(workbook.sheets[start..=end]
        .iter()
        .map(|sheet| sheet.name.as_str())
        .collect())
}

#[cfg(test)]
fn evaluate_formula_with_refs(
    formula: &str,
    operation_budget: OperationBudget,
    resolve_ref: impl FnMut(RefRequest) -> std::result::Result<Value, FormulaUnsupportedReason>,
) -> std::result::Result<Cell, FormulaUnsupportedReason> {
    evaluate_formula_value_with_refs(formula, operation_budget, resolve_ref).map(Value::into_cell)
}

fn evaluate_formula_value_with_refs(
    formula: &str,
    operation_budget: OperationBudget,
    mut resolve_ref: impl FnMut(RefRequest) -> std::result::Result<Value, FormulaUnsupportedReason>,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let formula = formula.trim().strip_prefix('=').unwrap_or(formula.trim());
    operation_budget.charge_text_storage(formula.len())?;
    let normalized = normalize_formula_syntax(formula)?;
    let formula = normalized.as_str();
    if let Some(reason) = unsupported_formula_syntax(formula) {
        return Err(reason);
    }
    let mut parser = Parser::new(formula, operation_budget, &mut resolve_ref);
    let value = parser.parse_comparison()?;
    parser.skip_ws();
    if parser.eof() {
        Ok(value)
    } else {
        Err(FormulaUnsupportedReason::UnparsableExpression)
    }
}

fn finite_number(value: f64) -> Value {
    if value.is_finite() {
        Value::Number(value)
    } else {
        Value::Error("#NUM!".to_string())
    }
}

fn parse_excel_f64(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = trimmed.parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}

fn cell_to_value(cell: Cell) -> Value {
    match cell {
        Cell::Text(s) => Value::Text(s),
        Cell::Number(n) | Cell::Date(n) => Value::Number(n),
        Cell::Bool(b) => Value::Bool(b),
        Cell::Error(e) => Value::Error(e),
        Cell::Formula { cached, .. } => cell_to_value(*cached),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
    Blank,
    // A single-cell reference carries one scalar, never another Reference.
    // Aggregates distinguish this origin; scalar consumers inspect its value.
    Reference(Box<Value>),
    // Actual 1x1 geometry, distinct from a sparse range with one stored cell.
    SingleCellRange(Box<Value>),
    Range(Vec<Value>),
}

impl Value {
    fn scalar(&self) -> &Self {
        let mut value = self;
        while let Self::Reference(inner) = value {
            value = inner;
        }
        value
    }

    fn into_scalar(mut self) -> Self {
        while let Self::Reference(inner) = self {
            self = *inner;
        }
        self
    }

    // IF keeps the selected reference's origin, including a one-cell range.
    fn into_selected_reference(self) -> std::result::Result<Self, FormulaUnsupportedReason> {
        match self {
            Self::SingleCellRange(value) => Ok(Self::Reference(value)),
            Self::Range(_) => Err(FormulaUnsupportedReason::ArraySemantics),
            value => Ok(value),
        }
    }

    // IFERROR/IFNA and unary '+' return values. A selected missing cell is 0.
    fn function_scalar(&self) -> &Self {
        match self.scalar() {
            Self::SingleCellRange(value) => value.scalar(),
            value => value,
        }
    }

    fn into_function_value(self) -> std::result::Result<Self, FormulaUnsupportedReason> {
        let value = match self.into_scalar() {
            Self::SingleCellRange(value) => *value,
            value => value,
        };
        match value {
            Self::Range(_) => Err(FormulaUnsupportedReason::ArraySemantics),
            Self::Blank => Ok(Self::Number(0.0)),
            value => Ok(value),
        }
    }

    fn into_number(self) -> std::result::Result<f64, Value> {
        let value = self.into_scalar();
        if matches!(value, Value::Error(_)) {
            return Err(value);
        }
        value.as_number()
    }

    fn into_cell(self) -> Cell {
        match self {
            Value::Number(n) if n.is_finite() => Cell::Number(n),
            Value::Number(_) => Cell::Error("#NUM!".to_string()),
            Value::Text(s) => Cell::Text(s),
            Value::Bool(b) => Cell::Bool(b),
            Value::Error(e) => Cell::Error(e),
            Value::Blank => Cell::Text(String::new()),
            Value::Reference(value) => match *value {
                Value::Blank => Cell::Number(0.0),
                value => value.into_cell(),
            },
            Value::Range(_) | Value::SingleCellRange(_) => Cell::Error("#VALUE!".to_string()),
        }
    }

    fn as_number(&self) -> std::result::Result<f64, Value> {
        match self {
            Value::Number(n) => {
                if n.is_finite() {
                    Ok(*n)
                } else {
                    Err(Value::Error("#NUM!".to_string()))
                }
            }
            Value::Blank => Ok(0.0),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Text(s) => parse_excel_f64(s).ok_or_else(|| Value::Error("#VALUE!".to_string())),
            Value::Error(e) => Err(Value::Error(e.clone())),
            Value::Range(_) | Value::SingleCellRange(_) => Err(Value::Error("#VALUE!".to_string())),
            Value::Reference(value) => value.as_number(),
        }
    }

    fn as_text(&self) -> std::result::Result<Cow<'_, str>, Value> {
        match self {
            Value::Number(n) => Ok(Cow::Owned(crate::format_number(*n))),
            Value::Text(s) => Ok(Cow::Borrowed(s)),
            Value::Blank => Ok(Cow::Borrowed("")),
            Value::Bool(b) => Ok(Cow::Borrowed(if *b { "TRUE" } else { "FALSE" })),
            Value::Error(e) => Err(Value::Error(e.clone())),
            Value::Range(_) | Value::SingleCellRange(_) => Err(Value::Error("#VALUE!".to_string())),
            Value::Reference(value) => value.as_text(),
        }
    }

    fn as_bool(&self) -> std::result::Result<bool, Value> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Number(n) => {
                if n.is_finite() {
                    Ok(*n != 0.0)
                } else {
                    Err(Value::Error("#NUM!".to_string()))
                }
            }
            Value::Text(text) => {
                let text = text.trim();
                if text.is_empty() || text.eq_ignore_ascii_case("FALSE") {
                    Ok(false)
                } else if text.eq_ignore_ascii_case("TRUE") {
                    Ok(true)
                } else {
                    match parse_excel_f64(text) {
                        Some(n) => Ok(n != 0.0),
                        None => Err(Value::Error("#VALUE!".to_string())),
                    }
                }
            }
            Value::Blank => Ok(false),
            Value::Error(e) => Err(Value::Error(e.clone())),
            Value::Range(_) | Value::SingleCellRange(_) => Err(Value::Error("#VALUE!".to_string())),
            Value::Reference(value) => value.as_bool(),
        }
    }
}

enum RefRequest {
    Cell {
        sheet: Option<String>,
        reference: String,
    },
    Range {
        sheet: Option<String>,
        start: String,
        end: String,
    },
    Name {
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReferenceRange {
    Cells {
        start_row: u32,
        start_col: u16,
        end_row: u32,
        end_col: u16,
    },
    Rows {
        start: u32,
        end: u32,
    },
    Columns {
        start: u16,
        end: u16,
    },
}

struct Parser<'a, 'r> {
    input: &'a str,
    pos: usize,
    depth: usize,
    evaluate: bool,
    operation_budget: OperationBudget,
    resolve_ref:
        &'r mut dyn FnMut(RefRequest) -> std::result::Result<Value, FormulaUnsupportedReason>,
}

impl<'a, 'r> Parser<'a, 'r> {
    fn new(
        input: &'a str,
        operation_budget: OperationBudget,
        resolve_ref: &'r mut dyn FnMut(
            RefRequest,
        )
            -> std::result::Result<Value, FormulaUnsupportedReason>,
    ) -> Self {
        Self {
            input,
            pos: 0,
            depth: 0,
            evaluate: true,
            operation_budget,
            resolve_ref,
        }
    }

    fn parse_in_mode(
        &mut self,
        evaluate: bool,
    ) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let previous = self.evaluate;
        self.evaluate = evaluate;
        let result = self.parse_comparison();
        self.evaluate = previous;
        result
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    /// Enter a bounded recursion level. Must be paired with `exit_depth`
    /// whenever this returns `Ok`. Returns a typed error instead of letting
    /// adversarially nested input (deep parens, nested function calls, or
    /// long unary-operator chains) recurse past a safe stack budget.
    fn enter_depth(&mut self) -> std::result::Result<(), FormulaUnsupportedReason> {
        self.depth += 1;
        if self.depth > MAX_EXPR_DEPTH {
            self.depth -= 1;
            return Err(FormulaUnsupportedReason::ExpressionTooComplex);
        }
        Ok(())
    }

    fn exit_depth(&mut self) {
        self.depth -= 1;
    }

    fn charge_operation(&mut self) -> std::result::Result<(), FormulaUnsupportedReason> {
        self.operation_budget.charge()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace()) {
            self.bump();
        }
    }

    fn parse_comparison(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let mut left = self.parse_concat()?;
        loop {
            self.skip_ws();
            let Some(op) = self.consume_comparison_op() else {
                return Ok(left);
            };
            self.charge_operation()?;
            let right = self.parse_concat()?;
            left = if self.evaluate {
                compare_values(left, right, op)
            } else {
                Value::Blank
            };
        }
    }

    fn parse_concat(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let mut left = self.parse_add()?;
        loop {
            self.skip_ws();
            if !self.consume_char('&') {
                return Ok(left);
            }
            self.charge_operation()?;
            let right = self.parse_add()?;
            left = if self.evaluate {
                binary_text(left, right, &self.operation_budget)?
            } else {
                Value::Blank
            };
        }
    }

    fn parse_add(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let mut left = self.parse_mul()?;
        loop {
            self.skip_ws();
            if self.consume_char('+') {
                self.charge_operation()?;
                let right = self.parse_mul()?;
                left = if self.evaluate {
                    binary_number(left, right, |a, b| a + b)
                } else {
                    Value::Blank
                };
            } else if self.consume_char('-') {
                self.charge_operation()?;
                let right = self.parse_mul()?;
                left = if self.evaluate {
                    binary_number(left, right, |a, b| a - b)
                } else {
                    Value::Blank
                };
            } else {
                return Ok(left);
            }
        }
    }

    fn parse_mul(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let mut left = self.parse_power()?;
        loop {
            self.skip_ws();
            if self.consume_char('*') {
                self.charge_operation()?;
                let right = self.parse_power()?;
                left = if self.evaluate {
                    binary_number(left, right, |a, b| a * b)
                } else {
                    Value::Blank
                };
            } else if self.consume_char('/') {
                self.charge_operation()?;
                let right = self.parse_power()?;
                left = if self.evaluate {
                    match (left.into_number(), right.into_number()) {
                        (Err(e), _) | (_, Err(e)) => e,
                        (Ok(_), Ok(0.0)) => Value::Error("#DIV/0!".to_string()),
                        (Ok(a), Ok(b)) => finite_number(a / b),
                    }
                } else {
                    Value::Blank
                };
            } else {
                return Ok(left);
            }
        }
    }

    fn parse_power(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        // Excel evaluates chained '^' left-to-right ("2^3^2" == (2^3)^2 ==
        // 64), so fold left-associatively instead of self-recursing on the
        // right operand (which both mis-associated and made the operator an
        // unbounded adversarial-recursion path).
        let mut left = self.parse_unary()?;
        loop {
            self.skip_ws();
            if !self.consume_char('^') {
                return Ok(left);
            }
            self.charge_operation()?;
            let right = self.parse_unary()?;
            left = if self.evaluate {
                binary_power(left, right)
            } else {
                Value::Blank
            };
        }
    }

    fn parse_unary(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.enter_depth()?;
        let result = self.parse_unary_inner();
        self.exit_depth();
        result
    }

    fn parse_unary_inner(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.skip_ws();
        if self.consume_char('+') {
            self.charge_operation()?;
            let value = self.parse_unary()?;
            return if self.evaluate {
                value.into_function_value()
            } else {
                Ok(Value::Blank)
            };
        }
        if self.consume_char('-') {
            self.charge_operation()?;
            let value = self.parse_unary()?;
            return Ok(if self.evaluate {
                match value.into_number() {
                    Ok(n) => finite_number(-n),
                    Err(e) => e,
                }
            } else {
                Value::Blank
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let mut value = self.parse_primary()?;
        loop {
            self.skip_ws();
            if self.consume_char('%') {
                self.charge_operation()?;
                value = if self.evaluate {
                    match value.into_number() {
                        Ok(n) => finite_number(n / 100.0),
                        Err(e) => e,
                    }
                } else {
                    Value::Blank
                };
            } else if self.consume_char('#') {
                if self.evaluate {
                    return Err(FormulaUnsupportedReason::ArraySemantics);
                }
                value = Value::Blank;
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_primary(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        // Bound recursion here: this is the single re-entry point for both
        // parenthesized sub-expressions ('(' below) and function-call
        // arguments (parsed via parse_comparison in parse_identifier), so
        // guarding it catches adversarial nesting from either path.
        self.enter_depth()?;
        let result = self
            .charge_operation()
            .and_then(|()| self.parse_primary_inner());
        self.exit_depth();
        result
    }

    fn parse_primary_inner(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.skip_ws();
        match self.peek() {
            Some('"') => self.parse_string().map(|text| {
                if self.evaluate {
                    Value::Text(text)
                } else {
                    Value::Blank
                }
            }),
            Some('\'') => self.parse_quoted_sheet_reference(),
            Some('#') => self.parse_error().map(|error| {
                if self.evaluate {
                    Value::Error(error)
                } else {
                    Value::Blank
                }
            }),
            Some('$') => self.parse_unqualified_reference(),
            Some('0'..='9') if self.starts_whole_row_range() => self.parse_unqualified_reference(),
            Some('0'..='9') | Some('.') => self.parse_number(),
            Some('(') => {
                self.bump();
                let value = self.parse_comparison()?;
                self.skip_ws();
                if self.consume_char(')') {
                    Ok(value)
                } else {
                    Err(FormulaUnsupportedReason::UnparsableExpression)
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => self.parse_identifier(),
            _ => Err(FormulaUnsupportedReason::UnparsableExpression),
        }
    }

    fn parse_identifier(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'))
        {
            self.bump();
        }
        let ident = self.input[start..self.pos].to_string();
        let ident_upper = ident.to_ascii_uppercase();
        self.skip_ws();
        if self.consume_char('!') {
            return self.parse_sheet_reference(ident);
        }
        if self.consume_char('(') {
            if !self.evaluate {
                self.skip_ws();
                if self.consume_char(')') {
                    self.charge_operation()?;
                    return Ok(Value::Blank);
                }
                loop {
                    let _ = self.parse_comparison()?;
                    self.skip_ws();
                    if self.consume_char(')') {
                        self.charge_operation()?;
                        return Ok(Value::Blank);
                    }
                    if self.consume_char(',') {
                        continue;
                    }
                    return Err(FormulaUnsupportedReason::UnparsableExpression);
                }
            }
            // MS-XLSX §2.2.3 lists this exact future-function storage spelling.
            let function = match ident_upper.as_str() {
                "_XLFN.IFNA" => "IFNA",
                name => name,
            };
            if function == "IF" {
                return self.parse_if();
            }
            if function == "IFERROR" {
                return self.parse_iferror(false);
            }
            if function == "IFNA" {
                return self.parse_iferror(true);
            }
            if is_volatile(function) {
                return Err(FormulaUnsupportedReason::Volatile);
            }
            if is_dynamic_array_function(function) {
                return Err(FormulaUnsupportedReason::ArraySemantics);
            }
            if !is_deterministic_function(function) {
                return Err(FormulaUnsupportedReason::UnsupportedFunction);
            };
            let mut args = Vec::new();
            self.skip_ws();
            if self.consume_char(')') {
                self.charge_operation()?;
                return evaluate_function(function, &args, &self.operation_budget);
            }
            loop {
                args.push(self.parse_comparison()?);
                self.skip_ws();
                if self.consume_char(')') {
                    self.charge_operation()?;
                    return evaluate_function(function, &args, &self.operation_budget);
                }
                if self.consume_char(',') {
                    continue;
                }
                return Err(FormulaUnsupportedReason::UnparsableExpression);
            }
        }
        if self.consume_char(':') {
            let after_colon = self.pos;
            self.skip_ws();
            let second_start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                self.bump();
            }
            let second_sheet = self.input[second_start..self.pos].to_string();
            self.skip_ws();
            if !second_sheet.is_empty() && self.consume_char('!') {
                return self.parse_sheet_reference(format!("{ident}:{second_sheet}"));
            }
            self.pos = after_colon;
            self.skip_ws();
            let end = self.parse_reference_endpoint()?;
            if parse_reference_range(&ident, &end).is_none() {
                return Err(FormulaUnsupportedReason::UnparsableExpression);
            }
            if !self.evaluate {
                return Ok(Value::Blank);
            }
            return (self.resolve_ref)(RefRequest::Range {
                sheet: None,
                start: ident.clone(),
                end,
            });
        }
        if parse_a1_ref(&ident).is_some() {
            if !self.evaluate {
                return Ok(Value::Blank);
            }
            return (self.resolve_ref)(RefRequest::Cell {
                sheet: None,
                reference: ident,
            });
        }
        match ident_upper.as_str() {
            "TRUE" => Ok(if self.evaluate {
                Value::Bool(true)
            } else {
                Value::Blank
            }),
            "FALSE" => Ok(if self.evaluate {
                Value::Bool(false)
            } else {
                Value::Blank
            }),
            _ => {
                if !self.evaluate {
                    Ok(Value::Blank)
                } else {
                    (self.resolve_ref)(RefRequest::Name { name: ident })
                }
            }
        }
    }

    fn parse_if(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.skip_ws();
        if self.consume_char(')') {
            self.charge_operation()?;
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        let cond_val = self.parse_comparison()?;
        self.skip_ws();
        if self.consume_char(')') {
            self.charge_operation()?;
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        if !self.consume_char(',') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }

        let condition = cond_val.as_bool();
        let eval_true = matches!(condition, Ok(true));
        let true_val = self.parse_in_mode(eval_true)?;
        self.skip_ws();

        let mut arg_count = 2usize;
        let mut false_val = Value::Bool(false);
        if self.consume_char(',') {
            arg_count = 3;
            let eval_false = matches!(condition, Ok(false));
            false_val = self.parse_in_mode(eval_false)?;
            self.skip_ws();
            while self.consume_char(',') {
                arg_count += 1;
                let _ = self.parse_in_mode(false)?;
                self.skip_ws();
            }
        }
        if !self.consume_char(')') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        self.charge_operation()?;
        if !(2..=3).contains(&arg_count) {
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        let selected = match condition {
            Ok(true) => true_val,
            Ok(false) => false_val,
            Err(error) => return Ok(error),
        };
        self.operation_budget.reserve_value_copy(&selected)?;
        selected.into_selected_reference()
    }

    fn parse_iferror(
        &mut self,
        only_na: bool,
    ) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.skip_ws();
        if self.consume_char(')') {
            self.charge_operation()?;
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        let primary = self.parse_comparison()?;
        self.skip_ws();
        if self.consume_char(')') {
            self.charge_operation()?;
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        if !self.consume_char(',') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }

        let is_range = matches!(primary, Value::Range(_));
        let replace = !is_range
            && matches!(primary.function_scalar(), Value::Error(error) if !only_na || error == "#N/A");
        let fallback = self.parse_in_mode(replace)?;
        self.skip_ws();

        let mut arg_count = 2usize;
        while self.consume_char(',') {
            arg_count += 1;
            let _ = self.parse_in_mode(false)?;
            self.skip_ws();
        }
        if !self.consume_char(')') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        self.charge_operation()?;
        if arg_count != 2 {
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        if is_range {
            return Err(FormulaUnsupportedReason::ArraySemantics);
        }
        let chosen = if replace { fallback } else { primary };
        self.operation_budget.reserve_value_copy(&chosen)?;
        chosen.into_function_value()
    }

    fn parse_quoted_sheet_reference(
        &mut self,
    ) -> std::result::Result<Value, FormulaUnsupportedReason> {
        if !self.consume_char('\'') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        let mut sheet = String::new();
        loop {
            match self.bump() {
                Some('\'') if self.consume_char('\'') => sheet.push('\''),
                Some('\'') => break,
                Some(c) => sheet.push(c),
                None => return Err(FormulaUnsupportedReason::UnparsableExpression),
            }
        }
        self.skip_ws();
        if !self.consume_char('!') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        self.parse_sheet_reference(sheet)
    }

    fn parse_sheet_reference(
        &mut self,
        sheet: String,
    ) -> std::result::Result<Value, FormulaUnsupportedReason> {
        self.skip_ws();
        let start = self.parse_reference_endpoint()?;
        self.skip_ws();
        if self.consume_char(':') {
            self.skip_ws();
            let end = self.parse_reference_endpoint()?;
            if parse_reference_range(&start, &end).is_none() {
                return Err(FormulaUnsupportedReason::UnparsableExpression);
            }
            if !self.evaluate {
                return Ok(Value::Blank);
            }
            return (self.resolve_ref)(RefRequest::Range {
                sheet: Some(sheet),
                start,
                end,
            });
        }
        if parse_a1_ref(&start).is_none() {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        if !self.evaluate {
            return Ok(Value::Blank);
        }
        (self.resolve_ref)(RefRequest::Cell {
            sheet: Some(sheet),
            reference: start,
        })
    }

    fn parse_unqualified_reference(
        &mut self,
    ) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let start = self.parse_reference_endpoint()?;
        self.skip_ws();
        if self.consume_char(':') {
            self.skip_ws();
            let end = self.parse_reference_endpoint()?;
            if parse_reference_range(&start, &end).is_none() {
                return Err(FormulaUnsupportedReason::UnparsableExpression);
            }
            if !self.evaluate {
                return Ok(Value::Blank);
            }
            return (self.resolve_ref)(RefRequest::Range {
                sheet: None,
                start,
                end,
            });
        }
        if parse_a1_ref(&start).is_none() {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        if !self.evaluate {
            return Ok(Value::Blank);
        }
        (self.resolve_ref)(RefRequest::Cell {
            sheet: None,
            reference: start,
        })
    }

    fn parse_reference_endpoint(
        &mut self,
    ) -> std::result::Result<String, FormulaUnsupportedReason> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '$') {
            self.bump();
        }
        if start == self.pos {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        let reference = self.input[start..self.pos].to_string();
        if parse_a1_ref(&reference).is_some()
            || parse_whole_row_ref(&reference).is_some()
            || parse_whole_col_ref(&reference).is_some()
        {
            Ok(reference)
        } else {
            Err(FormulaUnsupportedReason::UnparsableExpression)
        }
    }

    fn starts_whole_row_range(&self) -> bool {
        let mut chars = self.input[self.pos..].chars().peekable();
        if chars.peek() == Some(&'$') {
            chars.next();
        }
        let mut digits = 0usize;
        while chars.peek().is_some_and(char::is_ascii_digit) {
            chars.next();
            digits += 1;
        }
        while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
            chars.next();
        }
        digits > 0 && chars.next() == Some(':')
    }

    fn parse_string(&mut self) -> std::result::Result<String, FormulaUnsupportedReason> {
        if !self.consume_char('"') {
            return Err(FormulaUnsupportedReason::UnparsableExpression);
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') if self.consume_char('"') => {
                    if self.evaluate {
                        self.operation_budget.grow_text(out.len(), 1)?;
                        out.push('"');
                    }
                }
                Some('"') => return Ok(out),
                Some(c) => {
                    if self.evaluate {
                        self.operation_budget.grow_text(out.len(), c.len_utf8())?;
                        out.push(c);
                    }
                }
                None => return Err(FormulaUnsupportedReason::UnparsableExpression),
            }
        }
    }

    fn parse_number(&mut self) -> std::result::Result<Value, FormulaUnsupportedReason> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        {
            let c = self.peek().unwrap_or_default();
            if matches!(c, '+' | '-') && self.pos > start {
                let prev = self.input[..self.pos]
                    .chars()
                    .next_back()
                    .unwrap_or_default();
                if !matches!(prev, 'e' | 'E') {
                    break;
                }
            }
            self.bump();
        }
        let parsed = self.input[start..self.pos]
            .parse::<f64>()
            .map_err(|_| FormulaUnsupportedReason::UnparsableExpression)?;
        Ok(if self.evaluate {
            finite_number(parsed)
        } else {
            Value::Blank
        })
    }

    fn parse_error(&mut self) -> std::result::Result<String, FormulaUnsupportedReason> {
        // Try the fixed canonical error literals first (greedy exact match
        // at the current position) so #N/A and #DIV/0! -- the two literals
        // that contain a '/', which the generic operator-stopping scan below
        // would otherwise cut short -- parse correctly. Only fall back to
        // the generic scan for an unrecognized "#..." token.
        for literal in error_literals() {
            if self.input[self.pos..].starts_with(literal) {
                self.pos += literal.len();
                if !self.evaluate {
                    return Ok(String::new());
                }
                self.operation_budget.grow_text(0, literal.len())?;
                return Ok(literal.to_string());
            }
        }
        let start = self.pos;
        while matches!(self.peek(), Some(c) if !c.is_whitespace() && !matches!(c, ')' | ',' | '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>'))
        {
            self.bump();
        }
        if !self.evaluate {
            return Ok(String::new());
        }
        self.operation_budget.grow_text(0, self.pos - start)?;
        Ok(self.input[start..self.pos].to_string())
    }

    fn consume_comparison_op(&mut self) -> Option<CompareOp> {
        for (text, op) in [
            ("<>", CompareOp::Ne),
            ("<=", CompareOp::Le),
            (">=", CompareOp::Ge),
            ("=", CompareOp::Eq),
            ("<", CompareOp::Lt),
            (">", CompareOp::Gt),
        ] {
            if self.input[self.pos..].starts_with(text) {
                self.pos += text.len();
                return Some(op);
            }
        }
        None
    }

    fn consume_char(&mut self, needle: char) -> bool {
        if self.peek() == Some(needle) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }
}

#[derive(Debug, Clone, Copy)]
enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn is_deterministic_function(ident: &str) -> bool {
    matches!(
        ident,
        "SUM"
            | "MIN"
            | "MAX"
            | "AVERAGE"
            | "COUNT"
            | "COUNTA"
            | "IF"
            | "IFERROR"
            | "IFNA"
            | "ROUND"
            | "ROUNDUP"
            | "ROUNDDOWN"
            | "ABS"
            | "INT"
            | "MOD"
            | "LEN"
            | "TRIM"
            | "UPPER"
            | "LOWER"
            | "LEFT"
            | "RIGHT"
            | "MID"
            | "CONCATENATE"
            | "AND"
            | "OR"
            | "NOT"
            | "ISNA"
            | "ISERROR"
            | "ISNUMBER"
            | "ISTEXT"
            | "ISBLANK"
            | "EXACT"
            | "VALUE"
            | "TRUNC"
            | "SIGN"
            | "SQRT"
            | "POWER"
            | "PRODUCT"
    )
}

fn evaluate_function(
    ident: &str,
    args: &[Value],
    budget: &OperationBudget,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if !valid_function_arity(ident, args.len()) {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    for arg in args {
        budget.reserve_value_copy(arg)?;
    }
    match ident {
        "SUM" => Ok(eval_sum(args)),
        "MIN" => Ok(eval_number_fold(args, f64::INFINITY, f64::min)),
        "MAX" => Ok(eval_number_fold(args, f64::NEG_INFINITY, f64::max)),
        "AVERAGE" => Ok(eval_average(args)),
        "COUNT" => Ok(eval_count(args)),
        "COUNTA" => Ok(eval_counta(args)),
        "IF" => eval_if(args),
        "IFERROR" => eval_iferror(args, false),
        "IFNA" => eval_iferror(args, true),
        "ROUND" => eval_round(args, RoundKind::Standard),
        "ROUNDUP" => eval_round(args, RoundKind::AwayFromZero),
        "ROUNDDOWN" => eval_round(args, RoundKind::TowardZero),
        "ABS" => eval_unary_numeric(args, f64::abs),
        "INT" => eval_unary_numeric(args, f64::floor),
        "TRUNC" => eval_trunc(args),
        "SIGN" => eval_sign(args),
        "SQRT" => eval_sqrt(args),
        "POWER" => eval_power(args),
        "PRODUCT" => Ok(eval_product(args)),
        "MOD" => eval_mod(args),
        "LEN" => eval_len(args),
        "TRIM" => eval_trim(args),
        "UPPER" => eval_case(args, true, budget),
        "LOWER" => eval_case(args, false, budget),
        "LEFT" => eval_left_or_right(args, true),
        "RIGHT" => eval_left_or_right(args, false),
        "MID" => eval_mid(args),
        "CONCATENATE" => eval_concat(args, budget),
        "AND" => eval_and_or_or(args, false),
        "OR" => eval_and_or_or(args, true),
        "NOT" => eval_not(args),
        "ISNA" => evaluate_scalar_function(args, |scalar| eval_error_check(scalar, "#N/A")),
        "ISERROR" => evaluate_scalar_function(args, eval_any_error),
        "ISNUMBER" => evaluate_scalar_function(args, eval_is_number),
        "ISTEXT" => evaluate_scalar_function(args, eval_is_text),
        "ISBLANK" => evaluate_scalar_function(args, eval_is_blank),
        "EXACT" => eval_exact(args),
        "VALUE" => eval_value(args),
        _ => Err(FormulaUnsupportedReason::UnsupportedFunction),
    }
}

fn valid_function_arity(ident: &str, count: usize) -> bool {
    match ident {
        "SUM" | "MIN" | "MAX" | "AVERAGE" | "COUNT" | "COUNTA" | "PRODUCT" => count <= 255,
        "IF" => (2..=3).contains(&count),
        "ROUND" | "ROUNDUP" | "ROUNDDOWN" | "MOD" | "POWER" | "EXACT" | "IFERROR" | "IFNA" => {
            count == 2
        }
        "ABS" | "INT" | "LEN" | "TRIM" | "UPPER" | "LOWER" | "NOT" | "ISNA" | "ISERROR"
        | "ISNUMBER" | "ISTEXT" | "ISBLANK" | "VALUE" | "SIGN" | "SQRT" => count == 1,
        "LEFT" | "RIGHT" | "TRUNC" => (1..=2).contains(&count),
        "MID" => count == 3,
        "CONCATENATE" | "AND" | "OR" => (1..=255).contains(&count),
        _ => true,
    }
}

#[derive(Clone, Copy)]
enum RoundKind {
    Standard,
    AwayFromZero,
    TowardZero,
}

fn for_each_value<'a>(
    values: &'a [Value],
    in_range: bool,
    visit: &mut impl FnMut(&'a Value, bool) -> std::result::Result<(), Value>,
) -> std::result::Result<(), Value> {
    // Excel aggregates distinguish literal values from cell/range inputs.
    // https://learn.microsoft.com/en-us/office/vba/api/excel.worksheetfunction.sum
    for value in values {
        match value {
            Value::Range(values) => for_each_value(values, true, visit)?,
            Value::Reference(value) | Value::SingleCellRange(value) => visit(value.scalar(), true)?,
            value => visit(value, in_range)?,
        }
    }
    Ok(())
}

fn aggregate_number(value: &Value, in_range: bool) -> std::result::Result<Option<f64>, Value> {
    match value {
        Value::Number(number) => {
            if number.is_finite() {
                Ok(Some(*number))
            } else {
                Err(Value::Error("#NUM!".to_string()))
            }
        }
        Value::Bool(number) if !in_range => Ok(Some(if *number { 1.0 } else { 0.0 })),
        Value::Bool(_) => Ok(None),
        Value::Text(text) => {
            if in_range {
                return Ok(None);
            }
            parse_excel_f64(text)
                .map(Some)
                .ok_or_else(|| Value::Error("#VALUE!".to_string()))
        }
        Value::Blank => Ok(None),
        Value::Error(error) => Err(Value::Error(error.clone())),
        Value::Range(_) | Value::Reference(_) | Value::SingleCellRange(_) => {
            Err(Value::Error("#VALUE!".to_string()))
        }
    }
}

fn count_if_number_like(value: &Value, in_range: bool) -> std::result::Result<bool, Value> {
    // COUNT ignores errors even when passed directly.
    // https://support.microsoft.com/en-us/excel/functions/count-function
    match value {
        Value::Number(n) => Ok(n.is_finite()),
        Value::Text(text) if !in_range => Ok(parse_excel_f64(text).is_some()),
        Value::Bool(_) if !in_range => Ok(true),
        Value::Blank => Ok(false),
        Value::Text(_)
        | Value::Bool(_)
        | Value::Error(_)
        | Value::Range(_)
        | Value::Reference(_)
        | Value::SingleCellRange(_) => Ok(false),
    }
}

fn eval_sum(args: &[Value]) -> Value {
    let mut total = 0.0;
    let mut have_any = false;
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        if let Some(number) = aggregate_number(value, in_range)? {
            total += number;
            have_any = true;
        }
        Ok(())
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }
    if have_any {
        finite_number(total)
    } else {
        Value::Number(0.0)
    }
}

fn eval_number_fold(args: &[Value], init: f64, f: fn(f64, f64) -> f64) -> Value {
    let mut acc = init;
    let mut seen = false;
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        if let Some(number) = aggregate_number(value, in_range)? {
            acc = f(acc, number);
            seen = true;
        }
        Ok(())
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }
    if seen {
        finite_number(acc)
    } else {
        Value::Number(0.0)
    }
}

fn eval_average(args: &[Value]) -> Value {
    let mut total = 0.0;
    let mut count = 0;
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        if let Some(number) = aggregate_number(value, in_range)? {
            total += number;
            count += 1;
        }
        Ok(())
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }
    if count == 0 {
        Value::Error("#DIV/0!".to_string())
    } else {
        finite_number(total / count as f64)
    }
}

fn eval_count(args: &[Value]) -> Value {
    let mut count = 0;
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        if count_if_number_like(value, in_range)? {
            count += 1;
        }
        Ok(())
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }

    Value::Number(count as f64)
}

fn eval_counta(args: &[Value]) -> Value {
    let mut count = 0;
    let mut visit = |value: &Value, _in_range: bool| -> std::result::Result<(), Value> {
        match value {
            Value::Blank => Ok(()),
            _ => {
                count += 1;
                Ok(())
            }
        }
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }
    Value::Number(count as f64)
}

fn eval_if(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if !(2..=3).contains(&args.len()) {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    let condition = match args[0].as_bool() {
        Ok(condition) => condition,
        Err(error) => return Ok(error),
    };
    let true_value = args.get(1).cloned().unwrap_or(Value::Bool(false));
    let false_value = args.get(2).cloned().unwrap_or(Value::Bool(false));
    if condition { true_value } else { false_value }.into_selected_reference()
}

fn eval_iferror(
    args: &[Value],
    only_na: bool,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if matches!(args[0], Value::Range(_)) {
        return Err(FormulaUnsupportedReason::ArraySemantics);
    }
    let replace =
        matches!(args[0].function_scalar(), Value::Error(error) if !only_na || error == "#N/A");
    if replace {
        args[1].clone()
    } else {
        args[0].clone()
    }
    .into_function_value()
}

fn eval_round(
    args: &[Value],
    kind: RoundKind,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    let digits = match required_number(args, 1) {
        Ok(digits) => digits,
        Err(error) => return Ok(error),
    };
    Ok(decimal_round_value(number, digits, kind))
}

fn decimal_round_value(number: f64, digits: f64, kind: RoundKind) -> Value {
    let rounded = digits
        .is_finite()
        .then(|| round_decimal(number, digits.trunc() as i32, kind))
        .flatten();
    match rounded {
        Some(number) => finite_number(number),
        None => Value::Error("#NUM!".to_string()),
    }
}

fn round_decimal(number: f64, precision: i32, kind: RoundKind) -> Option<f64> {
    // Keep the existing finite/nonzero decimal-scale boundary (e.g. +/-400).
    // Do not multiply the input by this scale: a finite result can otherwise
    // overflow, or binary noise can incorrectly cross a decimal step (#134).
    let factor = 10_f64.powi(precision);
    if !number.is_finite() || !factor.is_finite() || factor == 0.0 {
        return None;
    }
    if number == 0.0 {
        return Some(number);
    }

    // Installed Excel reference/neighbor/residue probes support 15 significant
    // decimal digits here. This is a rounding-function policy, not a change to
    // literal parsing or general arithmetic. ROUND's tie is then away from zero:
    // https://support.microsoft.com/en-us/excel/functions/round-function
    // Fixed precision and binary64's exponent range bound this string to 22 bytes.
    let scientific = format!("{:.14e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e')?;
    let mut coefficient = 0_u64;
    for byte in mantissa.bytes().filter(|&byte| byte != b'.') {
        let digit = byte.checked_sub(b'0').filter(|&digit| digit <= 9)?;
        coefficient = coefficient.checked_mul(10)?.checked_add(u64::from(digit))?;
    }
    let shift = i64::from(exponent.parse::<i32>().ok()?) - 14 + i64::from(precision);
    if shift >= 0 {
        // Returning the original binary value would retain arithmetic residue
        // even though no digits of the normalized coefficient are discarded.
        let canonical = scientific.parse::<f64>().ok()?;
        return canonical.is_finite().then(|| canonical.copysign(number));
    }

    let discarded = -shift;
    let rounded = if discarded > 15 {
        // The coefficient is smaller than half this step. Avoid constructing a
        // power whose size is selected by the formula's precision argument.
        u64::from(matches!(kind, RoundKind::AwayFromZero))
    } else {
        let divisor = 10_u64.checked_pow(u32::try_from(discarded).ok()?)?;
        let quotient = coefficient / divisor;
        let remainder = coefficient % divisor;
        let increment = match kind {
            RoundKind::Standard => remainder >= divisor / 2,
            RoundKind::AwayFromZero => remainder != 0,
            RoundKind::TowardZero => false,
        };
        quotient.checked_add(u64::from(increment))?
    };
    // Parse one bounded decimal result instead of multiplying/dividing by an
    // approximate binary power of ten and reintroducing a rounding error.
    let result = format!("{rounded}e{}", -i64::from(precision))
        .parse::<f64>()
        .ok()?;
    result.is_finite().then(|| result.copysign(number))
}

fn eval_unary_numeric(
    args: &[Value],
    f: fn(f64) -> f64,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    Ok(finite_number(f(number)))
}

fn eval_trunc(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    let digits = match args.get(1) {
        Some(value) => match value.as_number() {
            Ok(value) => value,
            Err(error) => return Ok(error),
        },
        None => 0.0,
    };
    Ok(decimal_round_value(number, digits, RoundKind::TowardZero))
}

fn eval_sqrt(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    if number < 0.0 || !number.is_finite() {
        Ok(Value::Error("#NUM!".to_string()))
    } else {
        Ok(finite_number(number.sqrt()))
    }
}

fn eval_sign(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    Ok(Value::Number(if number > 0.0 {
        1.0
    } else if number < 0.0 {
        -1.0
    } else {
        0.0
    }))
}

fn eval_power(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let number = match required_number(args, 0) {
        Ok(number) => number,
        Err(error) => return Ok(error),
    };
    let power = match required_number(args, 1) {
        Ok(power) => power,
        Err(error) => return Ok(error),
    };
    Ok(numeric_power(number, power))
}

fn eval_mod(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let numerator = match required_number(args, 0) {
        Ok(numerator) => numerator,
        Err(error) => return Ok(error),
    };
    let denominator = match required_number(args, 1) {
        Ok(denominator) => denominator,
        Err(error) => return Ok(error),
    };
    if denominator == 0.0 {
        return Ok(Value::Error("#DIV/0!".to_string()));
    }
    // Excel's MOD takes the sign of the divisor (MOD(n,d) == n - d*FLOOR(n/d)),
    // unlike Rust's truncating '%' which takes the sign of the dividend.
    let quotient = (numerator / denominator).floor();
    if !quotient.is_finite() {
        return Ok(Value::Error("#NUM!".to_string()));
    }
    Ok(finite_number(numerator - denominator * quotient))
}

fn eval_product(args: &[Value]) -> Value {
    let mut product = 1.0;
    let mut have_any = false;
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        if let Some(number) = aggregate_number(value, in_range)? {
            product *= number;
            have_any = true;
        }
        Ok(())
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return error;
    }
    if have_any {
        finite_number(product)
    } else {
        Value::Number(0.0)
    }
}

fn eval_len(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let text = match required_text(args, 0) {
        Ok(text) => text,
        Err(error) => return Ok(error),
    };
    Ok(Value::Number(text.chars().count() as f64))
}

fn eval_trim(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let text = match required_text(args, 0) {
        Ok(text) => text,
        Err(error) => return Ok(error),
    };
    Ok(Value::Text(
        text.split(' ')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    ))
}

fn eval_case(
    args: &[Value],
    upper: bool,
    budget: &OperationBudget,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let text = match required_text(args, 0) {
        Ok(text) => text,
        Err(error) => return Ok(error),
    };
    let mut out = String::new();
    if upper {
        for c in text.chars().flat_map(char::to_uppercase) {
            budget.grow_text(out.len(), c.len_utf8())?;
            out.push(c);
        }
    } else {
        // Final sigma is context-sensitive but has the same UTF-8 length as
        // ordinary sigma. Count exact Unicode expansion before allocating.
        let size = text
            .chars()
            .flat_map(char::to_lowercase)
            .try_fold(0usize, |size, c| {
                size.checked_add(c.len_utf8())
                    .ok_or(FormulaUnsupportedReason::TextLimitExceeded)
            })?;
        budget.grow_text(0, size)?;
        out = text.to_lowercase();
    }
    Ok(Value::Text(out))
}

fn eval_left_or_right(
    args: &[Value],
    from_left: bool,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let text = match required_text(args, 0) {
        Ok(text) => text,
        Err(error) => return Ok(error),
    };
    let mut count = 1usize;
    if let Some(value) = args.get(1) {
        // Match the Result explicitly instead of collapsing it with `.ok()`:
        // an error argument (e.g. from 1/0) must propagate, and non-numeric
        // non-error text must be #VALUE!, not silently fall back to the
        // default count of 1.
        let raw_count = match value.as_number() {
            Ok(raw_count) => raw_count,
            Err(error) => return Ok(error),
        };
        if !raw_count.is_finite() {
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        let rounded = raw_count.trunc();
        if rounded < 0.0 {
            return Ok(Value::Error("#VALUE!".to_string()));
        }
        if rounded == 0.0 {
            return Ok(Value::Text(String::new()));
        }
        let chars = text.chars().count() as f64;
        if rounded > chars {
            count = chars as usize;
        } else {
            count = rounded as usize;
        }
    }
    let chars: Vec<char> = text.chars().collect();
    if from_left {
        Ok(Value::Text(chars.into_iter().take(count).collect()))
    } else {
        let skip = chars.len().saturating_sub(count);
        Ok(Value::Text(chars.into_iter().skip(skip).collect()))
    }
}

fn eval_mid(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let text = match required_text(args, 0) {
        Ok(text) => text,
        Err(error) => return Ok(error),
    };
    let start = match required_number(args, 1) {
        Ok(start) => start,
        Err(error) => return Ok(error),
    };
    let len = match required_number(args, 2) {
        Ok(len) => len,
        Err(error) => return Ok(error),
    };
    if start <= 0.0 || len < 0.0 || !start.is_finite() || !len.is_finite() {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    let start = start.trunc() as usize;
    let len = len.trunc() as usize;
    let chars: Vec<char> = text.chars().collect();
    if start == 0 || start > chars.len() || len == 0 {
        return Ok(Value::Text(String::new()));
    }
    let start = start - 1;
    // Clamp defensively: `len` comes from a truncated/saturated f64 with no
    // upper bound, so a huge length literal must not be added to `start`
    // with a raw unchecked '+' (that overflows/panics). Mirror the
    // LEFT/RIGHT clamping style (saturating arithmetic against chars.len()).
    let end = start.saturating_add(len).min(chars.len());
    Ok(Value::Text(chars[start..end].iter().collect()))
}

fn eval_concat(
    args: &[Value],
    budget: &OperationBudget,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let mut out = String::new();
    for arg in args {
        match arg.as_text() {
            Ok(text) => {
                budget.grow_text(out.len(), text.len())?;
                out.push_str(&text);
            }
            Err(error) => return Ok(error),
        }
    }
    Ok(Value::Text(out))
}

fn eval_and_or_or(
    args: &[Value],
    any_true: bool,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if args.is_empty() {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    let mut truth_values = Vec::new();
    let mut visit = |value: &Value, in_range: bool| -> std::result::Result<(), Value> {
        match (value, in_range) {
            (Value::Text(_) | Value::Blank, true) => Ok(()),
            (Value::Text(text), false)
                if !text.trim().eq_ignore_ascii_case("TRUE")
                    && !text.trim().eq_ignore_ascii_case("FALSE") =>
            {
                Ok(())
            }
            (Value::Error(error), _) => Err(Value::Error(error.clone())),
            _ => {
                truth_values.push(value.as_bool()?);
                Ok(())
            }
        }
    };
    if let Err(error) = for_each_value(args, false, &mut visit) {
        return Ok(error);
    }
    if truth_values.is_empty() {
        Ok(Value::Error("#VALUE!".to_string()))
    } else if any_true {
        Ok(Value::Bool(truth_values.into_iter().any(|value| value)))
    } else {
        Ok(Value::Bool(truth_values.into_iter().all(|value| value)))
    }
}

fn eval_not(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let Some(value) = args.first() else {
        return Ok(Value::Error("#VALUE!".to_string()));
    };
    let value = match value.as_bool() {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    Ok(Value::Bool(!value))
}

/// Inspect borrowed scalar type without coercion; actual arrays stay unsupported.
fn evaluate_scalar_function(
    args: &[Value],
    inspect: impl FnOnce(&[Value]) -> Value,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let [value] = args else {
        return Ok(Value::Error("#VALUE!".to_string()));
    };
    let scalar = value.function_scalar();
    if matches!(scalar, Value::Range(_)) {
        return Err(FormulaUnsupportedReason::ArraySemantics);
    }
    Ok(inspect(std::slice::from_ref(scalar)))
}

fn eval_error_check(args: &[Value], target: &str) -> Value {
    let Some(value) = args.first() else {
        return Value::Error("#VALUE!".to_string());
    };
    if let Value::Error(error) = value.scalar() {
        Value::Bool(error == target)
    } else {
        Value::Bool(false)
    }
}

fn eval_any_error(args: &[Value]) -> Value {
    let Some(value) = args.first() else {
        return Value::Error("#VALUE!".to_string());
    };
    Value::Bool(matches!(value.scalar(), Value::Error(_)))
}

fn eval_is_number(args: &[Value]) -> Value {
    let Some(value) = args.first() else {
        return Value::Error("#VALUE!".to_string());
    };
    Value::Bool(matches!(value.scalar(), Value::Number(_)))
}

fn eval_is_text(args: &[Value]) -> Value {
    let Some(value) = args.first() else {
        return Value::Error("#VALUE!".to_string());
    };
    Value::Bool(matches!(value.scalar(), Value::Text(_)))
}

fn eval_is_blank(args: &[Value]) -> Value {
    let Some(value) = args.first() else {
        return Value::Error("#VALUE!".to_string());
    };
    Value::Bool(matches!(value.scalar(), Value::Blank))
}

fn eval_exact(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if args.len() != 2 {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    let left = match args[0].as_text() {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    let right = match args[1].as_text() {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    Ok(Value::Bool(left == right))
}

fn eval_value(args: &[Value]) -> std::result::Result<Value, FormulaUnsupportedReason> {
    if args.len() != 1 {
        return Ok(Value::Error("#VALUE!".to_string()));
    }
    let text = match args[0].as_text() {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };
    match parse_excel_f64(&text) {
        Some(number) => Ok(Value::Number(number)),
        None => Ok(Value::Error("#VALUE!".to_string())),
    }
}

fn binary_number(left: Value, right: Value, f: impl FnOnce(f64, f64) -> f64) -> Value {
    match (left.into_number(), right.into_number()) {
        (Err(e), _) | (_, Err(e)) => e,
        (Ok(a), Ok(b)) => finite_number(f(a, b)),
    }
}

fn binary_text(
    left: Value,
    right: Value,
    budget: &OperationBudget,
) -> std::result::Result<Value, FormulaUnsupportedReason> {
    let left = left.into_scalar();
    let right = right.into_scalar();
    if matches!(left, Value::Error(_)) {
        return Ok(left);
    }
    if matches!(right, Value::Error(_)) {
        return Ok(right);
    }
    match (left.as_text(), right.as_text()) {
        (Err(e), _) | (_, Err(e)) => Ok(e),
        (Ok(a), Ok(b)) => {
            let size = a
                .len()
                .checked_add(b.len())
                .ok_or(FormulaUnsupportedReason::TextLimitExceeded)?;
            budget.grow_text(0, size)?;
            let mut text = String::with_capacity(size);
            text.push_str(&a);
            text.push_str(&b);
            Ok(Value::Text(text))
        }
    }
}

/// Raise `base` to `exponent`, reporting #NUM! for non-finite results
/// instead of silently storing NaN/Infinity. Shared by the '^' operator and
/// POWER() so the two can't drift apart.
fn numeric_power(base: f64, exponent: f64) -> Value {
    finite_number(base.powf(exponent))
}

fn binary_power(left: Value, right: Value) -> Value {
    match (left.into_number(), right.into_number()) {
        (Err(e), _) | (_, Err(e)) => e,
        (Ok(a), Ok(b)) => numeric_power(a, b),
    }
}

/// Fetch a required numeric argument by position, propagating whatever
/// specific error the argument carries (e.g. #DIV/0!) rather than masking it
/// with a generic #VALUE!, which is still what `as_number` itself returns
/// for genuinely non-numeric, non-error input. A missing argument is
/// #VALUE! since every call site here requires it.
fn required_number(args: &[Value], index: usize) -> std::result::Result<f64, Value> {
    match args.get(index) {
        Some(value) => value.as_number(),
        None => Err(Value::Error("#VALUE!".to_string())),
    }
}

/// Text-argument counterpart to `required_number`.
fn required_text(args: &[Value], index: usize) -> std::result::Result<Cow<'_, str>, Value> {
    match args.get(index) {
        Some(value) => value.as_text(),
        None => Err(Value::Error("#VALUE!".to_string())),
    }
}

/// Type rank Excel uses to order comparison operands when they aren't both
/// the same kind: Number < Text < Logical. Comparison operators (unlike
/// arithmetic) never coerce text to a number, so a number is never equal to
/// or greater than any text regardless of its content.
fn compare_rank(value: &Value) -> u8 {
    match value {
        Value::Number(_) => 0,
        // A blank operand behaves like the number 0 in comparisons, matching
        // how `Value::as_number` already treats blanks everywhere else in
        // this evaluator.
        Value::Blank => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        // Errors are propagated before ranking is consulted; Range never
        // reaches a scalar comparison. Rank is irrelevant for either, so
        // give them a stable (unreachable in practice) rank.
        Value::Error(_) | Value::Range(_) | Value::SingleCellRange(_) => 3,
        Value::Reference(value) => compare_rank(value),
    }
}

fn compare_values(left: Value, right: Value, op: CompareOp) -> Value {
    let left = left.into_scalar();
    let right = right.into_scalar();
    if matches!(left, Value::Error(_)) {
        return left;
    }
    if matches!(right, Value::Error(_)) {
        return right;
    }
    // A bare range (e.g. `A1:A3=5`) was never a valid scalar comparison
    // operand -- both `as_number` and `as_text` already rejected it with
    // #VALUE! before this rewrite. Keep that behavior explicitly instead of
    // letting it fall through to rank-based ordering.
    if matches!(left, Value::Range(_) | Value::SingleCellRange(_))
        || matches!(right, Value::Range(_) | Value::SingleCellRange(_))
    {
        return Value::Error("#VALUE!".to_string());
    }
    let ordering = match (&left, &right) {
        // Excel blank comparison coercion: a blank operand adapts to the other
        // operand's type ("" for text, FALSE for logical, 0.0 for number).
        (Value::Blank, Value::Blank) => Some(std::cmp::Ordering::Equal),
        (Value::Blank, Value::Text(s)) => Some(if s.is_empty() {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Less
        }),
        (Value::Text(s), Value::Blank) => Some(if s.is_empty() {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Greater
        }),
        (Value::Blank, Value::Bool(b)) => Some(false.cmp(b)),
        (Value::Bool(b), Value::Blank) => Some(b.cmp(&false)),
        (Value::Blank, Value::Number(n)) => {
            if !n.is_finite() {
                return Value::Error("#NUM!".to_string());
            }
            0.0_f64.partial_cmp(n)
        }
        (Value::Number(n), Value::Blank) => {
            if !n.is_finite() {
                return Value::Error("#NUM!".to_string());
            }
            n.partial_cmp(&0.0)
        }
        _ if compare_rank(&left) == compare_rank(&right) => match (&left, &right) {
            (Value::Text(a), Value::Text(b)) => Some(
                a.bytes()
                    .map(|byte| byte.to_ascii_uppercase())
                    .cmp(b.bytes().map(|byte| byte.to_ascii_uppercase())),
            ),
            (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
            _ => match (left.as_number(), right.as_number()) {
                (Ok(a), Ok(b)) => a.partial_cmp(&b),
                (Err(e), _) | (_, Err(e)) => return e,
            },
        },
        // Different ranks: use Excel's fixed cross-type ordering, never
        // coercing text to a number for the comparison.
        _ => Some(compare_rank(&left).cmp(&compare_rank(&right))),
    };
    let Some(ordering) = ordering else {
        return Value::Error("#VALUE!".to_string());
    };
    let result = match op {
        CompareOp::Eq => ordering.is_eq(),
        CompareOp::Ne => !ordering.is_eq(),
        CompareOp::Lt => ordering.is_lt(),
        CompareOp::Le => !ordering.is_gt(),
        CompareOp::Gt => ordering.is_gt(),
        CompareOp::Ge => !ordering.is_lt(),
    };
    Value::Bool(result)
}

fn is_volatile(ident: &str) -> bool {
    matches!(
        ident,
        "NOW" | "TODAY" | "RAND" | "RANDBETWEEN" | "INDIRECT" | "OFFSET" | "CELL" | "ADDRESS"
    )
}

fn is_dynamic_array_function(ident: &str) -> bool {
    matches!(
        ident,
        "FILTER"
            | "UNIQUE"
            | "SORT"
            | "SORTBY"
            | "SEQUENCE"
            | "RANDARRAY"
            | "TOCOL"
            | "TOROW"
            | "WRAPCOLS"
            | "WRAPROWS"
            | "TAKE"
            | "DROP"
            | "EXPAND"
            | "CHOOSECOLS"
            | "CHOOSEROWS"
            | "VSTACK"
            | "HSTACK"
    )
}

fn parse_reference_range(start: &str, end: &str) -> Option<ReferenceRange> {
    if let (Some((start_row, start_col)), Some((end_row, end_col))) =
        (parse_a1_ref(start), parse_a1_ref(end))
    {
        return Some(ReferenceRange::Cells {
            start_row: start_row.min(end_row),
            start_col: start_col.min(end_col),
            end_row: start_row.max(end_row),
            end_col: start_col.max(end_col),
        });
    }
    if let (Some(start), Some(end)) = (parse_whole_row_ref(start), parse_whole_row_ref(end)) {
        return Some(ReferenceRange::Rows {
            start: start.min(end),
            end: start.max(end),
        });
    }
    if let (Some(start), Some(end)) = (parse_whole_col_ref(start), parse_whole_col_ref(end)) {
        return Some(ReferenceRange::Columns {
            start: start.min(end),
            end: start.max(end),
        });
    }
    None
}

fn parse_whole_row_ref(reference: &str) -> Option<u32> {
    let digits = reference.strip_prefix('$').unwrap_or(reference);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let row = digits.parse::<u32>().ok()?;
    if !(1..=1_048_576).contains(&row) {
        return None;
    }
    Some(row - 1)
}

fn parse_whole_col_ref(reference: &str) -> Option<u16> {
    let letters = reference.strip_prefix('$').unwrap_or(reference);
    if letters.is_empty()
        || letters.len() > 3
        || !letters.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    let mut col = 0u32;
    for byte in letters.bytes() {
        col = col * 26 + u32::from(byte.to_ascii_uppercase() - b'A' + 1);
    }
    (1..=16_384).contains(&col).then(|| (col - 1) as u16)
}

/// Return the UTF-8 boundary after a quoted region, preserving doubled quotes.
/// OpenFormula §5.4 strings and §5.8 quoted sheet names use doubled delimiters.
fn formula_quote_end(formula: &str, start: usize, quote: char) -> Option<usize> {
    let mut chars = formula.get(start..)?.char_indices().peekable();
    if chars.next()?.1 != quote {
        return None;
    }
    while let Some((index, ch)) = chars.next() {
        if ch != quote {
            continue;
        }
        if chars.peek().is_some_and(|(_, next)| *next == quote) {
            chars.next();
        } else {
            return Some(start + index + ch.len_utf8());
        }
    }
    None
}

/// Inspect syntax only outside text; brackets in sheet quotes remain external.
fn unsupported_formula_syntax(formula: &str) -> Option<FormulaUnsupportedReason> {
    let mut index = 0;
    let mut external = false;
    let mut array = false;
    while let Some(ch) = formula.get(index..).and_then(|rest| rest.chars().next()) {
        if matches!(ch, '"' | '\'') {
            // Leave unterminated quotes to the parser's existing typed failure.
            let Some(end) = formula_quote_end(formula, index, ch) else {
                break;
            };
            if ch == '\'' && formula[index..end].contains('[') {
                external = true;
            }
            index = end;
            continue;
        }
        external |= ch == '[';
        array |= matches!(ch, '{' | '}' | '@');
        index += ch.len_utf8();
    }
    if external {
        Some(FormulaUnsupportedReason::ExternalRef)
    } else if array {
        Some(FormulaUnsupportedReason::ArraySemantics)
    } else {
        None
    }
}

/// Convert the bounded OpenFormula reference spelling surfaced by the ODS
/// reader to the evaluator's Excel-like reference grammar. External workbook
/// and array syntax remain typed fallbacks rather than being guessed.
fn normalize_formula_syntax(
    formula: &str,
) -> std::result::Result<String, FormulaUnsupportedReason> {
    if !formula.contains('[') && !formula.contains(';') {
        return Ok(formula.to_string());
    }
    let mut out = String::with_capacity(formula.len());
    let mut index = 0;
    while let Some(ch) = formula.get(index..).and_then(|rest| rest.chars().next()) {
        if matches!(ch, '"' | '\'') {
            let end = formula_quote_end(formula, index, ch).unwrap_or(formula.len());
            out.push_str(&formula[index..end]);
            index = end;
            continue;
        }
        if ch != '[' {
            out.push(if ch == ';' { ',' } else { ch });
            index += ch.len_utf8();
            continue;
        }
        let content_start = index + ch.len_utf8();
        let mut content_end = content_start;
        loop {
            match formula
                .get(content_end..)
                .and_then(|rest| rest.chars().next())
            {
                Some(']') => break,
                Some(quote @ ('"' | '\'')) => {
                    content_end = formula_quote_end(formula, content_end, quote)
                        .ok_or(FormulaUnsupportedReason::UnparsableExpression)?;
                }
                Some(next) => content_end += next.len_utf8(),
                None => return Err(FormulaUnsupportedReason::UnparsableExpression),
            }
        }
        out.push_str(&normalize_odf_reference(
            &formula[content_start..content_end],
        )?);
        index = content_end + 1;
    }
    Ok(out)
}

fn normalize_odf_reference(
    reference: &str,
) -> std::result::Result<String, FormulaUnsupportedReason> {
    let mut normalized = String::new();
    for (index, endpoint) in reference.split(':').enumerate() {
        if index > 0 {
            normalized.push(':');
        }
        normalized.push_str(&normalize_odf_endpoint(endpoint)?);
    }
    Ok(normalized)
}

fn normalize_odf_endpoint(endpoint: &str) -> std::result::Result<String, FormulaUnsupportedReason> {
    let endpoint = endpoint.trim();
    if let Some(cell) = endpoint.strip_prefix('.') {
        return parse_a1_ref(cell)
            .is_some()
            .then(|| cell.to_string())
            .ok_or(FormulaUnsupportedReason::UnparsableExpression);
    }
    let endpoint = endpoint.strip_prefix('$').unwrap_or(endpoint);
    if parse_a1_ref(endpoint).is_some() {
        return Ok(endpoint.to_string());
    }
    let Some(dot) = endpoint.rfind('.') else {
        return Err(FormulaUnsupportedReason::ExternalRef);
    };
    let (sheet, cell_with_dot) = endpoint.split_at(dot);
    let cell = cell_with_dot.strip_prefix('.').unwrap_or(cell_with_dot);
    if parse_a1_ref(cell).is_none() || sheet.is_empty() {
        return Err(FormulaUnsupportedReason::ExternalRef);
    }
    let sheet = sheet.strip_prefix('$').unwrap_or(sheet);
    Ok(format!("{sheet}!{cell}"))
}

fn parse_a1_ref(reference: &str) -> Option<(u32, u16)> {
    let rest = reference.strip_prefix('$').unwrap_or(reference);
    let col_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphabetic())
        .count();
    if col_len == 0 || col_len > 3 {
        return None;
    }
    let (letters, rest) = rest.split_at(col_len);
    let digits = rest.strip_prefix('$').unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut col = 0u32;
    for b in letters.bytes() {
        col = col * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1);
    }
    let row = digits.parse::<u32>().ok()?;
    if row == 0 || row > 1_048_576 || col == 0 || col > 16_384 {
        return None;
    }
    Some((row - 1, (col - 1) as u16))
}

#[cfg(test)]
mod tests {
    use super::{
        parse_whole_row_ref, FormulaEvaluation, FormulaUnsupportedReason,
        MAX_EVALUATION_OPERATIONS, MAX_EXPR_DEPTH, MAX_FORMULA_DEPENDENCY_DEPTH,
    };
    use crate::{Cell, Workbook};

    fn small_text_budget(value: usize, total: usize) -> super::OperationBudget {
        super::OperationBudget {
            max_text_value: value,
            max_text_total: total,
            ..super::OperationBudget::default()
        }
    }

    #[test]
    fn quoted_punctuation_utf8_and_escaped_quotes_obey_text_budgets() {
        let formula = r#""한""@;[]""#;
        let decoded = "한\"@;[]";
        assert_eq!(decoded.len(), 8);
        let exact = small_text_budget(8, formula.len() + decoded.len());
        assert_eq!(
            super::evaluate_formula_with_refs(formula, exact.clone(), |_| {
                Err(FormulaUnsupportedReason::UnresolvedName)
            }),
            Ok(Cell::Text(decoded.into()))
        );
        assert_eq!(exact.text_used.get(), formula.len() + decoded.len());
        for budget in [
            small_text_budget(7, 128),
            small_text_budget(8, formula.len() + decoded.len() - 1),
        ] {
            assert_eq!(
                super::evaluate_formula_with_refs(formula, budget.clone(), |_| {
                    Err(FormulaUnsupportedReason::UnresolvedName)
                }),
                Err(FormulaUnsupportedReason::TextLimitExceeded)
            );
            assert!(budget.text_used.get() <= budget.max_text_total);
        }
    }

    #[test]
    fn text_budget_rejects_concat_and_unicode_expansion_before_growth() {
        for formula in [
            r#""abcd"&"efghi""#,
            r#"CONCATENATE("abcd","efghi")"#,
            r#"UPPER("ΐΐ")"#,
            r#"LOWER("İİİ")"#,
        ] {
            let result =
                super::evaluate_formula_with_refs(formula, small_text_budget(8, 128), |_| {
                    Err(FormulaUnsupportedReason::UnresolvedName)
                });
            assert_eq!(
                result.unwrap_err().code(),
                "text_limit_exceeded",
                "{formula}"
            );
        }
    }

    #[test]
    fn text_budget_is_shared_across_small_doubling_dependencies_and_memo_hits() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_string(0, 0, "x");
        for row in 1..10 {
            sheet.write_formula(row, 0, format!("A{row}&A{row}"), "cached");
        }
        let mut state = super::EvalState {
            operation_budget: small_text_budget(64, 256),
            ..super::EvalState::default()
        };
        assert_eq!(
            super::evaluate_cell_inner(&workbook, "Data", 9, 0, &mut state)
                .unwrap_err()
                .code(),
            "text_limit_exceeded"
        );
        assert!(state.operation_budget.text_used.get() <= 256);
    }

    #[test]
    fn text_budget_bounds_sibling_outputs_even_when_final_result_is_numeric() {
        let result = super::evaluate_formula_with_refs(
            r#"LEN("abcd"&"efgh")+LEN("ijkl"&"mnop")"#,
            small_text_budget(16, 24),
            |_| Err(FormulaUnsupportedReason::UnresolvedName),
        );
        assert_eq!(result.unwrap_err().code(), "text_limit_exceeded");
    }

    #[test]
    fn text_budget_utf8_boundary_and_failed_growth_are_exact() {
        let budget = small_text_budget(8, 64);
        assert_eq!(
            super::binary_text(
                super::Value::Text("한".into()),
                super::Value::Text("글!!".into()),
                &budget
            )
            .unwrap(),
            super::Value::Text("한글!!".into())
        );
        assert_eq!(budget.text_used.get(), 8);
        assert!(budget.grow_text(8, 1).is_err());
        assert_eq!(budget.text_used.get(), 8);
        assert_eq!(
            super::evaluate_formula_with_refs(
                r#"LOWER("ABCDEFGH")"#,
                small_text_budget(8, 128),
                |_| Err(FormulaUnsupportedReason::UnresolvedName)
            )
            .unwrap(),
            Cell::Text("abcdefgh".into())
        );
        assert_eq!(
            super::evaluate_formula_with_refs(
                r#"LOWER("ΟΣ")"#,
                small_text_budget(8, 128),
                |_| Err(FormulaUnsupportedReason::UnresolvedName)
            )
            .unwrap(),
            Cell::Text("ος".into())
        );
    }

    #[test]
    fn text_budget_memo_copies_and_fallback_reason_remain_bounded() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("Data").write_string(0, 0, "12345678");
        let mut state = super::EvalState {
            operation_budget: small_text_budget(8, 31),
            ..super::EvalState::default()
        };
        assert_eq!(
            super::evaluate_cell_inner(&workbook, "Data", 0, 0, &mut state).unwrap(),
            Cell::Text("12345678".into())
        );
        assert_eq!(state.operation_budget.text_used.get(), 24);
        assert_eq!(
            super::evaluate_cell_inner(&workbook, "Data", 0, 0, &mut state),
            Err(FormulaUnsupportedReason::TextLimitExceeded)
        );
        assert_eq!(state.operation_budget.text_used.get(), 28);
        assert_eq!(
            FormulaUnsupportedReason::TextLimitExceeded.code(),
            "text_limit_exceeded"
        );
    }

    #[test]
    fn batch_evaluation_keeps_order_cross_sheet_dependencies_and_unsupported_caches() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 3.0);
        sheet.write_formula(0, 1, "A1*2", 0.0);
        sheet.write_formula(0, 2, "NOW()", "cached volatile");
        workbook
            .add_sheet("Other")
            .write_formula(0, 0, "Data!B1+1", 0.0);
        assert_eq!(
            workbook
                .evaluate_cells(&[("Other", 0, 0), ("Data", 0, 1), ("Data", 0, 2)])
                .unwrap(),
            vec![
                FormulaEvaluation::Computed(Cell::Number(7.0)),
                FormulaEvaluation::Computed(Cell::Number(6.0)),
                FormulaEvaluation::Fallback {
                    cached: Cell::Text("cached volatile".into()),
                    reason: FormulaUnsupportedReason::Volatile
                }
            ]
        );
        assert!(workbook.evaluate_cells(&[]).unwrap().is_empty());
    }

    #[test]
    fn batch_evaluation_shares_operation_budget_and_caps_targets() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        for col in 0..2 {
            sheet.write_formula(0, col, format!("{}1", "1+".repeat(2999)), 0.0);
        }
        assert!(matches!(
            workbook.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(_)
        ));
        assert_eq!(
            workbook.evaluate_cells(&[("Data", 0, 0), ("Data", 0, 1)]),
            Err(FormulaUnsupportedReason::OperationLimitExceeded)
        );
        assert_eq!(
            workbook.evaluate_cells(&vec![("Data", 0, 0); 10_001]),
            Err(FormulaUnsupportedReason::OperationLimitExceeded)
        );
    }

    #[test]
    fn batch_evaluation_aborts_budget_exhaustion_instead_of_faking_cached_success() {
        let mut workbook = Workbook::new();
        workbook
            .add_sheet("Data")
            .write_formula(0, 0, "SUM(A1:A10001)", "cached");
        assert_eq!(
            workbook.evaluate_cells(&[("Data", 0, 0)]),
            Err(FormulaUnsupportedReason::RangeTooLarge)
        );
        workbook.sheets[0].write_string(1, 0, "x".repeat(1024));
        workbook.sheets[0].write_formula(1, 1, "A2", "cached");
        assert_eq!(
            workbook.evaluate_cells(&vec![("Data", 1, 1); 10_000]),
            Err(FormulaUnsupportedReason::TextLimitExceeded)
        );
    }

    #[test]
    fn batch_range_visits_are_shared_and_sparse_indexes_stop_before_growth() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_formula(0, 1, "SUM(A1:A6000)", 0.0);
        sheet.write_formula(0, 2, "SUM(A6001:A12000)", 0.0);
        assert_eq!(
            workbook.evaluate_cells(&[("Data", 0, 1), ("Data", 0, 2)]),
            Err(FormulaUnsupportedReason::RangeTooLarge)
        );
        let mut state = super::EvalState::default();
        state
            .operation_budget
            .range_used
            .set(super::MAX_RANGE_CELLS);
        let mut values = Vec::new();
        assert_eq!(
            super::append_sparse_range_values(
                &workbook,
                "Data",
                &mut state,
                &mut values,
                |_, _| true
            ),
            Err(FormulaUnsupportedReason::RangeTooLarge)
        );
        assert_eq!(state.operation_budget.range_scanned.get(), 1);
        assert!(values.is_empty());
        state
            .operation_budget
            .range_scanned
            .set(super::MAX_RANGE_SCAN_CELLS);
        assert_eq!(
            super::append_sparse_range_values(
                &workbook,
                "Data",
                &mut state,
                &mut values,
                |_, _| false
            ),
            Err(FormulaUnsupportedReason::RangeTooLarge)
        );
        assert_eq!(
            state.operation_budget.range_scanned.get(),
            super::MAX_RANGE_SCAN_CELLS
        );
    }

    #[test]
    fn three_dimensional_single_cell_expansion_uses_shared_range_budget() {
        let mut workbook = Workbook::new();
        workbook.add_sheet("First").write_number(0, 0, 1.0);
        workbook.add_sheet("Last").write_number(0, 0, 2.0);
        let mut state = super::EvalState::default();
        state
            .operation_budget
            .range_used
            .set(super::MAX_RANGE_CELLS - 1);
        assert_eq!(
            super::resolve_reference(
                &workbook,
                "First",
                &mut state,
                super::RefRequest::Cell {
                    sheet: Some("First:Last".into()),
                    reference: "A1".into()
                }
            ),
            Err(FormulaUnsupportedReason::RangeTooLarge)
        );
        assert!(state.memo.is_empty());
    }

    #[test]
    fn text_budget_rejects_large_error_tokens_and_sheet_keys_before_copy() {
        assert_eq!(
            super::evaluate_formula_with_refs("#ABCDEFGHI", small_text_budget(8, 64), |_| Err(
                FormulaUnsupportedReason::UnresolvedName
            )),
            Err(FormulaUnsupportedReason::TextLimitExceeded)
        );
        let mut workbook = Workbook::new();
        workbook.add_sheet("LongSheetName").write_number(0, 0, 1.0);
        let mut state = super::EvalState {
            operation_budget: small_text_budget(8, 64),
            ..super::EvalState::default()
        };
        assert_eq!(
            super::evaluate_cell_inner(&workbook, "LongSheetName", 0, 0, &mut state),
            Err(FormulaUnsupportedReason::TextLimitExceeded)
        );
        assert!(state.memo.is_empty());
        assert_eq!(state.operation_budget.text_used.get(), 0);
    }

    #[test]
    fn consuming_operators_move_error_text_instead_of_copying_each_intermediate() {
        let mut error = super::Value::Error("x".repeat(1024));
        let original = match &error {
            super::Value::Error(text) => text.as_ptr(),
            _ => unreachable!(),
        };
        for _ in 0..100 {
            error = super::binary_number(error, super::Value::Number(1.0), |a, b| a + b);
            error = super::binary_power(error, super::Value::Number(1.0));
            error = super::binary_text(error, super::Value::Number(1.0), &small_text_budget(8, 8))
                .unwrap();
            error = super::compare_values(error, super::Value::Number(1.0), super::CompareOp::Eq);
            error = error.into_number().unwrap_err();
            assert!(matches!(&error, super::Value::Error(text) if text.as_ptr() == original));
        }
    }

    #[test]
    fn evaluates_literal_arithmetic_formula() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").write_formula(0, 0, "1+2*3", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(7.0))
        );
    }

    #[test]
    fn evaluates_concat_comparison_percent_and_errors() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, r#""a"&"b""#, "");
        sheet.write_formula(0, 1, "10%=0.1", false);
        sheet.write_formula(0, 2, "1/0", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Text("ab".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
        );
    }

    #[test]
    fn unsupported_formula_returns_cached_value_with_reason() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").write_formula(0, 0, "FOO(A1)", 42.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(42.0),
                reason: FormulaUnsupportedReason::UnsupportedFunction,
            }
        );
    }

    #[test]
    fn evaluates_deterministic_range_fns_with_counts_and_average() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(1, 0, 2.0);
        sheet.write(2, 0, "3");
        sheet.write_formula(0, 1, "SUM(A1:A3)", 0.0);
        sheet.write_formula(0, 2, "AVERAGE(A1:A3)", 0.0);
        sheet.write_formula(0, 3, "COUNT(A1:A3)", 0.0);
        sheet.write_formula(0, 4, "COUNTA(A1:A3)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Number(1.5))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 4),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
    }

    #[test]
    fn aggregates_ignore_blank_and_non_numeric_range_values() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(1, 0, "2");
        sheet.write(2, 0, "text");
        sheet.write_formula(0, 4, "SUM(A1:A5)", 0.0);
        sheet.write_formula(0, 5, "MIN(A1:A5)", 0.0);
        sheet.write_formula(0, 6, "MAX(A1:A5)", 0.0);
        sheet.write_formula(0, 7, "AVERAGE(A1:A5)", 0.0);
        sheet.write_formula(0, 8, "COUNT(A1:A5)", 0.0);
        sheet.write_formula(0, 9, "COUNTA(A1:A5)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 4),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 5),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 6),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 7),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 8),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 9),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
    }

    #[test]
    fn evaluates_if_text_logical_and_info_functions() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(0, 1, 0.0);
        sheet.write(2, 0, "");
        sheet.write_formula(1, 0, "IF(A1>0,\"pos\",\"neg\")", "");
        sheet.write_formula(1, 1, "IF(A1>0,A1,A2)", 0.0);
        sheet.write_formula(1, 2, "AND(TRUE,FALSE,1>0)", false);
        sheet.write_formula(1, 3, "OR(FALSE,1>0)", false);
        sheet.write_formula(1, 4, "NOT(FALSE)", false);
        sheet.write_formula(1, 5, "ISNA(1/0)", false);
        sheet.write_formula(1, 6, "ISERROR(1/0)", false);
        sheet.write_formula(1, 7, "ISNUMBER(\"3\")", false);
        sheet.write_formula(1, 8, "ISTEXT(A1)", false);
        sheet.write_formula(1, 9, "ISBLANK(A3)", false);

        assert_eq!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Text("pos".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 2),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 3),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 4),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 5),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 6),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 7),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 8),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 9),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
    }

    #[test]
    fn iferror_ifna_and_logical_range_semantics_are_deterministic() {
        assert_eq!(
            eval("IFERROR(1/0,7)"),
            FormulaEvaluation::Computed(Cell::Number(7.0))
        );
        assert_eq!(
            eval("IFNA(#N/A,8)"),
            FormulaEvaluation::Computed(Cell::Number(8.0))
        );
        assert_eq!(
            eval("IFNA(1/0,8)"),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
        );

        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, "ignored");
        sheet.write(1, 0, true);
        sheet.write_formula(0, 1, "AND(A1:A2)", false);
        sheet.write_formula(1, 1, "OR(A1:A1)", false);
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn predicate_arity_precedes_copy_budget_and_array_classification() {
        let args = [
            super::Value::Range(vec![super::Value::Text("over-budget".into())]),
            super::Value::Number(1.0),
        ];
        for function in ["ISNA", "ISERROR", "ISNUMBER", "ISTEXT", "ISBLANK"] {
            let budget = small_text_budget(0, 0);
            assert_eq!(
                super::evaluate_function(function, &args, &budget),
                Ok(super::Value::Error("#VALUE!".into()))
            );
            assert_eq!(budget.text_used.get(), 0);
        }
    }

    #[test]
    fn info_predicates_enforce_arity() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 0.0);
        sheet.write_formula(0, 0, "ISNA(1/0, 0)", false);
        sheet.write_formula(0, 1, "ISERROR(1/0, 0)", false);
        sheet.write_formula(0, 2, "ISNUMBER(1, 2)", false);
        sheet.write_formula(0, 3, "ISTEXT(\"a\", \"b\")", false);
        sheet.write_formula(0, 4, "ISBLANK(A1, B1)", false);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".to_string()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".to_string()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".to_string()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".to_string()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 4),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".to_string()))
        );
    }

    #[test]
    fn range_reference_refuses_oversized_range() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data")
            .write_formula(0, 0, "SUM(A1:A12001)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::RangeTooLarge,
            }
        );
    }

    #[test]
    fn reversed_ranges_keep_the_full_span() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(0, 1, 2.0);
        sheet.write(0, 2, 3.0);
        sheet.write(1, 4, 4.0);
        sheet.write(2, 4, 5.0);
        sheet.write_formula(1, 0, "SUM(C1:A1)", 0.0);
        sheet.write_formula(1, 1, "SUM(E3:E2)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Number(6.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Number(9.0))
        );
    }

    #[test]
    fn reversed_range_reference_refuses_oversized_range() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data")
            .write_formula(0, 0, "SUM(A12001:A1)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::RangeTooLarge,
            }
        );
    }

    #[test]
    fn evaluates_sheet_qualified_cell_and_range_refs() {
        let mut wb = Workbook::new();
        {
            let sheet = wb.add_sheet("Rates");
            sheet.write(0, 0, 2.0);
            sheet.write(1, 0, 3.0);
        }
        {
            let sheet = wb.add_sheet("Quoted Sheet");
            sheet.write(0, 1, 4.0);
            sheet.write(1, 1, 5.0);
        }
        {
            let sheet = wb.add_sheet("O'Brien");
            sheet.write(0, 0, 7.0);
        }
        {
            let sheet = wb.add_sheet("Data");
            sheet.write_formula(0, 0, "Rates!A1+Rates!A2", 0.0);
            sheet.write_formula(0, 1, "SUM('Quoted Sheet'!B1:B2)", 0.0);
            sheet.write_formula(0, 2, "'O''Brien'!A1", 0.0);
            sheet.write_formula(0, 3, "Missing!A1", 9.0);
        }

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(5.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(9.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Number(7.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(9.0),
                reason: FormulaUnsupportedReason::SheetNotFound,
            }
        );
    }

    #[test]
    fn evaluates_remaining_mvp_math_and_text_functions() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 2.0);
        sheet.write(1, 0, 3.0);
        sheet.write(2, 0, "text");
        sheet.write_formula(0, 1, "PRODUCT(A1:A3,4)", 0.0);
        sheet.write_formula(0, 2, "POWER(2,3)", 0.0);
        sheet.write_formula(0, 3, "SQRT(9)", 0.0);
        sheet.write_formula(0, 4, "SIGN(-7)", 0.0);
        sheet.write_formula(0, 5, "SIGN(0)", 1.0);
        sheet.write_formula(0, 6, "TRUNC(3.987,2)", 0.0);
        sheet.write_formula(0, 7, "TRUNC(-3.987,1)", 0.0);
        sheet.write_formula(0, 8, "VALUE(\" 42.5 \")", 0.0);
        sheet.write_formula(0, 9, "EXACT(\"Road\",\"Road\")", false);
        sheet.write_formula(0, 10, "EXACT(\"Road\",\"road\")", true);
        sheet.write_formula(1, 1, "SQRT(-1)", 0.0);
        sheet.write_formula(1, 2, "VALUE(\"not a number\")", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(24.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Number(8.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 4),
            FormulaEvaluation::Computed(Cell::Number(-1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 5),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 6),
            FormulaEvaluation::Computed(Cell::Number(3.98))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 7),
            FormulaEvaluation::Computed(Cell::Number(-3.9))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 8),
            FormulaEvaluation::Computed(Cell::Number(42.5))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 9),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 10),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 2),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn evaluates_text_functions() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "LEN(\" ab \")", 0);
        sheet.write_formula(0, 1, "TRIM(\" a   b  \")", 0);
        sheet.write_formula(0, 2, "UPPER(\"Abc\")", 0);
        sheet.write_formula(0, 3, "LOWER(\"aBc\")", 0);
        sheet.write_formula(0, 4, "LEFT(\"abcdef\",3)", 0);
        sheet.write_formula(0, 5, "RIGHT(\"abcdef\",2)", 0);
        sheet.write_formula(0, 6, "MID(\"abcdef\",2,3)", 0);
        sheet.write_formula(0, 7, "CONCATENATE(\"a\",\"bc\",3)", 0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(4.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Text("a b".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Text("ABC".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Computed(Cell::Text("abc".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 4),
            FormulaEvaluation::Computed(Cell::Text("abc".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 5),
            FormulaEvaluation::Computed(Cell::Text("ef".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 6),
            FormulaEvaluation::Computed(Cell::Text("bcd".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 7),
            FormulaEvaluation::Computed(Cell::Text("abc3".into()))
        );
    }

    #[test]
    fn volatile_functions_fallback_to_cached_value() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data")
            .write_formula(0, 0, "TODAY()", Cell::Date(44927.0));

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Date(44927.0),
                reason: FormulaUnsupportedReason::Volatile,
            }
        );
    }

    #[test]
    fn evaluates_same_sheet_reference_chain() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(2, 0, 1.0);
        sheet.write_formula(1, 0, "A3+1", 0.0);
        sheet.write_formula(0, 0, "A2+1", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
    }

    #[test]
    fn detects_same_sheet_formula_cycles() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "A2", 10.0);
        sheet.write_formula(1, 0, "A1", 20.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(10.0),
                reason: FormulaUnsupportedReason::CircularReference,
            }
        );
    }

    // -- Regression: 0158-formula-evaluator-correctness-fixes -------------

    #[test]
    fn mid_with_huge_length_clamps_without_panicking() {
        // BUG 1: an unclamped `start + len` overflowed/panicked for a huge
        // length literal. Excel itself clamps MID's length to whatever text
        // remains after `start`, so the sane result is the clamped
        // substring, not an error -- we assert that value here.
        let mut wb = Workbook::new();
        wb.add_sheet("Data")
            .write_formula(0, 0, "MID(\"abcd\",2,18446744073709551615)", "");

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Text("bcd".into()))
        );
    }

    #[test]
    fn deeply_nested_parens_return_expression_too_complex_not_a_crash() {
        // BUG 2: unbounded recursion in parse_primary's '(' branch could
        // blow the native stack on adversarial input.
        let mut wb = Workbook::new();
        let nesting = 5_000;
        let formula = format!("{}1{}", "(".repeat(nesting), ")".repeat(nesting));
        wb.add_sheet("Data").write_formula(0, 0, formula, 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::ExpressionTooComplex,
            }
        );
    }

    #[test]
    fn deeply_nested_function_calls_return_expression_too_complex_not_a_crash() {
        // BUG 2 sibling path: function-call argument parsing recurses the
        // same way parenthesized expressions do (SUM(SUM(SUM(...)))).
        let mut wb = Workbook::new();
        let nesting = 5_000;
        let formula = format!("{}1{}", "SUM(".repeat(nesting), ")".repeat(nesting));
        wb.add_sheet("Data").write_formula(0, 0, formula, 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::ExpressionTooComplex,
            }
        );
    }

    #[test]
    fn deeply_chained_unary_minus_returns_expression_too_complex_not_a_crash() {
        // BUG 2 sibling path: parse_unary self-recurses for each leading
        // sign without ever touching parse_primary.
        let mut wb = Workbook::new();
        let nesting = 5_000;
        let formula = format!("{}1", "-".repeat(nesting));
        wb.add_sheet("Data").write_formula(0, 0, formula, 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::ExpressionTooComplex,
            }
        );
    }

    #[test]
    fn power_operator_is_left_associative() {
        // BUG 3: '^' self-recursed on the right operand, making "2^3^2"
        // evaluate right-to-left (512) instead of Excel's left-to-right (64).
        let mut wb = Workbook::new();
        wb.add_sheet("Data").write_formula(0, 0, "2^3^2", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(64.0))
        );
    }

    #[test]
    fn power_operator_returns_num_error_for_non_finite_results() {
        // BUG 4: the '^' operator stored NaN/Infinity straight into a
        // Cell::Number instead of reporting #NUM! like POWER() already does.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "(-1)^0.5", 0.0);
        sheet.write_formula(0, 1, "10^400", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
    }

    #[test]
    fn comparison_operators_use_excel_type_ordering_not_numeric_coercion() {
        // BUG 5: comparisons coerced text to numbers before falling back to
        // text comparison, so "10>\"5\"" numerically coerced "5" and
        // returned TRUE. Excel never coerces text for comparisons; it uses a
        // fixed Number < Text < Logical rank.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "10>\"5\"", false);
        sheet.write_formula(0, 1, "5=5", false);
        sheet.write_formula(0, 2, "\"abc\"<TRUE", false);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Bool(false)),
            "a number is never greater than any text"
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Bool(true)),
            "same-rank numeric comparison"
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Bool(true)),
            "text ranks below logical"
        );
    }

    #[test]
    fn comparing_a_bare_range_still_returns_value_error() {
        // Guard against a regression the BUG 5 rank-based rewrite could
        // introduce: a bare range operand (neither Number/Text/Bool) must
        // keep failing with #VALUE!, not silently rank as "greatest".
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(1, 0, 2.0);
        sheet.write_formula(2, 0, "A1:A2=5", false);

        assert_eq!(
            wb.evaluate_cell("Data", 2, 0),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn left_propagates_count_argument_errors_instead_of_defaulting() {
        // BUG 6: the optional count argument's error was swallowed by
        // `.ok()`, silently falling back to the default count of 1.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "LEFT(\"abcdef\",1/0)", "");
        sheet.write_formula(0, 1, "LEFT(\"abcdef\",\"x\")", "");

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn functions_propagate_the_underlying_argument_error_not_a_generic_value_error() {
        // BUG 7: LEN/ABS/SQRT/ROUND (and siblings) discarded the argument's
        // actual error via `.ok()` and substituted a hardcoded #VALUE!.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "LEN(1/0)", 0.0);
        sheet.write_formula(0, 1, "ABS(1/0)", 0.0);
        sheet.write_formula(0, 2, "SQRT(1/0)", 0.0);
        sheet.write_formula(0, 3, "ROUND(1/0,2)", 0.0);

        for col in 0..4u16 {
            assert_eq!(
                wb.evaluate_cell("Data", 0, col),
                FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into())),
                "column {col}"
            );
        }
    }

    #[test]
    fn round_and_trunc_return_num_error_instead_of_nan_for_extreme_precision() {
        // BUG 8: a very negative precision underflows `10^precision` to
        // 0.0, and dividing by that finite-but-zero factor yields NaN.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "ROUND(5,-400)", 0.0);
        sheet.write_formula(0, 1, "TRUNC(5,-400)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
    }

    #[test]
    fn mod_takes_the_sign_of_the_divisor_like_excel() {
        // BUG 9: Rust's `%` takes the sign of the dividend; Excel's MOD
        // takes the sign of the divisor.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "MOD(-7,3)", 0.0);
        sheet.write_formula(0, 1, "MOD(7,-3)", 0.0);
        sheet.write_formula(0, 2, "MOD(5,0)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(-2.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 2),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
        );
    }

    #[test]
    fn error_literals_containing_a_slash_parse_as_their_canonical_error() {
        // BUG 10: the generic '#...' scan stopped at '/', breaking literal
        // parsing of #N/A and #DIV/0! inside formula text.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "ISNA(#N/A)", false);
        sheet.write_formula(0, 1, "ISERROR(#DIV/0!)", false);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
    }

    // -- WS2: error-propagation table (every dispatched function) ---------

    /// Evaluate `=formula` on a fresh one-cell sheet and return the result.
    fn eval(formula: &str) -> FormulaEvaluation {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").write_formula(0, 0, formula, 0.0);
        wb.evaluate_cell("Data", 0, 0)
    }

    fn assert_div0(formula: &str) {
        assert_eq!(
            eval(formula),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into())),
            "formula {formula:?} should propagate the original #DIV/0! error"
        );
    }

    #[test]
    fn error_propagates_through_aggregate_functions() {
        for formula in [
            "SUM(1/0)",
            "MIN(1/0)",
            "MAX(1/0)",
            "AVERAGE(1/0)",
            "PRODUCT(1/0)",
        ] {
            assert_div0(formula);
        }
        assert_eq!(
            eval("COUNT(1/0)"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            eval("COUNTA(1/0)"),
            FormulaEvaluation::Computed(Cell::Number(1.0)),
            "COUNTA counts error values as non-empty"
        );
    }

    #[test]
    fn error_propagates_through_rounding_functions_both_argument_positions() {
        for func in ["ROUND", "ROUNDUP", "ROUNDDOWN"] {
            assert_div0(&format!("{func}(1/0,2)"));
            assert_div0(&format!("{func}(2,1/0)"));
        }
    }

    #[test]
    fn error_propagates_through_trunc_both_argument_positions() {
        assert_div0("TRUNC(1/0)");
        assert_div0("TRUNC(1/0,2)");
        assert_div0("TRUNC(5,1/0)");
    }

    #[test]
    fn error_propagates_through_unary_math_functions() {
        for func in ["ABS", "INT", "SIGN", "SQRT"] {
            assert_div0(&format!("{func}(1/0)"));
        }
    }

    #[test]
    fn error_propagates_through_mod_both_operands() {
        assert_div0("MOD(1/0,3)");
        assert_div0("MOD(3,1/0)");
    }

    #[test]
    fn error_propagates_through_power_both_operands() {
        assert_div0("POWER(1/0,2)");
        assert_div0("POWER(2,1/0)");
    }

    #[test]
    fn error_propagates_through_text_functions() {
        for formula in [
            "LEN(1/0)",
            "TRIM(1/0)",
            "UPPER(1/0)",
            "LOWER(1/0)",
            "CONCATENATE(1/0)",
            "VALUE(1/0)",
        ] {
            assert_div0(formula);
        }
    }

    #[test]
    fn error_propagates_through_left_right_mid_all_argument_positions() {
        assert_div0("LEFT(1/0)");
        assert_div0("LEFT(\"abc\",1/0)");
        assert_div0("RIGHT(1/0)");
        assert_div0("RIGHT(\"abc\",1/0)");
        assert_div0("MID(1/0,1,1)");
        assert_div0("MID(\"abc\",1/0,1)");
        assert_div0("MID(\"abc\",1,1/0)");
    }

    #[test]
    fn error_propagates_through_logical_functions() {
        assert_div0("AND(1/0)");
        assert_div0("AND(TRUE,1/0)");
        assert_div0("OR(1/0)");
        assert_div0("OR(FALSE,1/0)");
        assert_div0("NOT(1/0)");
    }

    #[test]
    fn error_propagates_through_exact_both_operands() {
        assert_div0("EXACT(1/0,\"a\")");
        assert_div0("EXACT(\"a\",1/0)");
    }

    #[test]
    fn if_condition_error_propagates_but_untaken_branch_error_does_not() {
        // The condition's error always propagates.
        assert_div0("IF(1/0,1,2)");
        // The evaluator evaluates every argument eagerly (it isn't lazy like
        // real Excel), but IF still only *returns* the selected branch, so
        // an error sitting in the branch that was NOT selected never
        // surfaces in the result -- matching Excel's observable behavior
        // even though the mechanism differs.
        assert_eq!(
            eval("IF(FALSE,1/0,5)"),
            FormulaEvaluation::Computed(Cell::Number(5.0))
        );
        // The SELECTED branch's error is returned as-is.
        assert_div0("IF(TRUE,1/0,5)");
    }

    #[test]
    fn is_functions_classify_errors_instead_of_propagating() {
        // ISNA/ISERROR/ISNUMBER/ISTEXT/ISBLANK all inspect an error
        // argument's *type*; none of them propagate the error itself.
        assert_eq!(
            eval("ISNA(1/0)"),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            eval("ISNA(#N/A)"),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            eval("ISERROR(1/0)"),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            eval("ISNUMBER(1/0)"),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            eval("ISTEXT(1/0)"),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            eval("ISBLANK(1/0)"),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
    }

    // -- WS2: coercion tables ----------------------------------------------

    #[test]
    fn arithmetic_coerces_blank_to_zero() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        // A1 is left unwritten (blank); the formula lives in a different
        // cell so it isn't a self-reference.
        sheet.write_formula(1, 0, "A1+5", 0.0);
        assert_eq!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Number(5.0))
        );
    }

    #[test]
    fn arithmetic_coerces_bool_to_one_or_zero() {
        assert_eq!(
            eval("TRUE+1"),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
        assert_eq!(
            eval("FALSE+1"),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            eval("TRUE*3"),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
    }

    #[test]
    fn arithmetic_coerces_numeric_text_to_number() {
        assert_eq!(
            eval("\"3\"+2"),
            FormulaEvaluation::Computed(Cell::Number(5.0))
        );
        assert_eq!(
            eval("\" 3 \"+2"),
            FormulaEvaluation::Computed(Cell::Number(5.0)),
            "numeric text is trimmed before parsing"
        );
    }

    #[test]
    fn arithmetic_rejects_non_numeric_text_with_value_error() {
        assert_eq!(
            eval("\"abc\"+1"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn concat_operator_coerces_number_bool_blank_to_text() {
        assert_eq!(
            eval("1&\"x\""),
            FormulaEvaluation::Computed(Cell::Text("1x".into()))
        );
        assert_eq!(
            eval("TRUE&\"x\""),
            FormulaEvaluation::Computed(Cell::Text("TRUEx".into()))
        );
        assert_eq!(
            eval("FALSE&\"x\""),
            FormulaEvaluation::Computed(Cell::Text("FALSEx".into()))
        );
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        // A1 stays blank; the formula lives elsewhere to avoid self-reference.
        sheet.write_formula(1, 0, "A1&\"y\"", "");
        assert_eq!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Text("y".into()))
        );
    }

    #[test]
    fn comparison_number_vs_text_all_six_operators() {
        // Excel's fixed type rank (Number < Text) means a number is NEVER
        // equal to or greater than any text, regardless of content.
        let cases: [(&str, bool); 6] = [
            ("10=\"5\"", false),
            ("10<>\"5\"", true),
            ("10<\"5\"", true),
            ("10<=\"5\"", true),
            ("10>\"5\"", false),
            ("10>=\"5\"", false),
        ];
        for (formula, expected) in cases {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Bool(expected)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn comparison_text_vs_number_all_six_operators() {
        // Mirrored operand order: text always outranks number.
        let cases: [(&str, bool); 6] = [
            ("\"5\"=10", false),
            ("\"5\"<>10", true),
            ("\"5\"<10", false),
            ("\"5\"<=10", false),
            ("\"5\">10", true),
            ("\"5\">=10", true),
        ];
        for (formula, expected) in cases {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Bool(expected)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn comparison_number_vs_bool_uses_type_rank_not_numeric_value() {
        // Logical outranks Number, so 1=TRUE is FALSE even though both would
        // numerically coerce to 1.
        assert_eq!(
            eval("1=TRUE"),
            FormulaEvaluation::Computed(Cell::Bool(false))
        );
        assert_eq!(
            eval("1<TRUE"),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            eval("TRUE>1"),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            eval("0=FALSE"),
            FormulaEvaluation::Computed(Cell::Bool(false)),
            "a number is never equal to a logical, even 0 vs FALSE"
        );
    }

    #[test]
    fn comparison_text_vs_bool_uses_type_rank() {
        // Text < Logical, confirmed via the existing "abc"<TRUE test; extend
        // to the equality/greater-than directions too.
        assert_eq!(
            eval("\"TRUE\"=TRUE"),
            FormulaEvaluation::Computed(Cell::Bool(false)),
            "text is never equal to a logical, even matching text"
        );
        assert_eq!(
            eval("TRUE>\"z\""),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
    }

    #[test]
    fn comparison_text_is_case_insensitive() {
        assert_eq!(
            eval("\"abc\"=\"ABC\""),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            eval("\"abc\"<\"ABD\""),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
    }

    #[test]
    fn comparison_blank_behaves_like_zero() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        // A1 stays blank; formulas live in other cells to avoid
        // self-reference.
        sheet.write_formula(1, 0, "A1=0", false);
        sheet.write_formula(1, 1, "A1<1", false);
        assert_eq!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
    }

    // -- WS2: reference parser table ---------------------------------------

    fn eval_ref_against(row0: (f64, f64), row1: (f64, f64), formula: &str) -> FormulaEvaluation {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, row0.0); // A1
        sheet.write(0, 1, row0.1); // B1
        sheet.write(1, 0, row1.0); // A2
        sheet.write(1, 1, row1.1); // B2
                                   // Put the formula far away so it never collides with a referenced
                                   // cell/range/row/col above.
        sheet.write_formula(25, 25, formula, 0.0);
        wb.evaluate_cell("Data", 25, 25)
    }

    #[test]
    fn reference_forms_bare_a1_dollar_variants() {
        for formula in ["A1", "$A$1", "$A1", "A$1"] {
            assert_eq!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Computed(Cell::Number(1.0)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn reference_forms_sheet_qualified_dollar_variants_all_resolve() {
        // Sheet-qualified references always go through the dollar-aware
        // `parse_a1_reference` scanner, regardless of where the '$' signs
        // sit, so all four combinations resolve identically.
        for formula in ["Data!A1", "Data!$A$1", "Data!A$1", "Data!$A1"] {
            assert_eq!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Computed(Cell::Number(1.0)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn reference_range_dollar_variants() {
        for formula in ["SUM(A1:$B$2)", "SUM($A$1:$B$2)", "SUM(Data!$A$1:$B$2)"] {
            assert_eq!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Computed(Cell::Number(10.0)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn reference_whole_row_and_whole_column_ranges_are_bounded_and_evaluated() {
        for (formula, expected) in [
            ("SUM(1:2)", 10.0),
            ("SUM($1:$2)", 10.0),
            ("SUM(B:D)", 6.0),
            ("SUM($B:$D)", 6.0),
            ("SUM(Data!B:D)", 6.0),
        ] {
            assert_eq!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Computed(Cell::Number(expected)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn zero_based_whole_row_ranges_are_rejected_without_panicking() {
        for formula in ["SUM(0:1)", "SUM($0:$1)", "SUM(0:0)"] {
            assert!(matches!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Fallback { .. }
            ));
        }
        assert_eq!(parse_whole_row_ref("0"), None);
        assert_eq!(parse_whole_row_ref("$0"), None);
    }

    #[test]
    fn evaluates_workbook_defined_names_and_detects_name_cycles() {
        let mut wb = Workbook::new();
        wb.add_sheet("Inputs").write(0, 0, 3.0);
        wb.add_sheet("Data").write_formula(0, 0, "Rate*2", 0.0);
        wb.defined_names.push(("Rate".into(), "Inputs!$A$1".into()));
        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(6.0))
        );

        wb.defined_names.push(("LoopA".into(), "LoopB".into()));
        wb.defined_names.push(("LoopB".into(), "LoopA".into()));
        wb.sheets
            .iter_mut()
            .find(|sheet| sheet.name == "Data")
            .expect("Data")
            .write_formula(0, 1, "LoopA", 99.0);
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(99.0),
                reason: FormulaUnsupportedReason::CircularReference,
            }
        );
    }

    #[test]
    fn sheet_local_defined_names_shadow_globals_only_in_their_scope() {
        let mut wb = Workbook::new();
        wb.add_sheet("Inputs").write(0, 0, 2.0);
        wb.add_sheet("Local Inputs").write(0, 0, 3.0);
        wb.add_sheet("Data").write_formula(0, 0, "Rate", 0.0);
        wb.add_sheet("Other").write_formula(0, 0, "Rate", 0.0);
        wb.define_name("Rate", "Inputs!$A$1");
        wb.define_local_name("Data", "Rate", "'Local Inputs'!$A$1");

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
        assert_eq!(
            wb.evaluate_cell("Other", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
    }

    #[test]
    fn evaluates_three_dimensional_sheet_ranges() {
        let mut wb = Workbook::new();
        wb.add_sheet("S1").write(0, 0, 1.0);
        wb.add_sheet("S2").write(0, 0, 2.0);
        wb.add_sheet("S3").write(0, 0, 3.0);
        let calc = wb.add_sheet("Calc");
        calc.write_formula(0, 0, "SUM(S1:S3!A1)", 0.0);
        calc.write_formula(0, 1, "SUM(S3:S1!$A$1)", 0.0);
        for col in 0..=1 {
            assert_eq!(
                wb.evaluate_cell("Calc", 0, col),
                FormulaEvaluation::Computed(Cell::Number(6.0))
            );
        }
    }

    #[test]
    fn normalizes_openformula_references_into_the_common_evaluator() {
        let mut wb = Workbook::new();
        let data = wb.add_sheet("Data");
        data.write(0, 0, 1.0);
        data.write(0, 1, 2.0);
        data.write(1, 0, 3.0);
        data.write(1, 1, 4.0);
        data.write_formula(2, 0, "SUM([.A1:.B2])", 0.0);
        data.write_formula(2, 1, "SUM([.A1];[.B1])", 0.0);
        wb.add_sheet("Input Data").write(0, 0, 5.0);
        wb.sheets
            .iter_mut()
            .find(|sheet| sheet.name == "Data")
            .expect("Data")
            .write_formula(2, 2, "SUM(['Input Data'.A1];[.A1])", 0.0);
        assert_eq!(
            wb.evaluate_cell("Data", 2, 0),
            FormulaEvaluation::Computed(Cell::Number(10.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 2, 1),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 2, 2),
            FormulaEvaluation::Computed(Cell::Number(6.0))
        );
    }

    #[test]
    fn date_cells_use_the_stored_serial_in_both_epoch_systems() {
        for date1904 in [false, true] {
            let mut wb = Workbook::new();
            wb.date1904 = date1904;
            let sheet = wb.add_sheet("Data");
            sheet.write(0, 0, Cell::Date(45_000.25));
            sheet.write_formula(0, 1, "A1+1", 0.0);
            assert_eq!(
                wb.evaluate_cell("Data", 0, 1),
                FormulaEvaluation::Computed(Cell::Number(45_001.25))
            );
        }
    }

    #[test]
    fn array_and_external_semantics_have_typed_fallbacks() {
        for (formula, reason) in [
            (
                "FILTER(A1:A2,A1:A2>0)",
                FormulaUnsupportedReason::ArraySemantics,
            ),
            ("A1#", FormulaUnsupportedReason::ArraySemantics),
            ("@A1", FormulaUnsupportedReason::ArraySemantics),
            (
                "[Book.xlsx]Sheet1!A1",
                FormulaUnsupportedReason::ExternalRef,
            ),
        ] {
            let mut wb = Workbook::new();
            wb.add_sheet("Data").write_formula(0, 1, formula, 7.0);
            assert_eq!(
                wb.evaluate_cell("Data", 0, 1),
                FormulaEvaluation::Fallback {
                    cached: Cell::Number(7.0),
                    reason,
                },
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn indexed_external_name_marker_is_an_external_reference() {
        let mut wb = Workbook::new();
        let formulas = [
            "[ixti:7]!External.Rate_β",
            "UNSUPPORTED([ixti:7]!External.Rate_β)",
        ];
        let sheet = wb.add_sheet("Data");
        for (col, formula) in formulas.iter().enumerate() {
            sheet.write_formula(0, col as u16, *formula, 9.5);
        }

        for (col, formula) in formulas.iter().enumerate() {
            assert_eq!(
                wb.evaluate_cell("Data", 0, col as u16),
                FormulaEvaluation::Fallback {
                    cached: Cell::Number(9.5),
                    reason: FormulaUnsupportedReason::ExternalRef,
                }
            );
            assert!(matches!(
                wb.sheet_by_name("Data")
                    .and_then(|sheet| sheet.cell(0, col as u16)),
                Some(Cell::Formula { formula: source, .. }) if source == *formula
            ));
        }
    }

    #[test]
    fn reference_max_coordinate_xfd1048576_resolves() {
        // XFD1048576 is Excel's actual maximum cell (column 16384, row
        // 1,048,576); it must parse and resolve (to blank, since nothing is
        // written there), not be rejected as out of range. A blank reference
        // used as the formula result produces numeric zero in Excel.
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), "XFD1048576"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
    }

    #[test]
    fn reference_one_past_max_coordinates_is_rejected() {
        // One column past XFD (XFE) and one row past 1,048,576 must both be
        // rejected, not silently wrapped or truncated.
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), "XFE1"),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::UnresolvedName,
            }
        );
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), "A1048577"),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::UnresolvedName,
            }
        );
    }

    #[test]
    fn reference_garbage_forms_are_rejected_not_miscomputed() {
        let garbage = [
            "AAAA1",        // 4-letter column prefix exceeds the 3-letter max
            "R1C1",         // R1C1-style, not A1-style
            "A0",           // row 0 does not exist (1-based)
            "A1B2",         // not a valid column/row split
            "A",            // letters with no digits
            "A-1",          // negative row
            "A99999999999", // row overflows Excel's row limit
        ];
        for formula in garbage {
            assert_eq!(
                eval_ref_against((1.0, 2.0), (3.0, 4.0), formula),
                FormulaEvaluation::Fallback {
                    cached: Cell::Number(0.0),
                    reason: FormulaUnsupportedReason::UnresolvedName,
                },
                "formula {formula:?}"
            );
        }
        // A lone number is valid syntax (a numeric literal), just not a
        // reference -- it computes rather than erroring.
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), "1"),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn reference_case_insensitive_column_letters() {
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), "a1"),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn reference_tolerates_surrounding_whitespace() {
        assert_eq!(
            eval_ref_against((1.0, 2.0), (3.0, 4.0), " A1 "),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn reference_quoted_sheet_range_with_escaped_apostrophe() {
        let mut wb = Workbook::new();
        {
            let sheet = wb.add_sheet("Bob's Sheet");
            sheet.write(0, 0, 5.0);
            sheet.write(0, 1, 6.0);
        }
        wb.add_sheet("Data")
            .write_formula(0, 0, "SUM('Bob''s Sheet'!A1:B1)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(11.0))
        );
    }

    // -- WS2: cycle detection -----------------------------------------------

    #[test]
    fn detects_direct_self_reference_cycle() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").write_formula(0, 0, "A1", 5.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(5.0),
                reason: FormulaUnsupportedReason::CircularReference,
            }
        );
    }

    #[test]
    fn detects_three_cell_cycle() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write_formula(0, 0, "A2", 1.0); // A1 = A2
        sheet.write_formula(1, 0, "A3", 2.0); // A2 = A3
        sheet.write_formula(2, 0, "A1", 3.0); // A3 = A1

        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(1.0),
                reason: FormulaUnsupportedReason::CircularReference,
            }
        );
    }

    #[test]
    fn diamond_dependency_is_not_a_false_positive_cycle() {
        // A1 feeds both B1 and C1, which both feed D1. The shared ancestor
        // must not trip the in-progress cycle guard: memoization caches A1's
        // result the first time it's visited, so the second visit (via the
        // other branch) is a cache hit, not a re-entrant "visiting" check.
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 10.0); // A1
        sheet.write_formula(0, 1, "A1*2", 0.0); // B1 = A1*2
        sheet.write_formula(0, 2, "A1*3", 0.0); // C1 = A1*3
        sheet.write_formula(0, 3, "B1+C1", 0.0); // D1 = B1+C1

        assert_eq!(
            wb.evaluate_cell("Data", 0, 3),
            FormulaEvaluation::Computed(Cell::Number(50.0))
        );
    }

    // -- WS2: depth budget boundary ------------------------------------------

    #[test]
    fn expression_at_exact_depth_limit_computes() {
        // MAX_EXPR_DEPTH is 128. A chained-unary-minus expression with N
        // signs costs N+1 parse_unary calls plus 1 final parse_primary call
        // for the trailing digit, i.e. depth N+2. N=126 lands exactly on
        // the 128 budget and must still compute (126 is even, so the sign
        // cancels out to +1).
        assert_eq!(
            MAX_EXPR_DEPTH, 128,
            "boundary math below assumes this constant"
        );
        let formula = format!("{}1", "-".repeat(126));
        assert_eq!(
            eval(&formula),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn expression_one_past_depth_limit_falls_back() {
        let formula = format!("{}1", "-".repeat(127));
        assert_eq!(
            eval(&formula),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::ExpressionTooComplex,
            }
        );
    }

    #[test]
    fn expression_at_exact_operation_limit_computes() {
        // 5,000 primary operands + 4,999 additions + one postfix operation
        // consume exactly the 10,000-unit semantic-operation budget.
        assert_eq!(
            MAX_EVALUATION_OPERATIONS, 10_000,
            "boundary math below assumes this constant"
        );
        let operand_count = MAX_EVALUATION_OPERATIONS / 2;
        let formula = format!("{}1%", "1+".repeat(operand_count - 1));

        assert!(matches!(
            eval(&formula),
            FormulaEvaluation::Computed(Cell::Number(_))
        ));
    }

    #[test]
    fn expression_one_past_operation_limit_returns_typed_fallback() {
        let operand_count = MAX_EVALUATION_OPERATIONS / 2;
        let formula = format!("{}1%%", "1+".repeat(operand_count - 1));

        assert_eq!(
            eval(&formula),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(0.0),
                reason: FormulaUnsupportedReason::OperationLimitExceeded,
            }
        );
        assert_eq!(
            FormulaUnsupportedReason::OperationLimitExceeded.code(),
            "operation_limit_exceeded"
        );
    }

    #[test]
    fn operation_budget_is_shared_across_referenced_formulas() {
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        let referenced = format!("{}1", "1+".repeat(2_999));
        let root = format!("A2+{}1", "1+".repeat(2_998));
        sheet.write_formula(0, 0, root, 123.0);
        sheet.write_formula(1, 0, referenced, 456.0);

        assert!(matches!(
            wb.evaluate_cell("Data", 1, 0),
            FormulaEvaluation::Computed(Cell::Number(_))
        ));
        assert_eq!(
            wb.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(123.0),
                reason: FormulaUnsupportedReason::OperationLimitExceeded,
            }
        );
    }

    fn linear_formula_dependency_chain(length: usize) -> Workbook {
        assert!(length > 0);
        let mut workbook = Workbook::new();
        let sheet = workbook.add_sheet("Data");
        for index in 0..length {
            let formula = if index + 1 == length {
                "1".to_string()
            } else {
                format!("A{}", index + 2)
            };
            let cached = if index == 0 { 123.0 } else { 0.0 };
            sheet.write_formula(index as u32, 0, formula, cached);
        }
        workbook
    }

    #[test]
    fn formula_dependency_chain_at_exact_depth_limit_computes() {
        assert_eq!(
            MAX_FORMULA_DEPENDENCY_DEPTH, 64,
            "boundary fixture below assumes this constant"
        );
        let workbook = linear_formula_dependency_chain(MAX_FORMULA_DEPENDENCY_DEPTH);

        assert_eq!(
            workbook.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn formula_dependency_chain_one_past_limit_returns_typed_fallback() {
        let workbook = linear_formula_dependency_chain(MAX_FORMULA_DEPENDENCY_DEPTH + 1);

        assert_eq!(
            workbook.evaluate_cell("Data", 0, 0),
            FormulaEvaluation::Fallback {
                cached: Cell::Number(123.0),
                reason: FormulaUnsupportedReason::DependencyDepthExceeded,
            }
        );
        assert_eq!(
            FormulaUnsupportedReason::DependencyDepthExceeded.code(),
            "dependency_depth_exceeded"
        );
    }

    // -- WS2: volatile completeness ------------------------------------------

    #[test]
    fn all_eight_volatile_functions_fall_back_with_volatile_reason() {
        // The volatile check happens on the function name alone, before any
        // argument parsing, so empty-arg calls are enough to exercise it.
        for func in [
            "NOW",
            "TODAY",
            "RAND",
            "RANDBETWEEN",
            "INDIRECT",
            "OFFSET",
            "CELL",
            "ADDRESS",
        ] {
            assert_eq!(
                eval(&format!("{func}()")),
                FormulaEvaluation::Fallback {
                    cached: Cell::Number(0.0),
                    reason: FormulaUnsupportedReason::Volatile,
                },
                "function {func}"
            );
        }
    }

    // -- WS2: recently-fixed semantics, extended coverage --------------------

    #[test]
    fn mod_sign_table_covers_all_four_sign_combinations() {
        // MOD(n,d) == n - d*FLOOR(n/d): result always takes the divisor's
        // sign, matching Excel (not Rust's dividend-sign '%').
        let cases: [(&str, f64); 4] = [
            ("MOD(7,3)", 1.0),    // (+,+)
            ("MOD(-7,3)", 2.0),   // (-,+)
            ("MOD(7,-3)", -2.0),  // (+,-)
            ("MOD(-7,-3)", -1.0), // (-,-)
        ];
        for (formula, expected) in cases {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Number(expected)),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn round_returns_num_error_for_a_precision_so_large_the_factor_overflows() {
        // A large *positive* precision overflows `10^precision` to +inf
        // (not just a very negative one underflowing to 0.0); the
        // finite-result check must catch this direction too.
        assert_eq!(
            eval("ROUND(5,400)"),
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
    }

    #[test]
    fn left_right_clamp_boundary_table() {
        let cases: [(&str, &str); 8] = [
            ("LEFT(\"abc\",0)", ""),
            ("LEFT(\"abc\",3)", "abc"),
            ("LEFT(\"abc\",4)", "abc"),
            ("LEFT(\"abc\",1000000)", "abc"),
            ("RIGHT(\"abc\",0)", ""),
            ("RIGHT(\"abc\",3)", "abc"),
            ("RIGHT(\"abc\",4)", "abc"),
            ("RIGHT(\"abc\",1000000)", "abc"),
        ];
        for (formula, expected) in cases {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Text(expected.into())),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn mid_clamp_boundary_table() {
        let cases: [(&str, &str); 5] = [
            ("MID(\"abcd\",1,0)", ""),           // len=0
            ("MID(\"abcd\",1,4)", "abcd"),       // len=exact remaining
            ("MID(\"abcd\",1,5)", "abcd"),       // len=remaining+1, clamped
            ("MID(\"abcd\",1,1000000)", "abcd"), // huge len, clamped
            ("MID(\"abcd\",5,1)", ""),           // start beyond text length
        ];
        for (formula, expected) in cases {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Text(expected.into())),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn mid_start_zero_is_value_error() {
        assert_eq!(
            eval("MID(\"abcd\",0,1)"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn error_literal_table_all_seven_canonical_codes_parse() {
        // Every canonical error string ISERROR can be asked about must
        // round-trip through the '#...' literal parser, including the two
        // (#N/A, #DIV/0!) that contain a '/' the generic scanner would
        // otherwise cut short.
        for literal in [
            "#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A",
        ] {
            assert_eq!(
                eval(&format!("ISERROR({literal})")),
                FormulaEvaluation::Computed(Cell::Bool(true)),
                "literal {literal}"
            );
        }
    }

    // -- WS2: string/function edge cases -------------------------------------

    #[test]
    fn nested_double_quotes_inside_a_string_literal_unescape_to_one_quote() {
        // Excel escapes a literal '"' inside a string literal as '""'; the
        // 16-character formula text below (`"he said ""hi"""`) unescapes to
        // `he said "hi"`.
        assert_eq!(
            eval(r#""he said ""hi""""#),
            FormulaEvaluation::Computed(Cell::Text("he said \"hi\"".into()))
        );
    }

    #[test]
    fn empty_string_arguments_are_well_defined_across_text_functions() {
        assert_eq!(
            eval("LEN(\"\")"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            eval("TRIM(\"\")"),
            FormulaEvaluation::Computed(Cell::Text(String::new()))
        );
        assert_eq!(
            eval("UPPER(\"\")"),
            FormulaEvaluation::Computed(Cell::Text(String::new()))
        );
        assert_eq!(
            eval("CONCATENATE(\"\",\"\")"),
            FormulaEvaluation::Computed(Cell::Text(String::new()))
        );
    }

    #[test]
    fn trim_upper_lower_on_unicode_text() {
        // TRIM only strips ASCII whitespace; UPPER/LOWER on a caseless
        // script (Korean) is a documented no-op, not an error.
        assert_eq!(
            eval("UPPER(\"한글\")"),
            FormulaEvaluation::Computed(Cell::Text("한글".into()))
        );
        assert_eq!(
            eval("LOWER(\"한글\")"),
            FormulaEvaluation::Computed(Cell::Text("한글".into()))
        );
        assert_eq!(
            eval("UPPER(\"café\")"),
            FormulaEvaluation::Computed(Cell::Text("CAFÉ".into()))
        );
    }

    #[test]
    fn len_counts_unicode_scalar_values_not_bytes() {
        // An emoji outside the BMP is still exactly one Rust `char` (one
        // Unicode scalar value), so LEN must report 1, not its 4-byte UTF-8
        // encoded length.
        assert_eq!(
            eval("LEN(\"😀\")"),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
    }

    #[test]
    fn concatenate_function_and_ampersand_operator_are_equivalent() {
        assert_eq!(
            eval("CONCATENATE(\"a\",\"b\")=(\"a\"&\"b\")"),
            FormulaEvaluation::Computed(Cell::Bool(true))
        );
    }

    #[test]
    fn boolean_returning_functions_feed_arithmetic_via_coercion() {
        // A comparison's Bool result coerces to 1/0 when used arithmetically.
        assert_eq!(
            eval("(1=1)+1"),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
        assert_eq!(
            eval("AND(TRUE,TRUE)*10"),
            FormulaEvaluation::Computed(Cell::Number(10.0))
        );
        assert_eq!(
            eval("NOT(TRUE)+5"),
            FormulaEvaluation::Computed(Cell::Number(5.0))
        );
    }

    // -- WS2: empty-argument and zero-numeric-input edge cases --------------

    #[test]
    fn sum_and_product_of_no_numeric_input_use_their_identity_value() {
        assert_eq!(
            eval("SUM()"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            eval("PRODUCT()"),
            FormulaEvaluation::Computed(Cell::Number(0.0)),
            "PRODUCT with no numeric input is documented to fall back to 0, not 1"
        );
    }

    #[test]
    fn min_and_max_of_no_numeric_input_are_zero() {
        assert_eq!(
            eval("MIN()"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            eval("MAX()"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
    }

    #[test]
    fn aggregate_direct_values_and_reference_values_use_excel_coercion_rules() {
        assert_eq!(
            eval("SUM(1,\"2\",TRUE)"),
            FormulaEvaluation::Computed(Cell::Number(4.0))
        );
        assert_eq!(
            eval("AVERAGE(1,\"2\",TRUE)"),
            FormulaEvaluation::Computed(Cell::Number(4.0 / 3.0))
        );
        assert_eq!(
            eval("COUNT(1,\"2\",TRUE)"),
            FormulaEvaluation::Computed(Cell::Number(3.0))
        );

        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(1, 0, "2");
        sheet.write(2, 0, true);
        sheet.write(3, 0, Cell::Error("#N/A".into()));
        sheet.write_formula(0, 1, "COUNT(A1:A4)", 0.0);
        sheet.write_formula(1, 1, "COUNTA(A1:A4)", 0.0);
        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(1.0))
        );
        assert_eq!(
            wb.evaluate_cell("Data", 1, 1),
            FormulaEvaluation::Computed(Cell::Number(4.0))
        );
    }

    #[test]
    fn int_floors_negative_values_and_supported_functions_reject_extra_arguments() {
        assert_eq!(
            eval("INT(-1.2)"),
            FormulaEvaluation::Computed(Cell::Number(-2.0))
        );
        for formula in [
            "ABS(1,2)",
            "ROUND(1,2,3)",
            "LEFT(\"abc\",1,2)",
            "MID(\"abc\",1)",
            "NOT(TRUE,FALSE)",
            "POWER(2,3,4)",
        ] {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Error("#VALUE!".into())),
                "formula {formula:?}"
            );
        }
    }

    #[test]
    fn text_function_boundaries_match_excel_error_rules() {
        for formula in ["LEFT(\"abc\",-1)", "RIGHT(\"abc\",-1)", "MID(\"abc\",1,-1)"] {
            assert_eq!(
                eval(formula),
                FormulaEvaluation::Computed(Cell::Error("#VALUE!".into())),
                "formula {formula:?}"
            );
        }
        assert_eq!(
            eval("TRIM(\"  a   b  \")"),
            FormulaEvaluation::Computed(Cell::Text("a b".into()))
        );
        assert_eq!(
            eval("TRIM(\"a\tb\")"),
            FormulaEvaluation::Computed(Cell::Text("a\tb".into()))
        );
    }

    #[test]
    fn average_of_no_numeric_input_is_div0_error() {
        assert_eq!(
            eval("AVERAGE()"),
            FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
        );
    }

    #[test]
    fn count_and_counta_of_no_input_is_zero() {
        assert_eq!(
            eval("COUNT()"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
        assert_eq!(
            eval("COUNTA()"),
            FormulaEvaluation::Computed(Cell::Number(0.0))
        );
    }

    #[test]
    fn and_or_not_reject_zero_arguments() {
        assert_eq!(
            eval("AND()"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("OR()"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("NOT()"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn is_functions_reject_zero_arguments_with_value_error() {
        for func in ["ISNA", "ISERROR", "ISNUMBER", "ISTEXT", "ISBLANK"] {
            assert_eq!(
                eval(&format!("{func}()")),
                FormulaEvaluation::Computed(Cell::Error("#VALUE!".into())),
                "function {func}"
            );
        }
    }

    #[test]
    fn exact_and_value_reject_wrong_argument_counts() {
        assert_eq!(
            eval("EXACT(\"a\")"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("EXACT(\"a\",\"b\",\"c\")"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("VALUE()"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("VALUE(\"1\",\"2\")"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn if_rejects_too_few_or_too_many_arguments() {
        assert_eq!(
            eval("IF(TRUE)"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
        assert_eq!(
            eval("IF(TRUE,1,2,3)"),
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
        );
    }

    #[test]
    fn range_reference_accepts_the_exact_cell_budget_boundary() {
        // MAX_RANGE_CELLS is 10,000; a range of exactly that many cells must
        // still be traversed (only one past it is rejected -- already
        // covered by the existing 12,001-cell regression tests).
        let mut wb = Workbook::new();
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 1.0);
        sheet.write(9_999, 0, 1.0); // A10000, the last row in a 10,000-row range
        sheet.write_formula(0, 1, "COUNT(A1:A10000)", 0.0);

        assert_eq!(
            wb.evaluate_cell("Data", 0, 1),
            FormulaEvaluation::Computed(Cell::Number(2.0))
        );
    }
}
