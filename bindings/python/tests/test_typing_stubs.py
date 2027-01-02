"""Validation tests ensuring python/rxls/__init__.pyi matches the runtime API."""

from __future__ import annotations

import ast
from pathlib import Path

import rxls


def _load_stub_tree() -> tuple[Path, ast.Module]:
    stub_path = Path(rxls.__file__).resolve().parent / "__init__.pyi"
    assert stub_path.is_file(), f"missing PEP 561 stub at {stub_path}"
    source = stub_path.read_text(encoding="utf-8")
    return stub_path, ast.parse(source, filename=str(stub_path))


def _typed_dict_keys(tree: ast.Module, class_name: str) -> set[str]:
    for node in tree.body:
        if isinstance(node, ast.ClassDef) and node.name == class_name:
            return {
                stmt.target.id
                for stmt in node.body
                if isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name)
            }
    raise AssertionError(f"TypedDict {class_name} not found in __init__.pyi")


def test_stub_parses_and_covers_all_runtime_exports_and_members() -> None:
    _, tree = _load_stub_tree()

    top_level_names: set[str] = set()
    classes: dict[str, ast.ClassDef] = {}
    assignments: dict[str, ast.AST] = {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            top_level_names.add(node.name)
        elif isinstance(node, ast.ClassDef):
            top_level_names.add(node.name)
            classes[node.name] = node
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            top_level_names.add(node.target.id)
        elif isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name):
                    top_level_names.add(target.id)
                    assignments[target.id] = node.value

    # Every public runtime export in rxls.__all__ must appear in __init__.pyi
    for export_name in rxls.__all__:
        assert export_name in top_level_names, f"{export_name!r} missing from __init__.pyi"

    # CellKind must not include non-existent "empty"; CellValue must not include None
    cell_kind_literals = {
        const.value
        for const in ast.walk(assignments["CellKind"])
        if isinstance(const, ast.Constant)
    }
    assert cell_kind_literals == {"text", "number", "date", "boolean", "error"}

    cell_value_names = {
        name.id for name in ast.walk(assignments["CellValue"]) if isinstance(name, ast.Name)
    }
    cell_value_consts = {
        const.value
        for const in ast.walk(assignments["CellValue"])
        if isinstance(const, ast.Constant)
    }
    assert None not in cell_value_consts
    assert cell_value_names == {"Union", "str", "float", "bool"}

    # Required type aliases and TypedDicts exist
    for expected in (
        "RxlsErrorKind",
        "WorkbookFormat",
        "HAlign",
        "VAlign",
        "BorderStyle",
        "DateLike",
        "CellWriteValue",
        "DuplicateHeaderPolicy",
        "RangeLike",
        "DocumentProperties",
        "FormulaEvaluation",
        "SheetMetadata",
        "Comment",
        "TableInfo",
        "WorkbookReport",
    ):
        assert expected in top_level_names, f"{expected!r} missing from __init__.pyi"

    # Verify Format align/valign/border_* use narrowed Literal aliases
    fmt_cls = classes["Format"]
    fmt_methods = {
        stmt.name: stmt for stmt in fmt_cls.body if isinstance(stmt, ast.FunctionDef)
    }
    init_args = {
        arg.arg: ast.unparse(arg.annotation)
        for arg in fmt_methods["__init__"].args.kwonlyargs
        if arg.annotation is not None
    }
    assert init_args["align"] == "Optional[HAlign]"
    assert init_args["valign"] == "Optional[VAlign]"
    for edge in ("border_top", "border_bottom", "border_left", "border_right"):
        assert init_args[edge] == "Optional[BorderStyle]"
    assert ast.unparse(fmt_methods["with_align"].args.args[1].annotation) == "HAlign"
    assert ast.unparse(fmt_methods["with_valign"].args.args[1].annotation) == "VAlign"

    # Every declared method/property on exported runtime classes must exist at runtime
    runtime_classes = [
        "RxlsError",
        "OpenOptions",
        "Format",
        "Cell",
        "Sheet",
        "Workbook",
        "Spreadsheet",
        "SpreadsheetTransaction",
        "WorkbookReader",
    ]
    for cls_name in runtime_classes:
        stub_cls = classes[cls_name]
        runtime_cls = getattr(rxls, cls_name)
        stub_members = {
            stmt.name
            for stmt in stub_cls.body
            if isinstance(stmt, ast.FunctionDef)
        }
        for member in stub_members:
            assert hasattr(runtime_cls, member), (
                f"{cls_name}.{member} declared in __init__.pyi but missing at runtime"
            )
        # Every public non-dunder attribute defined on the runtime class must be in the stub
        for attr in dir(runtime_cls):
            if attr.startswith("_"):
                continue
            if attr in {"args", "with_traceback", "add_note"}:
                continue
            assert attr in stub_members or any(
                isinstance(stmt, ast.AnnAssign)
                and isinstance(stmt.target, ast.Name)
                and stmt.target.id == attr
                for stmt in stub_cls.body
            ), f"runtime member {cls_name}.{attr} missing from __init__.pyi"


def test_stub_typed_dicts_match_runtime_dictionaries(fixtures_dir: Path) -> None:
    _, tree = _load_stub_tree()

    wb = rxls.open_path(fixtures_dir / "formula" / "formula-source.xlsx")
    assert set(wb.properties().keys()) == _typed_dict_keys(tree, "DocumentProperties")

    sheet = wb.sheet(0)
    fcell = next(c for c in sheet.cells() if c.is_formula)
    eval_res = wb.evaluate_cell(sheet.name, fcell.row, fcell.col)
    assert set(eval_res.keys()) == _typed_dict_keys(tree, "FormulaEvaluation")

    report = wb.report()
    assert set(report.keys()) == _typed_dict_keys(tree, "WorkbookReport")
    assert set(report["stats"].keys()) == _typed_dict_keys(tree, "WorkbookReportStats")
    assert set(report["properties"].keys()) == _typed_dict_keys(tree, "DocumentProperties")
    assert set(report["features"].keys()) == _typed_dict_keys(tree, "WorkbookReportFeatures")
    assert set(report["evaluation"].keys()) == _typed_dict_keys(tree, "WorkbookReportEvaluation")
    assert set(report["provenance"].keys()) == _typed_dict_keys(tree, "WorkbookReportProvenance")

    with rxls.open_reader_path(fixtures_dir / "xlsx" / "reader-structural.xlsx") as reader:
        meta = reader.sheet_metadata()
        assert len(meta) > 0
        assert set(meta[0].keys()) == _typed_dict_keys(tree, "SheetMetadata")

    # Verify Comment and TableInfo TypedDicts match runtime dicts
    c_wb = rxls.create_workbook()
    c_wb.add_sheet("S").write(0, 0, "Header")
    sp = rxls.open_editable(c_wb.to_xlsx_checked())
    sp.set_comment("S", 0, 0, "Note", "Author")
    commented = rxls.open(sp.save())
    comments = commented["S"].comments()
    assert len(comments) == 1
    assert set(comments[0].keys()) == _typed_dict_keys(tree, "Comment")

    struct_wb = rxls.open_path(fixtures_dir / "xlsx" / "reader-structural.xlsx")
    for s in struct_wb:
        for tbl in s.tables():
            assert set(tbl.keys()) == _typed_dict_keys(tree, "TableInfo")
