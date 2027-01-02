import { preview } from "vite";
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, readFile, stat } from "node:fs/promises";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import {
  PRESERVATION_FIXTURE,
  PRESERVED_PARTS,
} from "../scripts/preservation-fixture.mjs";
import { createStoredZip, readZipEntries } from "../scripts/zip.mjs";
import { exerciseRangePaste, exerciseLargeRangePaste } from "./range-paste.mjs";
import { exerciseEditingGuards } from "./editing-guards.mjs";
import { assertViewerReopens, exerciseMacroRoundtrip, exerciseMultilineCellOptions } from "./reopen-journey.mjs";
import { exerciseCdpComposition } from "./ime-composition.mjs";
import { recordJourney, retainDownload, sha256 } from "./journey-evidence.mjs";
import { exerciseKeyboardRedo } from "./keyboard-redo.mjs";
import { exerciseScrolling, installScrollingProbe } from "./scrolling.mjs";
import { exerciseReadOnlyInspection } from "./readonly-inspect.mjs";
import { sampleExistingWorker } from "./wasm-memory.mjs";

const execFileAsync = promisify(execFile);
const selectedJourney = process.env.RXLS_VIEWER_JOURNEY || "production";
const port = Number(process.env.RXLS_VIEWER_PORT || 4173);
let basePath;
let server;
let browser;

const launchOptions = { headless: true };
if (process.env.RXLS_CHROMIUM_EXECUTABLE) {
  launchOptions.executablePath = process.env.RXLS_CHROMIUM_EXECUTABLE;
} else {
  launchOptions.channel = "chrome";
}


async function runBrowserJourney() {
  await recordJourney("browser-runtime", {
    browserVersion: browser.version(), nodeVersion: process.version,
    basePath, headless: launchOptions.headless,
    executable: launchOptions.executablePath ?? launchOptions.channel,
  });
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
  });
  const pageErrors = [];
  const consoleErrors = [];
  const failedResponses = [];
  page.on("pageerror", (error) => pageErrors.push(error));
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.push(message.text());
    }
  });
  page.on("response", (response) => {
    if (response.status() >= 400) {
      failedResponses.push({ status: response.status(), url: response.url() });
    }
  });
  if (selectedJourney === "scrolling") await installScrollingProbe(page);
  await page.goto(`http://127.0.0.1:${port}${basePath}`, {
    waitUntil: "domcontentloaded",
  });
  try {
    await page
      .locator("#document-surface svg")
      .waitFor({ state: "visible", timeout: 30_000 });
  } catch (error) {
    const diagnostics = {
      url: page.url(),
      body: await page.locator("body").innerText(),
      banner: await page.locator("#error-message").textContent(),
      pageErrors: pageErrors.map(String),
      consoleErrors,
      failedResponses,
    };
    throw new Error(`viewer did not render: ${JSON.stringify(diagnostics)}`, {
      cause: error,
    });
  }

  if (selectedJourney === "scrolling") {
    await exerciseScrolling(page, { waitForCondition, waitForViewerState,
      downloadWorkbook, assertOpenpyxlReopens, sampleWasmMemory: sampleExistingWorker });
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
    assert.deepEqual(failedResponses, []);
    await recordJourney("scrolling-browser", { status: "passed", selectedJourney });
    console.log("viewer W04 scrolling journey passed");
    return;
  }

  await exerciseKeyboardRedo(page, { waitForCondition, waitForViewerState });
  if (selectedJourney === "keyboard-redo") {
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
    assert.deepEqual(failedResponses, []);
    await recordJourney("keyboard-redo-browser", { status: "passed", selectedJourney });
    console.log("viewer keyboard redo journey passed");
    return;
  }

  // The workbench uses real controls and external CSS under the strict CSP.
  assert.equal(
    await page
      .locator(".app-bar")
      .evaluate((element) => getComputedStyle(element).display),
    "flex",
  );
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()).includes(
        "Q3 Operations Snapshot",
      ),
    "initial cell inspector",
  );
  await page.getByRole("tab", { name: "View", exact: true }).click();
  assert.equal(await page.locator("#ribbon-home").isHidden(), true);
  await page.locator("#toggle-inspector").click();
  assert.equal(await page.locator("#cell-inspector").isHidden(), true);
  assert.ok(
    (await page.locator("#viewer-viewport").boundingBox()).height > 200,
  );
  await page.locator("#toggle-inspector").click();
  await page.locator("#reset-zoom").click();
  assert.equal(await page.locator("#zoom-value").textContent(), "100%");
  await page.getByRole("tab", { name: "View", exact: true }).press("ArrowLeft");
  assert.equal(
    await page
      .getByRole("tab", { name: "Home", exact: true })
      .getAttribute("aria-selected"),
    "true",
  );
  await page.locator("#inspector-reference").fill("XFE1");
  await page.locator("#inspector-reference").press("Enter");
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()).includes(
        "outside the XLSX",
      ),
    "invalid inspector reference",
  );
  assert.equal(await page.locator("#inspector-edit").isDisabled(), true);
  await page.locator("#inspector-reference").fill("a1");
  await page.locator("#inspector-reference").press("Enter");
  await waitForCondition(
    async () => !(await page.locator("#inspector-edit").isDisabled()),
    "loaded inspector cell",
  );
  assert.equal(await page.locator("#inspector-reference").inputValue(), "A1");
  await page.locator("#edit-cell").click();
  await page.locator("#cell-dialog").waitFor({ state: "visible" });
  assert.equal(await page.locator("#cell-reference").inputValue(), "A1");
  await page.locator("#cancel-cell-edit").click();

  await page.locator("#inspector-reference").fill("C4");
  await page.locator("#inspector-reference").press("Enter");
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()) === "420000",
    "numeric cell inspection",
  );
  await page.locator("#edit-cell").click();
  await waitForCondition(
    async () => !(await page.locator("#apply-cell-edit").isDisabled()),
    "numeric edit ready",
  );
  await page.locator("#cell-value").fill("-12.5");
  await page.locator("#apply-cell-edit").click();
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()) === "-12.5",
    "numeric edit reflected in inspector",
  );
  assert.match(
    await page.locator("#workbook-mode").textContent(),
    /Unsaved changes/,
  );
  await page.locator("#undo-edit").click();
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()) === "420000",
    "numeric undo reflected in inspector",
  );

  await page.locator("#edit-cell").click();
  await waitForCondition(
    async () => !(await page.locator("#apply-cell-edit").isDisabled()),
    "formula edit ready",
  );
  await page.locator("#cell-kind").selectOption("formula");
  await page.locator("#cell-formula").fill("=C5*2");
  await page.locator("#cell-cached-kind").selectOption("number");
  await page.locator("#cell-cached-value").fill("370000");
  await page.locator("#apply-cell-edit").click();
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()) === "=C5*2",
    "formula expression reflected in inspector",
  );
  await page.locator("#undo-edit").click();
  await waitForCondition(
    async () =>
      (await page.locator("#inspector-value").inputValue()) === "420000",
    "formula undo reflected in inspector",
  );

  await exerciseInlineEditing(page);
  await exerciseCdpComposition(page, { waitForCondition, waitForViewerState, downloadWorkbook });
  await exerciseMultilineCellOptions(page, {
    waitForCondition, waitForViewerState, downloadWorkbook, assertOpenpyxlReopens,
  });
  await exerciseEditingGuards(page, { waitForCondition, waitForViewerState });
  await exerciseRangePaste(page, {
    waitForCondition,
    waitForViewerState,
    downloadWorkbook,
    assertOpenpyxlReopens,
    assertViewerReopens,
  });
  await exerciseLargeRangePaste(page, {
    waitForCondition,
    waitForViewerState,
    downloadWorkbook,
    assertOpenpyxlReopens,
  });
  await exerciseMutationContinuity(page);

  const state = await page.evaluate(() => globalThis.__rxlsViewerState());
  if (
    !state.rendered ||
    state.busy ||
    state.format !== "xlsx" ||
    state.mode !== "sheet" ||
    state.sheetCount !== 2 ||
    state.editCapability !== "read-write" ||
    state.dirty
  ) {
    throw new Error(
      `unexpected initial viewer state: ${JSON.stringify(state)}`,
    );
  }

  const delayedLegacyStarted = deferred();
  const releaseDelayedLegacy = deferred();
  const delayedLegacyFinished = deferred();
  const delayedLegacyRoute = async (route) => {
    delayedLegacyStarted.resolve();
    await releaseDelayedLegacy.promise;
    try {
      await route.continue();
    } catch (error) {
      if (!/aborted|closed|handled/i.test(String(error))) {
        throw error;
      }
    } finally {
      delayedLegacyFinished.resolve();
    }
  };
  await page.evaluate(() => {
    const nativeFetch = globalThis.fetch.bind(globalThis);
    globalThis.fetch = (resource, options = {}) => {
      const url = resource instanceof Request ? resource.url : String(resource);
      const requestOptions = url.endsWith("/samples/legacy-korean.xls")
        ? { ...options, signal: undefined }
        : options;
      return nativeFetch(resource, requestOptions);
    };
    globalThis.__restoreRxlsFetch = () => {
      globalThis.fetch = nativeFetch;
      delete globalThis.__restoreRxlsFetch;
    };
  });
  await page.route("**/samples/legacy-korean.xls", delayedLegacyRoute);
  await selectSample(page, "legacy-korean");
  await delayedLegacyStarted.promise;
  await selectSample(page, "binary-workbook");
  releaseDelayedLegacy.resolve();
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "xlsb" && snapshot.rendered && !snapshot.busy,
    "latest sample request",
  );
  await delayedLegacyFinished.promise;
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).format,
    "xlsb",
  );
  assert.equal(await page.locator("#error-banner").isHidden(), true);
  await page.unroute("**/samples/legacy-korean.xls", delayedLegacyRoute);
  await page.evaluate(() => globalThis.__restoreRxlsFetch());
  await selectSample(page, "operations-report");
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "xlsx" &&
      snapshot.editCapability === "read-write" &&
      snapshot.rendered &&
      !snapshot.busy,
    "workbook after delayed request",
  );

  await page.evaluate(async () => {
    const runtimeUrl = new URL("runtime/js/client.mjs", document.baseURI).href;
    const { RenderWorkerClient } = await import(runtimeUrl);
    const originalOpen = RenderWorkerClient.prototype.open;
    let delayNextOpen = true;
    globalThis.__rxlsOpenDelay = { started: false, finished: false };
    RenderWorkerClient.prototype.open = async function (...args) {
      const delayed = delayNextOpen;
      if (delayed) {
        delayNextOpen = false;
        globalThis.__rxlsOpenDelay.started = true;
        await new Promise((resolve) => setTimeout(resolve, 350));
      }
      try {
        return await originalOpen.apply(this, args);
      } finally {
        if (delayed) {
          globalThis.__rxlsOpenDelay.finished = true;
        }
      }
    };
    globalThis.__restoreRxlsOpen = () => {
      RenderWorkerClient.prototype.open = originalOpen;
      delete globalThis.__restoreRxlsOpen;
    };
  });
  await selectSample(page, "legacy-korean");
  await waitForCondition(
    () => page.evaluate(() => globalThis.__rxlsOpenDelay.started),
    "delayed worker open start",
  );
  await selectSample(page, "open-document");
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "ods" && snapshot.rendered && !snapshot.busy,
    "latest worker open",
  );
  await waitForCondition(
    () => page.evaluate(() => globalThis.__rxlsOpenDelay.finished),
    "delayed worker open completion",
  );
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).format,
    "ods",
  );
  assert.equal(await page.locator("#error-banner").isHidden(), true);
  await page.evaluate(() => globalThis.__restoreRxlsOpen());
  await selectSample(page, "operations-report");
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "xlsx" && snapshot.rendered && !snapshot.busy,
    "workbook after delayed worker open",
  );

  await page.locator('#sheet-list button[data-index="1"]').click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.sheetIndex === 1 && !snapshot.busy,
    "Metrics",
  );
  await page.locator('#sheet-list button[data-index="0"]').click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.sheetIndex === 0 && !snapshot.busy,
    "Operations",
  );

  await assertDownload(page, "#export-svg", ".svg");
  await assertDownload(page, "#export-png", ".png");

  await page.evaluate(async () => {
    const runtimeUrl = new URL("runtime/js/client.mjs", document.baseURI).href;
    const { RenderWorkerClient } = await import(runtimeUrl);
    const originalReadCell = RenderWorkerClient.prototype.readCell;
    let delayNextRead = true;
    let releaseDelayedRead;
    const delayedRead = new Promise((resolve) => {
      releaseDelayedRead = resolve;
    });
    globalThis.__rxlsCellReadDelay = { started: false, finished: false };
    RenderWorkerClient.prototype.readCell = async function (...args) {
      const delayed = delayNextRead;
      if (delayed) {
        delayNextRead = false;
        globalThis.__rxlsCellReadDelay.started = true;
        await delayedRead;
      }
      try {
        return await originalReadCell.apply(this, args);
      } finally {
        if (delayed) {
          globalThis.__rxlsCellReadDelay.finished = true;
        }
      }
    };
    globalThis.__releaseRxlsCellRead = releaseDelayedRead;
    globalThis.__restoreRxlsReadCell = () => {
      RenderWorkerClient.prototype.readCell = originalReadCell;
      delete globalThis.__releaseRxlsCellRead;
      delete globalThis.__restoreRxlsReadCell;
    };
  });
  await page.locator("#edit-cell").click();
  await page.locator("#cell-dialog").waitFor({ state: "visible" });
  await waitForCondition(
    () => page.evaluate(() => globalThis.__rxlsCellReadDelay.started),
    "delayed cell read start",
  );
  assert.equal(await page.locator("#apply-cell-edit").isDisabled(), true);
  assert.equal(await page.locator("#cell-value").inputValue(), "");
  await page.locator("#cell-reference").fill("B1");
  assert.equal(await page.locator("#apply-cell-edit").isDisabled(), true);
  assert.equal(await page.locator("#cell-value").inputValue(), "");
  assert.equal(await page.locator("#cell-formula").inputValue(), "");
  assert.equal(await page.locator("#cell-cached-value").inputValue(), "");
  await page.locator("#read-cell").click();
  await waitForCondition(
    async () =>
      (await page.locator("#cell-current-value").textContent()).startsWith(
        "B1:",
      ) && !(await page.locator("#apply-cell-edit").isDisabled()),
    "B1 cell read",
  );
  const b1Editor = await cellEditorSnapshot(page);
  await page.evaluate(() => globalThis.__releaseRxlsCellRead());
  await waitForCondition(
    () => page.evaluate(() => globalThis.__rxlsCellReadDelay.finished),
    "delayed cell read completion",
  );
  assert.deepEqual(await cellEditorSnapshot(page), b1Editor);
  assert.equal(await page.locator("#apply-cell-edit").isDisabled(), false);
  await page.evaluate(() => globalThis.__restoreRxlsReadCell());
  await page.locator("#cell-reference").fill("A1");
  assert.equal(await page.locator("#apply-cell-edit").isDisabled(), true);
  assert.equal(await page.locator("#cell-value").inputValue(), "");
  assert.equal(await page.locator("#cell-formula").inputValue(), "");
  assert.equal(await page.locator("#cell-cached-value").inputValue(), "");
  await page.locator("#read-cell").click();
  await waitForCondition(
    async () => !(await page.locator("#apply-cell-edit").isDisabled()),
    "A1 cell read",
  );
  if (process.env.RXLS_VIEWER_SCREENSHOTS) {
    await mkdir(new URL("../../target/viewer-e2e/", import.meta.url), {
      recursive: true,
    });
    await page.screenshot({
      path: fileURLToPath(
        new URL("../../target/viewer-e2e/edit-dialog.png", import.meta.url),
      ),
      fullPage: true,
    });
  }
  await page.locator("#cell-kind").selectOption("text");
  await page.locator("#cell-value").fill("Browser edited XLSX");
  await page.locator("#apply-cell-edit").click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.dirty && snapshot.canUndo && !snapshot.busy,
    "XLSX cell edit",
  );
  assert.match(
    await page.locator("#document-surface").textContent(),
    /Browser edited XLSX/,
  );

  await page.locator("#undo-edit").click();
  await waitForViewerState(
    page,
    (snapshot) => !snapshot.dirty && snapshot.canRedo && !snapshot.busy,
    "XLSX undo",
  );
  await page.locator("#redo-edit").click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.dirty && snapshot.canUndo && !snapshot.busy,
    "XLSX redo",
  );

  await page.locator("#document-properties").click();
  await page.locator("#properties-dialog").waitFor({ state: "visible" });
  await page.locator("#property-title").fill("rxls browser preservation proof");
  await page.locator('#properties-form button[type="submit"]').click();
  const xlsxEdited = await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.dirty &&
      snapshot.editedParts.includes("xl/worksheets/sheet1.xml") &&
      snapshot.editedParts.includes("docProps/core.xml") &&
      !snapshot.busy,
    "XLSX document properties",
  );
  assert.equal(xlsxEdited.editCapability, "read-write");

  const xlsxDownload = await downloadWorkbook(page, ".xlsx");
  assert.equal(xlsxDownload.fileName, "operations-report-edited.xlsx");
  const xlsxSource = await readFile(
    new URL("../samples/operations-report.xlsx", import.meta.url),
  );
  assertZipPartsEqual(xlsxSource, xlsxDownload.bytes, ["xl/styles.xml"]);
  assertZipPartChanged(
    xlsxSource,
    xlsxDownload.bytes,
    "xl/worksheets/sheet1.xml",
  );
  await assertOpenpyxlReopens(xlsxDownload.path, {
    expected: "Browser edited XLSX",
    expectedTitle: "rxls browser preservation proof",
  });
  await assertViewerReopens(page, xlsxDownload, {
    format: "xlsx", label: "XLSX scalar-properties download reopened clean",
    cells: {
      A1: { kind: "text", value: "Browser edited XLSX" },
      C4: { kind: "number", value: "420000" },
    },
  }, { waitForCondition, waitForViewerState });

  await Promise.all([
    page.waitForEvent("dialog").then(async (prompt) => {
      assert.match(prompt.message(), /Discard unsaved workbook edits/);
      await prompt.dismiss();
    }),
    selectSample(page, "legacy-korean"),
  ]);
  assert.equal(
    await page.locator("#sample-select").inputValue(),
    "operations-report",
  );
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "xlsx" && snapshot.dirty && !snapshot.busy,
    "cancelled sample switch",
  );

  await Promise.all([
    page.waitForEvent("dialog").then(async (prompt) => {
      assert.match(prompt.message(), /Discard unsaved workbook edits/);
      await prompt.accept();
    }),
    selectSample(page, "legacy-korean"),
  ]);

  for (const sample of [
    {
      id: "legacy-korean",
      format: "xls",
      reason: "legacy-biff",
      message: "XLS is read-only in the browser",
    },
    {
      id: "binary-workbook",
      format: "xlsb",
      reason: "binary-package",
      message: "XLSB is read-only in the browser",
    },
    {
      id: "open-document",
      format: "ods",
      reason: "open-document",
      message: "ODS is read-only in the browser",
    },
  ]) {
    if (sample.id !== "legacy-korean") {
      await selectSample(page, sample.id);
    }
    const readOnly = await waitForViewerState(
      page,
      (snapshot) =>
        snapshot.format === sample.format &&
        snapshot.editCapability === "read-only" &&
        snapshot.editReason === sample.reason &&
        snapshot.rendered &&
        !snapshot.busy,
      sample.id,
    );
    assert.equal(readOnly.dirty, false);
    assert.equal(await page.locator("#edit-cell").isDisabled(), true);
    assert.equal(await page.locator("#save-document").isDisabled(), true);
    assert.equal(await page.locator("#editing-reason").isVisible(), true);
    assert.equal(
      await page.locator("#editing-reason").textContent(),
      sample.message,
    );
    assert.equal(
      await page.locator("#edit-cell").getAttribute("aria-describedby"),
      "editing-reason",
    );
    assert.equal(
      await page.locator("#save-document").getAttribute("aria-describedby"),
      "editing-reason",
    );
    if (process.env.RXLS_VIEWER_SCREENSHOTS && sample.id === "legacy-korean") {
      await page.screenshot({
        path: fileURLToPath(
          new URL("../../target/viewer-e2e/read-only.png", import.meta.url),
        ),
        fullPage: true,
      });
    }
  }

  await exerciseReadOnlyInspection(page, { waitForCondition, waitForViewerState });

  await selectSample(page, "macro-preservation");
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.format === "xlsm" &&
      snapshot.editCapability === "read-write" &&
      snapshot.rendered &&
      !snapshot.busy,
    "macro preservation sample",
  );
  assert.equal(await page.locator("#editing-reason").isHidden(), true);
  assert.equal(
    await page.locator("#edit-cell").getAttribute("aria-describedby"),
    null,
  );
  await page.locator("#edit-cell").click();
  await page.locator("#cell-reference").fill("A1");
  await page.locator("#read-cell").click();
  await page.locator("#cell-kind").selectOption("text");
  await page.locator("#cell-value").fill("VBA package preserved");
  await page.locator('#cell-form button[type="submit"]').click();
  await waitForViewerState(
    page,
    (snapshot) => snapshot.dirty && snapshot.canUndo && !snapshot.busy,
    "XLSM cell edit",
  );
  const xlsmDownload = await downloadWorkbook(page, ".xlsm");
  assert.equal(xlsmDownload.fileName, "macro-preservation-edited.xlsm");
  const xlsmSource = await readFile(
    new URL(`../samples/${PRESERVATION_FIXTURE.sourceFile}`, import.meta.url),
  );
  assertZipPartsEqual(xlsmSource, xlsmDownload.bytes, PRESERVED_PARTS);
  assertZipPartChanged(
    xlsmSource,
    xlsmDownload.bytes,
    "xl/worksheets/sheet1.xml",
  );
  await assertOpenpyxlReopens(xlsmDownload.path, {
    expected: "VBA package preserved",
    requireVba: true,
  });
  await page.locator("#undo-edit").click();
  await waitForViewerState(
    page,
    (snapshot) => !snapshot.dirty && snapshot.canRedo && !snapshot.busy,
    "XLSM undo to clean source",
  );
  await exerciseMacroRoundtrip(page, xlsmSource, {
    waitForCondition, waitForViewerState, downloadWorkbook,
    assertOpenpyxlReopens, assertZipPartsEqual, assertZipPartChanged,
  });

  await page
    .locator("#file-input")
    .setInputFiles(
      fileURLToPath(
        new URL("../samples/operations-report.xlsx", import.meta.url),
      ),
    );
  await waitForViewerState(
    page,
    (snapshot) =>
      snapshot.source === "Local file" && snapshot.rendered && !snapshot.busy,
    "local workbook",
  );
  assert.equal(await page.locator("#sample-select").inputValue(), "");

  await page.locator("#page-view").click();
  await page.locator("#page-controls").waitFor({ state: "visible" });
  await page.locator("#document-surface svg").waitFor({ state: "visible" });
  const pageState = await waitForViewerState(
    page,
    (value) => value.mode === "page" && !value.busy && value.rendered,
    "initial print preview rendered",
  );
  if (pageState.mode !== "page" || pageState.pageIndex !== 0) {
    throw new Error(`page mode did not settle: ${JSON.stringify(pageState)}`);
  }

  if (process.env.RXLS_VIEWER_SCREENSHOTS) {
    await mkdir(new URL("../../target/viewer-e2e/", import.meta.url), {
      recursive: true,
    });
    await page.screenshot({
      path: fileURLToPath(
        new URL("../../target/viewer-e2e/desktop.png", import.meta.url),
      ),
      fullPage: true,
    });
  }

  // Escape is a mobile drawer shortcut; the desktop panel stays usable.
  await page.locator("#sidebar-toggle").focus();
  await page.keyboard.press("Enter");
  // Keyboard dispatch can finish before the sidebar visibility transition.
  await page.locator("body.sidebar-open #sidebar").waitFor({ state: "visible" });
  await page.locator("#panel-open").focus();
  assert.equal(
    await page.locator("#panel-open").evaluate((element) => document.activeElement === element),
    true,
  );
  await page.keyboard.press("Escape");
  assert.equal(
    await page.locator("#sidebar-toggle").getAttribute("aria-expanded"),
    "true",
  );
  assert.equal(await page.locator("#sidebar").isVisible(), true);
  assert.equal(
    await page.locator("#sidebar").evaluate((element) => element.inert),
    false,
  );
  await page.locator("#sidebar-toggle").click();

  await page.setViewportSize({ width: 390, height: 844 });
  const panelToggle = page.locator("#sidebar-toggle");
  assert.equal(await panelToggle.getAttribute("aria-controls"), "sidebar");
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "false");
  await panelToggle.focus();
  await page.keyboard.press("Enter");
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "true");
  await page.locator("body.sidebar-open #sidebar").waitFor({ state: "visible" });
  assert.equal(
    await page.locator("#sidebar").evaluate((element) => element.inert),
    false,
  );
  await page.locator("#panel-open").focus();
  await page.keyboard.press("Escape");
  assert.equal(
    await panelToggle.getAttribute("aria-expanded"),
    "false",
    "Escape closes the mobile workbook panel",
  );
  assert.equal(
    await panelToggle.evaluate((element) => document.activeElement === element),
    true,
    "Escape restores focus to the mobile panel toggle",
  );
  assert.equal(
    await page.locator("#sidebar").evaluate((element) => element.inert),
    true,
  );

  await page.keyboard.press("Space");
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "true");
  await page.locator("body.sidebar-open #sidebar").waitFor({ state: "visible" });
  // The panel can remain open behind a modal; the modal owns the first Escape.
  await page.keyboard.press("Control+e");
  await page.locator("#cell-dialog").waitFor({ state: "visible" });
  await page.keyboard.press("Escape");
  await page.locator("#cell-dialog").waitFor({ state: "hidden" });
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "true");
  await page.locator(".brand").focus();
  await page.keyboard.press("Escape");
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "false");
  assert.equal(
    await panelToggle.evaluate((element) => document.activeElement === element),
    true,
    "Escape restores toggle focus even when focus was outside the panel",
  );

  await panelToggle.click();
  await page
    .locator("body.sidebar-open #sidebar")
    .waitFor({ state: "visible" });
  await page.waitForTimeout(250);
  const sidebarBox = await page.locator("#sidebar").boundingBox();
  if (!sidebarBox || sidebarBox.x < -1 || sidebarBox.width > 390) {
    throw new Error(
      `mobile sidebar is outside the viewport: ${JSON.stringify(sidebarBox)}`,
    );
  }
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth > innerWidth,
  );
  if (overflow) {
    throw new Error("viewer introduces horizontal page overflow on mobile");
  }
  if (process.env.RXLS_VIEWER_SCREENSHOTS) {
    await page.screenshot({
      path: fileURLToPath(
        new URL("../../target/viewer-e2e/mobile.png", import.meta.url),
      ),
      fullPage: true,
    });
  }
  const scrimX = Math.min(389, Math.ceil(sidebarBox.x + sidebarBox.width + 12));
  await page.mouse.click(scrimX, Math.floor(844 / 2));
  await waitForCondition(
    async () =>
      !(await page
        .locator("body")
        .evaluate((body) => body.classList.contains("sidebar-open"))),
    "mobile sidebar close",
  );
  assert.equal(await panelToggle.getAttribute("aria-expanded"), "false");
  assert.equal(
    await page.locator("#sidebar").evaluate((element) => element.inert),
    true,
  );
  await page.locator("#edit-cell").click();
  await page.locator("#cell-dialog").waitFor({ state: "visible" });
  const dialogBox = await page.locator("#cell-dialog").boundingBox();
  if (
    !dialogBox ||
    dialogBox.x < -1 ||
    dialogBox.y < -1 ||
    dialogBox.x + dialogBox.width > 391 ||
    dialogBox.y + dialogBox.height > 845
  ) {
    throw new Error(
      `mobile edit dialog is outside the viewport: ${JSON.stringify(dialogBox)}`,
    );
  }
  if (process.env.RXLS_VIEWER_SCREENSHOTS) {
    await page.screenshot({
      path: fileURLToPath(
        new URL(
          "../../target/viewer-e2e/mobile-edit-dialog.png",
          import.meta.url,
        ),
      ),
      fullPage: true,
    });
  }
  await page.locator("#close-cell-dialog").click();
  if (!(await page.locator("#error-banner").isHidden())) {
    throw new Error(
      `viewer reported an error: ${(await page.locator("#error-banner").textContent())?.trim()}`,
    );
  }
  if (pageErrors.length > 0) {
    throw pageErrors[0];
  }
  if (consoleErrors.length > 0) {
    throw new Error(
      `viewer logged console errors: ${JSON.stringify(consoleErrors)}`,
    );
  }
  if (failedResponses.length > 0) {
    throw new Error(
      `viewer returned failed responses: ${JSON.stringify(failedResponses)}`,
    );
  }
  await recordJourney("production-browser", {
    status: "passed", pageErrors: pageErrors.length,
    consoleErrors: consoleErrors.length, failedResponses: failedResponses.length,
    syntheticKoreanComposition: "passed", nativeOsKoreanIme: "not_verified",
  });
  console.log("viewer browser smoke passed");
}
// BEGIN owned-runtime-guard: executed unchanged by the isolated helper models.
async function runOwnedBrowser({ startServer, startBrowser, run, record, cleanupMs = 10_000 }) {
  let ownedServer = null, ownedBrowser = null, primary = null, stage = "start-server";
  let cleanup;
  const errorText = (error) => String(error).slice(0, 2048);
  async function closeBounded(name, resource, close) {
    if (!resource) return { name, status: "not-created", attempted: false };
    const startedAt = Date.now();
    let timer;
    try {
      const result = await Promise.race([
        Promise.resolve().then(close).then(() => ({ status: "closed" }),
          (error) => ({ status: "failed", error: errorText(error) })),
        new Promise((resolve) => { timer = setTimeout(() => resolve({ status: "timed-out" }), cleanupMs); }),
      ]);
      return { name, attempted: true, elapsedMs: Date.now() - startedAt, ...result };
    } finally {
      clearTimeout(timer);
    }
  }
  try {
    ownedServer = await startServer();
    stage = "start-browser";
    ownedBrowser = await startBrowser();
    stage = "journey";
    await run();
  } catch (error) {
    primary = error;
  } finally {
    // Start both independent close attempts even if either throws or times out.
    // A timed-out close is not an exit proof; the owned outer job remains required.
    cleanup = await Promise.all([
      closeBounded("browser", ownedBrowser, () => ownedBrowser.close()),
      closeBounded("preview", ownedServer, () => new Promise((resolve, reject) => {
        ownedServer.httpServer.close((error) => error ? reject(error) : resolve());
      })),
    ]);
  }
  const cleanupFailed = cleanup.some((item) => ["failed", "timed-out"].includes(item.status));
  let receiptError = null;
  try {
    await record({ status: primary || cleanupFailed ? "failed" : "passed", primaryStage: stage,
      primaryError: primary ? errorText(primary) : null, cleanup,
      processExitProof: "owned outer supervisor receipt; close completion alone is not PID absence" });
  } catch (error) {
    receiptError = error;
  }
  if (primary) throw primary;
  if (cleanupFailed) throw new AggregateError(cleanup.filter((item) => ["failed", "timed-out"].includes(item.status))
    .map((item) => new Error(`${item.name} cleanup ${item.status}: ${item.error ?? "deadline"}`)), "Owned browser cleanup failed.");
  if (receiptError) throw receiptError;
}
// END owned-runtime-guard

await runOwnedBrowser({
  startServer: async () => {
    assert.ok(["production", "keyboard-redo", "scrolling"].includes(selectedJourney), "unknown viewer journey");
    basePath = await builtBasePath();
    server = await preview({ base: basePath,
      preview: { host: "127.0.0.1", port, strictPort: true } });
    return server;
  },
  startBrowser: async () => { browser = await chromium.launch(launchOptions); return browser; },
  run: runBrowserJourney,
  record: (receipt) => recordJourney(`${selectedJourney}-browser-lifecycle`, receipt),
});

async function exerciseInlineEditing(page) {
  assert.equal(
    await page.locator("#grid-input").count(),
    1,
    "direct cell input exists",
  );
  const input = page.locator("#grid-input");
  const selection = page.locator("#grid-selection");
  const select = async (reference, expected) => {
    await page.locator("#inspector-reference").fill(reference);
    await page.locator("#inspector-reference").press("Enter");
    await waitForCondition(
      async () =>
        (await selection.getAttribute("data-reference")) === reference,
      `selected ${reference}`,
    );
    if (expected !== undefined) {
      await waitForCondition(
        async () =>
          (await page.locator("#inspector-value").inputValue()) === expected,
        `${reference} source value`,
      );
    }
    await waitForCondition(
      async () => !(await input.isDisabled()),
      `${reference} ready for input`,
    );
  };
  const undo = async () => {
    await input.focus();
    await input.press(process.platform === "darwin" ? "Meta+z" : "Control+z");
    await waitForViewerState(
      page,
      (value) => !value.busy && !value.dirty,
      "inline undo restores source",
    );
  };

  // Click an actual painted value; hit-testing must resolve source C4, not a guessed grid.
  const valueBox = await page
    .locator("svg text")
    .filter({ hasText: /^\$420,000$/ })
    .first()
    .boundingBox();
  assert.ok(valueBox, "numeric value has visible geometry");
  await page.mouse.click(
    valueBox.x + valueBox.width / 2,
    valueBox.y + valueBox.height / 2,
  );
  await waitForCondition(
    async () => (await selection.getAttribute("data-reference")) === "C4",
    "pointer hit C4",
  );
  await waitForCondition(
    async () => !(await input.isDisabled()),
    "pointer cell read",
  );
  assert.equal(
    await input.inputValue(),
    "420000",
    "one click opens the existing value",
  );
  assert.match(await input.getAttribute("aria-label"), /C4: Edit cell/);
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).dirty,
    false,
    "a click alone does not mutate the workbook",
  );
  await input.press(process.platform === "darwin" ? "Meta+a" : "Control+a");
  await page.keyboard.type("125000");
  assert.equal(
    await page.locator("#inspector-value").inputValue(),
    "125000",
    "formula bar follows in-cell typing before commit",
  );
  await input.press("Enter");
  await waitForViewerState(
    page,
    (value) => !value.busy && value.dirty,
    "inline numeric commit",
  );
  await select("C4", "125000");
  assert.ok(
    await page
      .locator("svg text")
      .filter({ hasText: /^\$1,079,000$/ })
      .count(),
    "changing C4 recalculates the dependent SUM total",
  );
  const recalculatedDownload = await downloadWorkbook(page, ".xlsx");
  await assertOpenpyxlReopens(recalculatedDownload.path, {
    expected: "Q3 Operations Snapshot",
    cacheCell: "C10",
    expectedCache: 1079000,
  });
  await undo();
  assert.ok(
    await page
      .locator("svg text")
      .filter({ hasText: /^\$1,374,000$/ })
      .count(),
    "undo restores both the edited value and formula cache",
  );
  await select("C4", "420000");

  await input.focus();
  await input.press("ArrowRight");
  await waitForCondition(
    async () => (await selection.getAttribute("data-reference")) === "D4",
    "right cell navigation",
  );
  await input.press("ArrowDown");
  await waitForCondition(
    async () => (await selection.getAttribute("data-reference")) === "D5",
    "down cell navigation",
  );
  await input.press("Tab");
  await waitForCondition(
    async () => (await selection.getAttribute("data-reference")) === "E5",
    "Tab navigation",
  );
  await input.press("Shift+Tab");
  await waitForCondition(
    async () => (await selection.getAttribute("data-reference")) === "D5",
    "reverse Tab navigation",
  );

  await select("A1", "Q3 Operations Snapshot");
  await input.press("Shift+Tab");
  await waitForCondition(
    () =>
      page
        .locator("#viewer-viewport")
        .evaluate((element) => document.activeElement === element),
    "Shift+Tab exits the first cell to the preceding focus stop",
  );

  await select("E10");
  await input.click();
  await input.fill("Last cell saved before leaving");
  await input.press("Tab");
  await waitForCondition(
    () =>
      page
        .locator('#sheet-list button[data-index="0"]')
        .evaluate((element) => document.activeElement === element),
    "Tab commits the last cell and focuses the next outside control",
  );
  await select("E10", "Last cell saved before leaving");
  await undo();
  await select("E10");
  await input.click();
  await input.fill("=UNKNOWNFUNCTION(1)");
  await input.press("Tab");
  await page.locator("#error-banner").waitFor({ state: "visible" });
  await waitForCondition(
    async () => !(await input.isDisabled()),
    "failed edge commit settled",
  );
  assert.equal(await input.inputValue(), "=UNKNOWNFUNCTION(1)");
  assert.equal(
    await input.evaluate((element) => document.activeElement === element),
    true,
  );
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).dirty,
    false,
  );
  await input.press("Escape");
  await page.locator("#dismiss-error").click();

  await select("C4", "420000");
  await input.click();
  assert.equal(await input.inputValue(), "420000");
  await input.fill("999");
  await input.press("Escape");
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).dirty,
    false,
  );

  // Synthetic composition/keyCode 229 coverage; this does not exercise an OS IME.
  await input.focus();
  await input.dispatchEvent("compositionstart", { data: "" });
  await input.fill("한글 편집");
  await input.dispatchEvent("keydown", {
    key: "Enter",
    code: "Enter",
    isComposing: true,
    keyCode: 229,
    bubbles: true,
    cancelable: true,
  });
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).dirty,
    false,
  );
  assert.equal(await input.inputValue(), "한글 편집");
  await input.dispatchEvent("compositionend", { data: "한글 편집" });
  // Legacy IME key events may report only keyCode 229, including at the global handler.
  await input.dispatchEvent("keydown", {
    key: "Escape",
    keyCode: 229,
    bubbles: true,
    cancelable: true,
  });
  assert.equal(await input.inputValue(), "한글 편집");
  assert.match(
    await page.locator("#grid-layer").getAttribute("class"),
    /(?:^|\s)is-editing(?:\s|$)/,
  );
  await input.press("Enter");
  await waitForViewerState(
    page,
    (value) => !value.busy && value.dirty,
    "composed text commit",
  );
  await select("C4", "한글 편집");
  await undo();
  await recordJourney("synthetic Korean composition", {
    status: "passed", input: "dispatchEvent compositionstart/compositionend and keyCode 229",
    nativeOsKoreanIme: "not_verified",
  });

  await select("C4", "420000");
  await input.press("F2");
  await input.fill("=C5*2");
  await input.press("Enter");
  await waitForViewerState(
    page,
    (value) => !value.busy && value.dirty,
    "computed inline formula",
  );
  await select("C4", "=C5*2");
  assert.ok(
    await page
      .locator("svg text")
      .filter({ hasText: /^\$370,000$/ })
      .count(),
    "formula cache is computed",
  );
  await undo();

  await select("C4", "420000");
  await input.press("F2");
  await input.fill("=UNKNOWNFUNCTION(1)");
  await input.press("Enter");
  await page.locator("#error-banner").waitFor({ state: "visible" });
  assert.equal(
    await input.inputValue(),
    "=UNKNOWNFUNCTION(1)",
    "rejected formula keeps draft",
  );
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).dirty,
    false,
  );
  await page.locator("#page-view").click();
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).mode,
    "sheet",
    "invalid draft blocks context change",
  );
  await waitForCondition(
    async () => !(await input.isDisabled()),
    "rejected context-switch commit settled",
  );
  await page.keyboard.press("Escape");
  await page.locator("#dismiss-error").click();

  // A toolbar save must include an unfinished inline draft, not silently export the prior value.
  await select("A1", "Q3 Operations Snapshot");
  await input.press("F2");
  await input.fill("'00123");
  const downloadPromise = page.waitForEvent("download");
  await page.locator("#quick-save").click();
  const download = await downloadPromise;
  const savePath = await retainDownload(download, download.suggestedFilename());
  assert.ok(savePath);
  await assertOpenpyxlReopens(savePath, { expected: "00123" });
  await waitForViewerState(page, (value) => !value.busy, "inline draft saved");
  await undo();
  await select("A1", "Q3 Operations Snapshot");

  await page.locator("#page-view").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && value.mode === "page",
    "noninteractive print preview",
  );
  assert.equal(await selection.isHidden(), true);
  await page.locator("#sheet-view").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && value.mode === "sheet",
    "interactive sheet restored",
  );
}

async function exerciseMutationContinuity(page) {
  // Derive a bounded, project-owned workbook in memory: multiple print pages
  // and one unsupported formula whose existing cache must remain explicit.
  const entries = readZipEntries(
    await readFile(
      new URL("../samples/operations-report.xlsx", import.meta.url),
    ),
  );
  const sheetName = "xl/worksheets/sheet1.xml";
  entries.set(
    sheetName,
    Buffer.from(
      entries
        .get(sheetName)
        .toString()
        .replace('fitToPage="1"', 'fitToPage="0"')
        .replace(/<pageSetup[^>]*\/>/, '<pageSetup paperSize="9" scale="100"/>')
        .replace(
          "</sheetData>",
          '<row r="80"><c r="E80"><f>UNKNOWNFUNCTION(1)</f><v>7</v></c></row></sheetData>',
        ),
    ),
  );
  entries.set(
    "xl/workbook.xml",
    Buffer.from(
      entries
        .get("xl/workbook.xml")
        .toString()
        .replace("'Operations'!$A$1:$E$10", "'Operations'!$A$1:$E$80"),
    ),
  );
  await page.locator("#file-input").setInputFiles({
    name: "mutation-continuity.xlsx",
    mimeType:
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    buffer: createStoredZip(
      [...entries].map(([name, data]) => ({ name, data })),
    ),
  });
  await waitForViewerState(
    page,
    (value) => value.fileName === "mutation-continuity.xlsx" && !value.busy,
    "continuity workbook opened",
  );
  await page.locator("#page-view").click();
  await waitForViewerState(
    page,
    (value) => value.mode === "page" && !value.busy,
    "continuity pages prepared",
  );
  assert.equal(
    await page.locator("#next-page").isDisabled(),
    false,
    "fixture has multiple pages",
  );
  await page.locator("#next-page").click();
  await waitForViewerState(
    page,
    (value) => value.pageIndex === 1 && !value.busy,
    "second print page",
  );

  await page.locator("#edit-cell").click();
  await page.locator("#cell-dialog").waitFor({ state: "visible" });
  await page.locator("#cell-reference").fill("C4");
  await page.locator("#read-cell").click();
  await waitForCondition(
    async () => !(await page.locator("#apply-cell-edit").isDisabled()),
    "continuity cell ready",
  );
  await page.locator("#cell-value").fill("125000");
  await page.locator("#apply-cell-edit").click();
  await waitForViewerState(
    page,
    (value) => value.dirty && !value.busy,
    "second-page cell mutation",
  );
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).pageIndex,
    1,
  );
  await page.locator("#error-banner").waitFor({ state: "visible" });
  const assertCachedWarning = async () => {
    assert.equal(await page.locator("#error-banner").isHidden(), false);
    assert.match(
      await page.locator("#error-message").textContent(),
      /1 unsupported formula cell.*cached value/i,
    );
  };
  await assertCachedWarning();

  await page.locator("#document-properties").click();
  await page.locator("#properties-dialog").waitFor({ state: "visible" });
  await page
    .locator("#property-title")
    .fill("Metadata does not recalculate formulas");
  await page.locator('#properties-form button[type="submit"]').click();
  await waitForCondition(
    () => page.locator("#properties-dialog").isHidden(),
    "metadata submitted",
  );
  await waitForViewerState(page, (value) => !value.busy, "metadata rendered");
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).pageIndex,
    1,
  );
  await assertCachedWarning();

  await page.locator("#undo-edit").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && value.canRedo,
    "metadata undo",
  );
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).pageIndex,
    1,
  );
  await assertCachedWarning();
  await page.locator("#undo-edit").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && !value.dirty,
    "cell undo clears stale-cache warning",
  );
  assert.equal(await page.locator("#error-banner").isHidden(), true);
  await page.locator("#redo-edit").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && value.dirty,
    "cell redo restores stale-cache warning",
  );
  await assertCachedWarning();
  assert.equal(
    (await page.evaluate(() => globalThis.__rxlsViewerState())).pageIndex,
    1,
  );
  await page.locator("#undo-edit").click();
  await waitForViewerState(
    page,
    (value) => !value.busy && !value.dirty,
    "continuity source restored",
  );
  await selectSample(page, "operations-report");
  await waitForViewerState(
    page,
    (value) => value.fileName === "operations-report.xlsx" && !value.busy,
    "original sample restored",
  );
  await page.locator("#sheet-view").click();
  await waitForViewerState(
    page,
    (value) => value.mode === "sheet" && !value.busy,
    "original sheet view restored",
  );
  assert.equal(await page.locator("#error-banner").isHidden(), true);
}

async function builtBasePath() {
  const html = await readFile(
    new URL("../dist/index.html", import.meta.url),
    "utf8",
  );
  const match = html.match(/(?:src|href)="([^\"]*\/assets\/[^\"]+)"/);
  if (!match) {
    throw new Error("built viewer does not reference a versioned asset");
  }
  const pathname = new URL(match[1], "http://viewer.invalid/").pathname;
  return `${pathname.slice(0, pathname.indexOf("/assets/")) || ""}/`;
}

async function waitForViewerState(page, predicate, label) {
  const deadline = Date.now() + 30_000;
  let snapshot = null;
  while (Date.now() < deadline) {
    snapshot = await page.evaluate(() => globalThis.__rxlsViewerState());
    if (predicate(snapshot)) {
      return snapshot;
    }
    await page.waitForTimeout(50);
  }
  throw new Error(
    `viewer state did not settle for ${label}: ${JSON.stringify(snapshot)}`,
  );
}

async function waitForCondition(predicate, label) {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    if (await predicate()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(`viewer condition did not settle for ${label}`);
}

async function cellEditorSnapshot(page) {
  return {
    status: await page.locator("#cell-current-value").textContent(),
    kind: await page.locator("#cell-kind").inputValue(),
    value: await page.locator("#cell-value").inputValue(),
    formula: await page.locator("#cell-formula").inputValue(),
    cachedKind: await page.locator("#cell-cached-kind").inputValue(),
    cachedValue: await page.locator("#cell-cached-value").inputValue(),
  };
}

async function assertDownload(page, buttonSelector, extension) {
  await page.locator("#export-menu summary").click();
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.locator(buttonSelector).click(),
  ]);
  if (!download.suggestedFilename().endsWith(extension)) {
    throw new Error(`unexpected export name: ${download.suggestedFilename()}`);
  }
  const failure = await download.failure();
  const path = await download.path();
  const info = path ? await stat(path) : null;
  if (failure || !info?.isFile() || info.size < 100) {
    throw new Error(`export failed: ${failure ?? "empty download"}`);
  }
}

async function downloadWorkbook(page, extension) {
  await page.locator("#export-menu summary").click();
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.locator("#save-document").click(),
  ]);
  const fileName = download.suggestedFilename();
  if (!fileName.endsWith(extension)) {
    throw new Error(`unexpected workbook download name: ${fileName}`);
  }
  const failure = await download.failure();
  if (failure) throw new Error(`workbook download failed: ${failure}`);
  const path = await retainDownload(download, fileName);
  const bytes = await readFile(path);
  if (bytes.length < 100) {
    throw new Error("workbook download is empty");
  }
  await waitForViewerState(
    page,
    (snapshot) => !snapshot.busy,
    "workbook download completion",
  );
  await recordJourney("workbook download", {
    fileName, path, bytes: bytes.length, sha256: sha256(bytes),
  });
  return { fileName, bytes, path };
}

async function assertOpenpyxlReopens(
  workbookPath,
  {
    expected,
    cell = "A1",
    expectedTitle = null,
    requireVba = false,
    cacheCell,
    expectedCache,
  },
) {
  const python =
    process.env.RXLS_PYTHON ||
    (process.platform === "win32" ? "python" : "python3");
  const script = fileURLToPath(
    new URL("../scripts/verify-openpyxl-workbook.py", import.meta.url),
  );
  const args = [script, workbookPath, "--cell", cell,
    typeof expected === "number" ? "--expected-number" : "--expected", String(expected)];
  if (expectedTitle !== null) {
    args.push("--expected-title", expectedTitle);
  }
  if (requireVba) {
    args.push("--require-vba");
  }
  if (cacheCell)
    args.push(
      "--cache-cell",
      cacheCell,
      "--expected-cache",
      String(expectedCache),
    );
  const { stdout } = await execFileAsync(python, args, { timeout: 30_000 });
  const report = JSON.parse(stdout);
  assert.equal(report.schema, "rxls.viewer-openpyxl-reopen.v2");
  assert.equal(report.openpyxl, "3.1.5");
  assert.equal(report.value, expected);
  if (cacheCell) assert.equal(report.cache_value, expectedCache);
  if (expectedTitle !== null) {
    assert.equal(report.title, expectedTitle);
  }
  if (requireVba) {
    assert.ok(report.vba_bytes >= 512);
  } else {
    assert.equal(report.vba_bytes, null);
  }
  await recordJourney("openpyxl reopen", { status: "passed", path: workbookPath, ...report });
}

function assertZipPartsEqual(sourceBytes, savedBytes, partNames) {
  const source = readZipEntries(sourceBytes);
  const saved = readZipEntries(savedBytes);
  for (const partName of partNames) {
    assert.ok(source.has(partName), `source ZIP is missing ${partName}`);
    assert.ok(saved.has(partName), `saved ZIP is missing ${partName}`);
    assert.deepEqual(saved.get(partName), source.get(partName), partName);
  }
}

function assertZipPartChanged(sourceBytes, savedBytes, partName) {
  const source = readZipEntries(sourceBytes);
  const saved = readZipEntries(savedBytes);
  assert.ok(source.has(partName), `source ZIP is missing ${partName}`);
  assert.ok(saved.has(partName), `saved ZIP is missing ${partName}`);
  assert.notDeepEqual(saved.get(partName), source.get(partName), partName);
}

function deferred() {
  let resolve;
  const promise = new Promise((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

async function selectSample(page, id) {
  if (
    (await page.locator("#sidebar-toggle").getAttribute("aria-expanded")) !==
    "true"
  ) {
    await page.locator("#sidebar-toggle").click();
  }
  assert.equal(
    await page.locator("#sidebar").evaluate((element) => element.inert),
    false,
  );
  await page.locator("#sample-select").selectOption(id);
}
