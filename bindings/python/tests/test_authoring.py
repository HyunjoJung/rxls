"""Tests for styled .xlsx authoring, checked validation, and atomic save_xlsx."""

from __future__ import annotations

from pathlib import Path

import pytest
import rxls


def test_author_styled_workbook_roundtrip(tmp_path: Path) -> None:
    wb = rxls.create_workbook()
    wb.set_properties(
        title="Budget 2027",
        subject="Quarterly",
        creator="Finance",
        keywords="budget,q1",
        description="Authored via rxls-py",
        last_modified_by="Reviewer",
        company="Example Corp",
        created="2027-01-01T00:00:00Z",
    )
    wb.define_name("TaxRate", "Summary!$B$2")

    header_fmt = rxls.Format(
        font_name="Calibri",
        size=12,
        color="#FFFFFF",
        bold=True,
        fill=(31, 78, 120),
        align="center",
        valign="center",
        border_bottom="medium",
        wrap=True,
    )
    money_fmt = rxls.Format(num_fmt="#,##0.00").with_align("right")
    accent_fmt = rxls.Format(bold=True, color="#C00000")

    sheet = wb.add_sheet("Summary")
    sheet.write(0, 0, "Category", format=header_fmt)
    sheet.write(0, 1, "Amount", format=header_fmt)
    sheet.write(1, 0, "Compute")
    sheet.write(1, 1, 1500.25, format=money_fmt)
    sheet.write(2, 0, True)
    sheet.write_date(2, 1, 46388.0, format=rxls.Format(num_fmt="yyyy-mm-dd"))
    sheet.write_formula(3, 1, "=B2*1.1", cached=1650.275, format=money_fmt)
    sheet.write_rich_text(4, 0, [("Important: ", accent_fmt), "review required"])
    sheet.write_url(5, 0, "https://example.com/report", "External Report")
    sheet.merge_range(6, 0, 6, 1, "Footer Note", format=header_fmt)
    sheet.set_column_width(0, 24.0)
    sheet.set_row_height(0, 24.0)
    sheet.freeze_panes(1, 0)
    sheet.set_autofilter(0, 0, 5, 1)
    sheet.set_tab_color("#2E75B6")

    hidden = wb.add_sheet("Notes")
    hidden.write(0, 0, "Internal")
    hidden.hide()
    wb.define_local_name("Summary", "LocalTax", "Summary!$B$2")
    wb.set_active_sheet(0)

    xlsx_bytes = wb.to_xlsx_checked()
    assert xlsx_bytes[:2] == b"PK"
    assert xlsx_bytes == wb.to_xlsx()

    out_path = tmp_path / "authored.xlsx"
    wb.save_xlsx(out_path)
    assert out_path.read_bytes() == xlsx_bytes

    # Refuses overwrite by default; succeeds when overwrite=True
    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.save_xlsx(out_path)
    assert exc_info.value.kind == "overwrite_refused"
    wb.save_xlsx(out_path, overwrite=True)

    reopened = rxls.open(xlsx_bytes)
    assert reopened.format == "xlsx"
    assert reopened.sheet_names() == ["Summary", "Notes"]
    assert reopened.properties()["title"] == "Budget 2027"
    assert reopened.properties()["company"] == "Example Corp"
    assert ("TaxRate", "Summary!$B$2") in reopened.defined_names()
    assert ("Summary", "LocalTax", "Summary!$B$2") in reopened.local_defined_names()

    rs = reopened.sheet("Summary")
    assert rs.cell(0, 0).value == "Category"
    assert rs.cell(1, 1).value == pytest.approx(1500.25)
    assert rs.cell(2, 0).kind == "boolean"
    assert rs.cell(2, 0).value is True
    assert rs.cell(2, 1).kind == "date"
    assert rs.cell(2, 1).as_datetime_tuple() == (2027, 1, 1, 0, 0, 0)
    fcell = rs.cell(3, 1)
    assert fcell.is_formula is True
    assert fcell.formula == "B2*1.1"
    assert fcell.value == pytest.approx(1650.275)
    assert rs.cell(4, 0).value == "Important: review required"
    assert (5, 0, "https://example.com/report") in rs.hyperlinks()
    assert (6, 0, 6, 1) in rs.merged_ranges()
    assert reopened.sheet("Notes").is_hidden is True


def test_to_xlsx_checked_reports_structured_write_errors() -> None:
    # Invalid sheet name
    wb = rxls.create_workbook()
    wb.add_sheet("Bad:Name")
    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.to_xlsx_checked()
    assert exc_info.value.kind == "invalid_sheet_name"
    assert exc_info.value.location == "write"
    assert exc_info.value.sheet == "Bad:Name"

    # Cell out of Excel grid
    wb2 = rxls.create_workbook()
    wb2.add_sheet("Data").write(2_000_000, 3, "overflow")
    with pytest.raises(rxls.RxlsError) as exc_info:
        wb2.to_xlsx_checked()
    assert exc_info.value.kind == "cell_out_of_grid"
    assert exc_info.value.row == 2_000_000
    assert exc_info.value.col == 3


@pytest.mark.parametrize(
    "bad_color",
    ["🔥abcd", "가a나b", "####FF0000", "#+00001", "#-00001", "ZZZZZZ", "#12345"],
)
def test_invalid_hex_colors_never_panic(bad_color: str) -> None:
    wb = rxls.create_workbook()
    sheet = wb.add_sheet("S")
    for call in (
        lambda: rxls.Format(color=bad_color),
        lambda: rxls.Format(fill=bad_color),
        lambda: rxls.Format().with_color(bad_color),
        lambda: rxls.Format().with_fill(bad_color),
        lambda: sheet.set_tab_color(bad_color),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            call()
        assert exc_info.value.kind == "invalid_argument"
        assert exc_info.value.location == "format"

