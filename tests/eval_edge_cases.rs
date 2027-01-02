//! Regression tests for formula evaluator P0/P1 fixes (EVAL-01, EVAL-02,
//! EVAL-03, EVAL-05, EVAL-07).

use rxls::{Cell, FormulaEvaluation, FormulaUnsupportedReason, Workbook};

fn eval(formula: &str) -> FormulaEvaluation {
    let mut wb = Workbook::new();
    wb.add_sheet("Data").write_formula(0, 0, formula, 0.0);
    wb.evaluate_cell("Data", 0, 0)
}

fn assert_finite_or_error(result: &FormulaEvaluation, formula: &str) {
    if let FormulaEvaluation::Computed(Cell::Number(n)) = result {
        assert!(n.is_finite(), "formula {formula:?} produced non-finite {n}");
    }
}

#[test]
fn eval_01_arithmetic_aggregates_and_parsing_never_emit_nonfinite_numbers() {
    let num_cases = [
        "=1e308*10",
        "=1e308+1e308",
        "=-1e308-1e308",
        "=1e308/1e-10",
        "=1e500",
        "=-1e500",
        "=SUM(1e308,1e308)",
        "=AVERAGE(1e308,1e308)",
        "=PRODUCT(1e308,10)",
        "=MOD(1e308,1e-10)",
        "=SQRT(-1)",
        "=ROUND(1e308,-400)",
        "=ROUNDUP(1e308,-400)",
        "=ROUNDDOWN(1e308,-400)",
    ];
    for formula in num_cases {
        let result = eval(formula);
        assert_finite_or_error(&result, formula);
        assert_eq!(
            result,
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into())),
            "formula {formula:?}"
        );
    }

    let value_cases = [
        r#"=VALUE("NaN")"#,
        r#"=VALUE("inf")"#,
        r#"=VALUE("-inf")"#,
        r#"=VALUE("infinity")"#,
        r#"=VALUE("1e500")"#,
        r#"="inf"+1"#,
        r#"="NaN"+1"#,
        r#"="-infinity"*2"#,
        r#"=IF("inf",1,2)"#,
    ];
    for formula in value_cases {
        let result = eval(formula);
        assert_finite_or_error(&result, formula);
        assert_eq!(
            result,
            FormulaEvaluation::Computed(Cell::Error("#VALUE!".into())),
            "formula {formula:?}"
        );
    }

    let mut wb = Workbook::new();
    let sheet = wb.add_sheet("Data");
    sheet.write(0, 0, Cell::Number(f64::NAN));
    sheet.write(0, 1, Cell::Number(f64::INFINITY));
    sheet.write_formula(1, 0, "=A1+0", 0.0);
    sheet.write_formula(1, 1, "=B1+0", 0.0);
    sheet.write_formula(1, 2, "=ABS(A1)", 0.0);
    sheet.write_formula(1, 3, "=INT(B1)", 0.0);
    for col in 0..4 {
        let result = wb.evaluate_cell("Data", 1, col);
        assert_finite_or_error(&result, "nonfinite cell ref");
        assert_eq!(
            result,
            FormulaEvaluation::Computed(Cell::Error("#NUM!".into()))
        );
    }
}

#[test]
fn eval_07_division_error_precedence_and_strict_a1_dollar_syntax() {
    assert_eq!(
        eval("=#REF!/0"),
        FormulaEvaluation::Computed(Cell::Error("#REF!".into()))
    );
    assert_eq!(
        eval("=#REF!/#N/A"),
        FormulaEvaluation::Computed(Cell::Error("#REF!".into()))
    );
    assert_eq!(
        eval("=1/#N/A"),
        FormulaEvaluation::Computed(Cell::Error("#N/A".into()))
    );
    assert_eq!(
        eval("=1/0"),
        FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
    );
    assert_eq!(
        eval(r#"="bad"/0"#),
        FormulaEvaluation::Computed(Cell::Error("#VALUE!".into()))
    );

    let bad_refs = [
        "Data!A$$1",
        "Data!A1$",
        "Data!$$A1",
        "Data!A$B1",
        "A$$1",
        "A1$",
    ];
    let mut wb = Workbook::new();
    {
        let sheet = wb.add_sheet("Data");
        sheet.write(0, 0, 99.0);
        for (row, bad_ref) in bad_refs.into_iter().enumerate() {
            sheet.write_formula(row as u32 + 2, 0, bad_ref, 0.0);
        }
    }
    for (row, bad_ref) in bad_refs.into_iter().enumerate() {
        assert!(
            matches!(
                wb.evaluate_cell("Data", row as u32 + 2, 0),
                FormulaEvaluation::Fallback {
                    reason: FormulaUnsupportedReason::UnparsableExpression
                        | FormulaUnsupportedReason::UnresolvedName,
                    ..
                }
            ),
            "malformed reference {bad_ref:?} must not resolve as A1"
        );
    }
}

#[test]
fn eval_02_blank_comparison_matches_excel_coercion() {
    // A1 and B1 remain blank.
    let cases = [
        (r#"=A1="""#, Cell::Bool(true)),
        (r#"=""=A1"#, Cell::Bool(true)),
        (r#"=A1<>"""#, Cell::Bool(false)),
        (r#"=A1<"a""#, Cell::Bool(true)),
        (r#"="a">A1"#, Cell::Bool(true)),
        (r#"=A1>"a""#, Cell::Bool(false)),
        (r#"=IF(A1="","empty",A1)"#, Cell::Text("empty".into())),
        (
            r#"=IF(A1<>"","filled","empty")"#,
            Cell::Text("empty".into()),
        ),
        ("=A1=FALSE", Cell::Bool(true)),
        ("=FALSE=A1", Cell::Bool(true)),
        ("=A1<TRUE", Cell::Bool(true)),
        ("=TRUE>A1", Cell::Bool(true)),
        ("=A1=TRUE", Cell::Bool(false)),
        ("=A1=0", Cell::Bool(true)),
        ("=0=A1", Cell::Bool(true)),
        ("=A1<1", Cell::Bool(true)),
        ("=A1>-1", Cell::Bool(true)),
        ("=A1=B1", Cell::Bool(true)),
        // Non-blank cross-type comparisons must still follow type rank.
        (r#"=0="""#, Cell::Bool(false)),
        ("=0=FALSE", Cell::Bool(false)),
        (r#"=""=FALSE"#, Cell::Bool(false)),
    ];
    let mut wb = Workbook::new();
    {
        let sheet = wb.add_sheet("Data");
        for (idx, (formula, _)) in cases.iter().enumerate() {
            sheet.write_formula(idx as u32 + 2, 0, *formula, false);
        }
    }
    for (idx, (formula, expected)) in cases.into_iter().enumerate() {
        let row = idx as u32 + 2;
        assert_eq!(
            wb.evaluate_cell("Data", row, 0),
            FormulaEvaluation::Computed(expected),
            "formula {formula:?}"
        );
    }
}

#[test]
fn eval_03_if_iferror_and_ifna_short_circuit_unselected_branches() {
    let mut wb = Workbook::new();
    let sheet = wb.add_sheet("Data");
    sheet.write_formula(0, 0, "=IF(FALSE,NOW(),42)", 0.0);
    sheet.write_formula(0, 1, "=IF(TRUE,42,NOW())", 0.0);
    sheet.write_formula(0, 2, "=IF(TRUE,1,MissingSheet!A1)", 0.0);
    sheet.write_formula(0, 3, "=IF(FALSE,MissingSheet!A1,1)", 0.0);
    sheet.write_formula(0, 4, "=IF(FALSE,XLOOKUP(1,A1:A2,B1:B2),99)", 0.0);
    sheet.write_formula(0, 5, "=IF(FALSE,SUM(A1:A50000),7)", 0.0);
    // Self-reference in unselected branch must not trigger CircularReference.
    sheet.write_formula(0, 6, "=IF(FALSE,G1,5)", 0.0);
    sheet.write_formula(0, 7, "=IFERROR(42,NOW())", 0.0);
    sheet.write_formula(0, 8, "=IFERROR(42,MissingSheet!A1)", 0.0);
    sheet.write_formula(0, 9, "=IFNA(1/0,NOW())", 0.0);
    sheet.write_formula(0, 10, "=IFNA(#N/A,123)", 0.0);
    sheet.write_formula(0, 11, "=IF(TRUE,1,2+)", 0.0);

    assert_eq!(
        wb.evaluate_cell("Data", 0, 0),
        FormulaEvaluation::Computed(Cell::Number(42.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 1),
        FormulaEvaluation::Computed(Cell::Number(42.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 2),
        FormulaEvaluation::Computed(Cell::Number(1.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 3),
        FormulaEvaluation::Computed(Cell::Number(1.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 4),
        FormulaEvaluation::Computed(Cell::Number(99.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 5),
        FormulaEvaluation::Computed(Cell::Number(7.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 6),
        FormulaEvaluation::Computed(Cell::Number(5.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 7),
        FormulaEvaluation::Computed(Cell::Number(42.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 8),
        FormulaEvaluation::Computed(Cell::Number(42.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 9),
        FormulaEvaluation::Computed(Cell::Error("#DIV/0!".into()))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 10),
        FormulaEvaluation::Computed(Cell::Number(123.0))
    );
    assert_eq!(
        wb.evaluate_cell("Data", 0, 11),
        FormulaEvaluation::Fallback {
            cached: Cell::Number(0.0),
            reason: FormulaUnsupportedReason::UnparsableExpression,
        }
    );
}

#[test]
fn eval_05_defined_name_dag_memoizes_and_scopes_by_sheet() {
    let mut wb = Workbook::new();
    wb.add_sheet("Data").write_formula(0, 0, "=DAG_24", 0.0);
    wb.define_name("DAG_1", "1+1");
    for i in 2..=24 {
        wb.define_name(format!("DAG_{i}"), format!("DAG_{}+DAG_{}", i - 1, i - 1));
    }
    assert_eq!(
        wb.evaluate_cell("Data", 0, 0),
        FormulaEvaluation::Computed(Cell::Number(16_777_216.0))
    );

    // A global name with an unqualified cell reference must stay scoped to
    // the evaluating sheet across a shared batch.
    let mut scoped = Workbook::new();
    {
        let s1 = scoped.add_sheet("Sheet1");
        s1.write(0, 0, 2.0);
        s1.write_formula(0, 1, "=RelRef", 0.0);
    }
    {
        let s2 = scoped.add_sheet("Sheet2");
        s2.write(0, 0, 5.0);
        s2.write_formula(0, 1, "=RelRef", 0.0);
    }
    scoped.define_name("RelRef", "A1*10");
    assert_eq!(
        scoped
            .evaluate_cells(&[("Sheet1", 0, 1), ("Sheet2", 0, 1)])
            .unwrap(),
        vec![
            FormulaEvaluation::Computed(Cell::Number(20.0)),
            FormulaEvaluation::Computed(Cell::Number(50.0)),
        ]
    );
}
