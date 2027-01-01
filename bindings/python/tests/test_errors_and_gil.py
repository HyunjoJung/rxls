"""Tests for typed panic-free error handling and multi-threaded GIL release."""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest
import rxls


@pytest.mark.parametrize(
    ("payload", "expected_kinds"),
    [
        (b"", {"not_ole2"}),
        (b"not a spreadsheet", {"not_ole2"}),
        (b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1truncated", {"invalid_cfb", "cfb"}),
        (b"PK\x03\x04truncated zip payload", {"zip", "not_ole2"}),
    ],
)
def test_corrupt_inputs_raise_structured_rxls_error(
    payload: bytes, expected_kinds: set[str]
) -> None:
    for call in (
        lambda: rxls.open(payload),
        lambda: rxls.extract_text(payload),
        lambda: rxls.open_editable(payload),
    ):
        with pytest.raises(rxls.RxlsError) as exc_info:
            call()
        err = exc_info.value
        assert isinstance(err, Exception)
        assert err.kind in expected_kinds
        assert isinstance(err.message, str) and len(err.message) > 0
        assert str(err) == err.message
        assert err.location in {"container", "workbook", "xml"}


def test_missing_file_and_out_of_range_sheet_errors(
    fixtures_dir: Path, tmp_path: Path
) -> None:
    with pytest.raises(rxls.RxlsError) as exc_info:
        rxls.open_path(tmp_path / "does-not-exist.xlsx")
    assert exc_info.value.kind == "io_error"
    assert exc_info.value.location == "path"

    wb = rxls.open_path(fixtures_dir / "xlsx" / "reader-structural.xlsx")
    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.sheet(999)
    assert exc_info.value.kind == "sheet_out_of_range"
    assert exc_info.value.location == "sheet_index"

    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.to_csv(sheet_name="NoSuchSheet")
    assert exc_info.value.kind == "sheet_out_of_range"
    assert exc_info.value.sheet == "NoSuchSheet"

    with pytest.raises(rxls.RxlsError) as exc_info:
        wb.to_csv(0, delimiter='"')
    assert exc_info.value.kind == "invalid_export_delimiter"
    assert exc_info.value.location == "output"


def test_multithreaded_gil_release_concurrency_smoke(fixtures_dir: Path) -> None:
    xlsx_bytes = (fixtures_dir / "xlsx" / "reader-structural.xlsx").read_bytes()
    xls_bytes = (fixtures_dir / "xls" / "korean-cp949-biff5.xls").read_bytes()

    expected_xlsx_text = rxls.extract_text(xlsx_bytes)
    expected_xls_text = rxls.extract_text(xls_bytes)

    def worker(idx: int) -> tuple[int, str, str, bytes]:
        wb_xlsx = rxls.open(xlsx_bytes)
        wb_xls = rxls.open(xls_bytes)
        assert wb_xlsx.text() == expected_xlsx_text
        assert wb_xls.text() == expected_xls_text
        csv_text = wb_xlsx.to_csv(0)
        html_text = wb_xlsx.to_html(0)

        authored = rxls.create_workbook()
        s = authored.add_sheet("T")
        for r in range(50):
            s.write(r, 0, f"worker-{idx}-{r}")
            s.write(r, 1, float(r * idx))
        built = authored.to_xlsx_checked()

        sp = rxls.open_editable(built)
        sp.set_cell("T", 0, 0, f"edited-{idx}")
        saved = sp.save()
        return (idx, csv_text, html_text, saved)

    with ThreadPoolExecutor(max_workers=6) as pool:
        results = list(pool.map(worker, range(12)))

    assert len(results) == 12
    baseline_csv = results[0][1]
    baseline_html = results[0][2]
    for idx, csv_text, html_text, saved in results:
        assert csv_text == baseline_csv
        assert html_text == baseline_html
        reopened = rxls.open(saved)
        assert reopened.sheet("T").cell(0, 0).value == f"edited-{idx}"


def test_bool_sheet_selectors_and_huge_integers_rejected(fixtures_dir: Path) -> None:
    xlsx_path = fixtures_dir / "xlsx" / "reader-structural.xlsx"
    wb = rxls.open_path(xlsx_path)
    reader = rxls.open_reader_path(xlsx_path)

    for call in (
        lambda: wb.sheet(True),
        lambda: wb.sheet(False),
        lambda: wb.to_csv(True),
        lambda: reader.read_worksheet_cells(True),
    ):
        with pytest.raises(TypeError):
            call()

    for huge in (10**30, -(10**30)):
        with pytest.raises(rxls.RxlsError) as exc_info:
            wb.sheet(huge)
        assert exc_info.value.kind == "sheet_out_of_range"

        with pytest.raises(rxls.RxlsError) as exc_info:
            reader.read_worksheet_cells(huge)
        assert exc_info.value.kind == "sheet_out_of_range"

    authored = rxls.create_workbook()
    sheet = authored.add_sheet("S")
    with pytest.raises(rxls.RxlsError) as exc_info:
        sheet.write(0, 0, 10**400)
    assert exc_info.value.kind == "invalid_argument"


def test_installed_wheel_does_not_pollute_site_packages_root() -> None:
    pkg_dir = Path(rxls.__file__).resolve().parent
    site_packages = pkg_dir.parent

    # B8: LICENSE and THIRD_PARTY_NOTICES.txt must not be installed at site-packages root
    assert not (site_packages / "LICENSE").exists()
    assert not (site_packages / "THIRD_PARTY_NOTICES.txt").exists()

    # PEP 639 license files live inside rxls_py-*.dist-info/licenses/
    dist_infos = list(site_packages.glob("rxls_py-*.dist-info"))
    if dist_infos:
        licenses_dir = dist_infos[0] / "licenses"
        assert (licenses_dir / "LICENSE").is_file()
        assert (licenses_dir / "THIRD_PARTY_NOTICES.txt").is_file()

