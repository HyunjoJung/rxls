import assert from "node:assert/strict";
import { createStoredZip } from "../scripts/zip.mjs";

function createReadOnlyOdsFixture() {
  const mimetype = Buffer.from(
    "application/vnd.oasis.opendocument.spreadsheet",
    "ascii",
  );
  const contentXml = Buffer.from(
    `<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Summary">
        <table:table-column table:number-columns-repeated="3"/>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Item</text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p>Amount</text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p>Note</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Alpha</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="120"><text:p>120</text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p>ok</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Beta</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="80"><text:p>80</text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p>ok</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="string" table:number-columns-spanned="2"><text:p>Merged total</text:p></table:table-cell>
          <table:covered-table-cell/>
          <table:table-cell table:formula="of:=SUM([.B2:.B3])" office:value-type="float" office:value="200"><text:p>200</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <table:table table:name="Details">
        <table:table-column table:number-columns-repeated="2"/>
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Detail header</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="42"><text:p>42</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>`,
    "utf8",
  );
  const manifestXml = Buffer.from(
    `<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>`,
    "utf8",
  );
  return createStoredZip([
    { name: "mimetype", data: mimetype },
    { name: "content.xml", data: contentXml },
    { name: "META-INF/manifest.xml", data: manifestXml },
  ]);
}

export async function exerciseReadOnlyInspection(
  page,
  { waitForCondition, waitForViewerState },
) {
  const odsBytes = createReadOnlyOdsFixture();
  const uploadOds = async (name) => {
    await page.locator("#file-input").setInputFiles({
      name,
      mimeType: "application/vnd.oasis.opendocument.spreadsheet",
      buffer: odsBytes,
    });
    return waitForViewerState(
      page,
      (snapshot) =>
        snapshot.fileName === name &&
        snapshot.format === "ods" &&
        snapshot.editCapability === "read-only" &&
        snapshot.rendered &&
        !snapshot.busy,
      `read-only ODS ${name}`,
    );
  };

  await uploadOds("readonly-inspect.ods");
  const surface = page.locator("#document-surface");
  const layer = page.locator("#grid-layer");
  const selection = page.locator("#grid-selection");
  const input = page.locator("#grid-input");
  const refInput = page.locator("#inspector-reference");
  const valInput = page.locator("#inspector-value");
  const kindSpan = page.locator("#inspector-kind");
  const statusSpan = page.locator("#inspector-status");

  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A1" &&
      (await valInput.inputValue()) === "Item",
    "initial read-only cell selection",
  );
  assert.equal(await selection.isVisible(), true);
  assert.match(await layer.getAttribute("class"), /(?:^|\s)is-readonly(?:\s|$)/);
  assert.equal(await input.isHidden(), true);
  assert.equal(await input.isDisabled(), true);

  // Click B2 ("120") -> active highlight + inspector address/value.
  const b2Box = await page
    .locator("svg text")
    .filter({ hasText: /^120$/ })
    .first()
    .boundingBox();
  assert.ok(b2Box, "read-only numeric cell B2 is visible");
  await page.mouse.click(b2Box.x + b2Box.width / 2, b2Box.y + b2Box.height / 2);
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "B2" &&
      (await refInput.inputValue()) === "B2" &&
      (await valInput.inputValue()) === "120",
    "pointer click selects B2 in read-only sheet",
  );
  assert.equal(await kindSpan.textContent(), "number");
  assert.equal(
    await surface.evaluate((element) => document.activeElement === element),
    true,
    "read-only click focuses the grid surface",
  );
  assert.equal(await input.isHidden(), true);

  // Click C4 ("200", formula =SUM([.B2:.B3])) -> inspector shows formula and formatted value.
  const c4Box = await page
    .locator("svg text")
    .filter({ hasText: /^200$/ })
    .first()
    .boundingBox();
  assert.ok(c4Box, "read-only formula cell C4 is visible");
  await page.mouse.click(c4Box.x + c4Box.width / 2, c4Box.y + c4Box.height / 2);
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "C4" &&
      (await refInput.inputValue()) === "C4" &&
      (await valInput.inputValue()) === "=SUM([.B2:.B3])",
    "pointer click selects formula cell C4 in read-only sheet",
  );
  assert.equal(await kindSpan.textContent(), "formula");
  assert.match(await statusSpan.textContent(), /C4:.*200/);

  // Click covered right interior (column B, row 4) of merged A4:B4 -> selects anchor A4.
  await page.mouse.click(b2Box.x + b2Box.width / 2, c4Box.y + c4Box.height / 2);
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A4" &&
      (await refInput.inputValue()) === "A4" &&
      (await valInput.inputValue()) === "Merged total",
    "clicking merged cell interior selects anchor A4",
  );

  // Arrow navigation across merged and normal cells.
  await page.keyboard.press("ArrowRight");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "C4" &&
      (await valInput.inputValue()) === "=SUM([.B2:.B3])",
    "ArrowRight from merged A4:B4 lands on formula cell C4",
  );
  await page.keyboard.press("ArrowLeft");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A4" &&
      (await valInput.inputValue()) === "Merged total",
    "ArrowLeft returns to merged anchor A4",
  );
  await page.keyboard.press("ArrowUp");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A3" &&
      (await valInput.inputValue()) === "Beta",
    "ArrowUp navigates to A3",
  );
  await page.keyboard.press("ArrowRight");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "B3" &&
      (await valInput.inputValue()) === "80",
    "ArrowRight navigates to B3",
  );
  await page.keyboard.press("ArrowDown");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A4" &&
      (await valInput.inputValue()) === "Merged total",
    "ArrowDown from B3 enters merged A4:B4 at anchor A4",
  );
  await page.keyboard.press("ArrowRight");
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "C4" &&
      (await valInput.inputValue()) === "=SUM([.B2:.B3])",
    "ArrowRight returns to formula cell C4 before edit guard checks",
  );

  // Typing, paste, Enter, F2, Backspace, Delete, and edit shortcuts cannot edit or mutate.
  for (const key of [
    "Enter",
    "F2",
    "Backspace",
    "Delete",
    "ControlOrMeta+e",
    "ControlOrMeta+s",
    "ControlOrMeta+z",
    "ControlOrMeta+y",
    "ControlOrMeta+Shift+z",
  ]) {
    await page.keyboard.press(key);
  }
  await page.keyboard.type("999");
  const pastePrevented = await surface.evaluate((element) => {
    const data = new DataTransfer();
    data.setData("text/plain", "1\t2\n3\t4");
    const event = new ClipboardEvent("paste", {
      clipboardData: data,
      bubbles: true,
      cancelable: true,
    });
    element.dispatchEvent(event);
    return event.defaultPrevented;
  });
  assert.equal(pastePrevented, false, "read-only paste must not trigger range paste");
  assert.equal(await input.isHidden(), true);
  assert.equal(await input.isDisabled(), true);
  assert.doesNotMatch(
    (await layer.getAttribute("class")) ?? "",
    /(?:^|\s)is-editing(?:\s|$)/,
  );
  assert.equal(await page.locator("#cell-dialog").isHidden(), true);
  assert.equal(await page.locator("#paste-dialog").isHidden(), true);
  assert.equal((await page.evaluate(() => globalThis.__rxlsViewerState())).dirty, false);
  assert.equal(await refInput.inputValue(), "C4");
  assert.equal(await valInput.inputValue(), "=SUM([.B2:.B3])");

  // Tab and Shift+Tab leave the grid cleanly without trapping focus.
  await page.keyboard.press("Tab");
  await waitForCondition(
    () =>
      page
        .locator('#sheet-list button[data-index="0"]')
        .evaluate((element) => document.activeElement === element),
    "Tab leaves read-only grid forward to sheet strip",
  );
  await page.keyboard.press("Shift+Tab");
  await waitForCondition(
    () => surface.evaluate((element) => document.activeElement === element),
    "Shift+Tab re-enters read-only grid",
  );
  await page.keyboard.press("Shift+Tab");
  await waitForCondition(
    () =>
      page
        .locator("#viewer-viewport")
        .evaluate((element) => document.activeElement === element),
    "Shift+Tab leaves read-only grid backward to viewport",
  );

  // Double-clicking a read-only cell never opens an inline editor or mutates state.
  await page.mouse.dblclick(c4Box.x + c4Box.width / 2, c4Box.y + c4Box.height / 2);
  assert.equal(await input.isHidden(), true);
  assert.equal(await input.isDisabled(), true);
  assert.doesNotMatch(
    (await layer.getAttribute("class")) ?? "",
    /(?:^|\s)is-editing(?:\s|$)/,
  );
  assert.equal((await page.evaluate(() => globalThis.__rxlsViewerState())).dirty, false);

  // Manual address input continues to work, arrow keys inside it are not hijacked, and selection syncs.
  await refInput.focus();
  await refInput.fill("B3");
  await refInput.press("ArrowLeft");
  await refInput.press("ArrowRight");
  assert.equal(
    await refInput.evaluate((element) => document.activeElement === element),
    true,
    "arrow keys inside inspector address input stay in the input",
  );
  assert.equal(await selection.getAttribute("data-reference"), "C4");
  await refInput.press("Enter");
  await waitForCondition(
    async () =>
      (await valInput.inputValue()) === "80" &&
      (await selection.getAttribute("data-reference")) === "B3",
    "manual address inspection syncs read-only selection",
  );

  // Switching sheets in a read-only workbook cleanly updates selection and inspector.
  await page.locator('#sheet-list button[data-index="1"]').click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.sheetIndex === 1 && snapshot.rendered && !snapshot.busy,
    "read-only second sheet",
  );
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A1" &&
      (await refInput.inputValue()) === "A1" &&
      (await valInput.inputValue()) === "Detail header",
    "second sheet resets read-only selection to A1",
  );
  const detailValBox = await page
    .locator("svg text")
    .filter({ hasText: /^42$/ })
    .first()
    .boundingBox();
  assert.ok(detailValBox, "second sheet B1 value is visible");
  await page.mouse.click(
    detailValBox.x + detailValBox.width / 2,
    detailValBox.y + detailValBox.height / 2,
  );
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "B1" &&
      (await valInput.inputValue()) === "42",
    "second sheet pointer click selects B1",
  );
  await page.locator('#sheet-list button[data-index="0"]').click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.sheetIndex === 0 && snapshot.rendered && !snapshot.busy,
    "read-only first sheet restored",
  );
  await waitForCondition(
    async () =>
      (await selection.getAttribute("data-reference")) === "A1" &&
      (await valInput.inputValue()) === "Item",
    "returning to first sheet resets read-only selection cleanly",
  );

  // Plain-SVG fallback when bounded hit geometry exceeds its output limit.
  await page.evaluate(async () => {
    const runtimeUrl = new URL("runtime/js/client.mjs", document.baseURI).href;
    const { RenderWorkerClient } = await import(runtimeUrl);
    const original = RenderWorkerClient.prototype.renderSheetInteractive;
    RenderWorkerClient.prototype.renderSheetInteractive = async function () {
      const error = new Error("interactive geometry exceeded outputBytes");
      error.code = "limit_exceeded";
      error.resource = "outputBytes";
      error.limit = 1024;
      error.actual = 2048;
      throw error;
    };
    globalThis.__restoreRxlsInteractive = () => {
      RenderWorkerClient.prototype.renderSheetInteractive = original;
      delete globalThis.__restoreRxlsInteractive;
    };
  });
  try {
    await uploadOds("readonly-plain-svg-fallback.ods");
    assert.equal(await page.locator("#error-banner").isHidden(), true);
    assert.equal(await page.locator("#document-surface svg").isVisible(), true);
    assert.equal(await selection.isHidden(), true);
    assert.doesNotMatch(
      (await surface.getAttribute("class")) ?? "",
      /(?:^|\s)grid-active(?:\s|$)/,
    );
    const svgBox = await page.locator("#document-surface svg").boundingBox();
    assert.ok(svgBox, "plain-SVG fallback renders visible SVG");
    await page.mouse.click(svgBox.x + 20, svgBox.y + 20);
    await page.keyboard.press("ArrowDown");
    await refInput.fill("C4");
    await refInput.press("Enter");
    await waitForCondition(
      async () => (await valInput.inputValue()) === "=SUM([.B2:.B3])",
      "plain-SVG fallback preserves manual address inspection",
    );
    assert.equal(await page.locator("#error-banner").isHidden(), true);
  } finally {
    await page.evaluate(() => globalThis.__restoreRxlsInteractive?.());
  }
  console.log(
    "PASS read-only browser inspection; pointer=ok; merged_anchor=A4; arrows=ok; tab_exit=ok; edit_guards=ok; plain_svg_fallback=ok",
  );
}
