import rxls, {
  VERSION,
  DEFAULT_EXPORT_MAX_BYTES,
  DEFAULT_SYNC_MAX_INPUT_BYTES,
  RxlsError,
  Format,
  createWorkbook,
  open,
  openSync,
  openPath,
  openPathSync,
  extractText,
  extractTextSync,
  extractTextPath,
  extractTextPathSync,
  excelSerialToDatetime,
  dateToExcelSerial,
  openEditable,
  openEditableSync,
  openEditablePath,
  openEditablePathSync,
  openReader,
  openReaderSync,
  openReaderPath,
  openReaderPathSync,
  type OpenOptions,
  type RxlsErrorKind,
  type CsvNewline,
  type Workbook,
  type Spreadsheet,
  type WorkbookReader,
  type Cell,
  type Sheet,
  type WorkbookReport,
  type DocumentProperties,
  type FormatOptions,
  type Comment,
  type TableInfo,
} from "@rxls/node";

async function checkStrictTypes(samplePath: string, sampleBytes: Uint8Array): Promise<void> {
  const ver: string = VERSION;
  const maxExport: number = DEFAULT_EXPORT_MAX_BYTES;
  const maxSync: number = DEFAULT_SYNC_MAX_INPUT_BYTES;
  void ver;
  void maxExport;
  void maxSync;
  void rxls.open;

  const opts: OpenOptions = {
    maxInflatedBytes: 64 * 1024 * 1024,
    maxRetainedBytes: 32 * 1024 * 1024,
    maxSheets: 128,
    sheetNames: ["Sheet1"],
    codepage: 949,
  };

  const wb: Workbook = await open(sampleBytes, opts);
  const wbSync: Workbook = openSync(sampleBytes);
  const wbPath: Workbook = await openPath(samplePath);
  const wbPathSync: Workbook = openPathSync(samplePath);
  const text: string = await extractText(sampleBytes);
  const textSync: string = extractTextSync(sampleBytes);
  const textPath: string = await extractTextPath(samplePath);
  const textPathSync: string = extractTextPathSync(samplePath);
  const dtHelper: Date | null = excelSerialToDatetime(45366, false);
  const serialHelper: number = dateToExcelSerial(new Date(), false);
  void wbSync;
  void wbPath;
  void wbPathSync;
  void text;
  void textSync;
  void textPath;
  void textPathSync;
  void dtHelper;
  void serialHelper;

  const fmtOpts: FormatOptions = {
    bold: true,
    color: "#FFFFFF",
    fill: [31, 78, 120],
    align: "center",
    valign: "middle",
    borderBottom: "medium",
    numFmt: "#,##0.00",
  };
  const fmt = new Format(fmtOpts).withItalic().withWrap();

  const authored: Workbook = createWorkbook();
  authored.setProperties({ title: "Strict TS", creator: "TypeCheck" });
  const sheet: Sheet = authored.addSheet("Data");
  sheet.write(0, 0, "Metric", fmt);
  sheet.write(0, 1, 100.5, { numFmt: "0.00" });
  sheet.writeFormula(1, 1, "B1*2", 201, fmt);
  sheet.writeFormula(1, 2, "B1*3", fmt);
  sheet.writeFormula(1, 3, "B1*4", { bold: true });
  sheet.writeRichText(2, 0, [["Bold: ", fmt], "plain"]);
  sheet.writeUrl(3, 0, "https://example.com", "Example", fmt);
  sheet.writeUrl(3, 1, "https://example.org", fmt);
  sheet.writeUrl(3, 2, "https://example.net", { underline: true });
  sheet.mergeRange(4, 0, 4, 1, "Footer", fmt);
  sheet.setColumnWidth(0, 20);
  sheet.setRowHeight(0, 18);
  sheet.freezePanes(1, 0);
  sheet.setAutofilter(0, 0, 3, 1);
  sheet.setTabColor("#1F4E78");

  const crlfNewline: CsvNewline = "\r\n";
  const csv: string = await authored.toCsv({
    sheetName: "Data",
    range: "A1:B2",
    delimiter: ",",
    newline: crlfNewline,
    bom: false,
    formulaPolicy: "escape",
    maxOutputBytes: 4096,
  });
  const html: string = await authored.toHtml({ sheet: 0, maxOutputBytes: 4096 });
  const md: string = await authored.toMarkdown({ sheet: 0, maxOutputBytes: 4096 });
  const report: WorkbookReport = await authored.report();
  const props: DocumentProperties = authored.properties();
  const xlsxBuf: Buffer = await authored.toXlsxChecked();
  const rawXlsx: Buffer = await authored.toXlsx();
  await authored.saveXlsx(samplePath, { overwrite: false });
  void csv;
  void html;
  void md;
  void report;
  void props;
  void rawXlsx;

  const cell: Cell | null = wb.sheet(0).cell(0, 0);
  const cellA1: Cell | null = wb.sheet(0).cell("A1");
  const rangeCells: Array<Array<Cell | null>> = wb.sheet(0).range("A1:B2");
  const denseVals: Array<Array<string | number | boolean | null>> = wb
    .sheet(0)
    .rows({ dense: true, valuesOnly: true });
  const objs: Array<Record<string, string | number | boolean | null>> = wb
    .sheet(0)
    .toObjects({ headerRow: 0, raw: true, defval: null, duplicateHeaders: "suffix" });
  const jsonObjs = wb.sheet(0).toJson();
  const comments: Comment[] = wb.sheet(0).comments();
  const tables: TableInfo[] = wb.sheet(0).tables();
  const tableNames: string[] = wb.tableNames();
  const evalBatch = wb.evaluateCells([[wb.sheet(0).name, 0, 0]]);
  const colWidths: Record<number, number> = wb.sheet(0).columnWidths();
  const rowHeights: Record<number, number> = wb.sheet(0).rowHeights();
  const hiddenRows: number[] = wb.sheet(0).hiddenRows();
  const hiddenCols: number[] = wb.sheet(0).hiddenColumns();
  const afRange: [number, number, number, number] | null = wb.sheet(0).autofilterRange();
  const tabCol: string | null = wb.sheet(0).tabColor();
  for (const s of wb) {
    for (const row of s) {
      void row;
    }
  }
  void cellA1;
  void rangeCells;
  void denseVals;
  void objs;
  void jsonObjs;
  void comments;
  void tables;
  void tableNames;
  void evalBatch;
  void colWidths;
  void rowHeights;
  void hiddenRows;
  void hiddenCols;
  void afRange;
  void tabCol;
  if (cell !== null) {
    const k = cell.kind;
    const v = cell.value;
    const cv = cell.cachedValue;
    const dt = cell.asDatetimeTuple();
    const asDate: Date | null = cell.asDate();
    void k;
    void v;
    void cv;
    void dt;
    void asDate;
  }

  const sp: Spreadsheet = await openEditable(xlsxBuf);
  const spSync: Spreadsheet = openEditableSync(xlsxBuf);
  const spPath: Spreadsheet = await openEditablePath(samplePath);
  const spPathSync: Spreadsheet = openEditablePathSync(samplePath);
  void spSync;
  void spPath;
  void spPathSync;

  if (sp.canEdit) {
    const committed: number = await sp.transaction(async (tx) => {
      tx.setCell("Data", 0, 0, "Updated");
      tx.setCell("Data", 0, 1, new Date());
      tx.setComment("Data", 0, 0, "Note", "Author");
      tx.deleteComment("Data", 0, 0);
      tx.setExternalHyperlink("Data", 0, 0, "https://example.com");
      tx.setInternalHyperlink("Data", 0, 1, "Data!A1");
      tx.deleteHyperlink("Data", 0, 0);
      tx.setSheetTabColor("Data", "#1F4E78");
      tx.setPrintArea("Data", "A1:B2");
      tx.setPrintArea("Data", null);
      tx.setTableRange("Data", "Table1", [0, 0, 2, 1]);
      tx.setFormula("Data", 1, 1, "B1*3", 301.5);
      tx.setFormulaCachedValues([["Data", 1, 1, 301.5]]);
      tx.clearCell("Data", 2, 0);
      tx.setDocumentProperties({ title: "Updated" });
      return 1;
    });
    void committed;
    const saved: Buffer = await sp.save();
    await sp.saveTo(samplePath, { overwrite: false });
    void saved;
  }

  const reader: WorkbookReader = await openReader(xlsxBuf);
  const readerSync: WorkbookReader = openReaderSync(xlsxBuf);
  const readerPath: WorkbookReader = await openReaderPath(samplePath);
  const readerPathSync: WorkbookReader = openReaderPathSync(samplePath);
  const streamed: Cell[] = await reader.readWorksheetCells({ sheet: 0, limit: 10 });
  reader.close();
  readerSync[Symbol.dispose]();
  void readerPath;
  void readerPathSync;
  void streamed;

  try {
    await open(new Uint8Array());
  } catch (err: unknown) {
    if (err instanceof RxlsError) {
      const errKind: RxlsErrorKind = err.kind;
      const info: [RxlsErrorKind, string, string | null, string | null, number | null, number | null] = [
        errKind,
        err.location,
        err.cause,
        err.sheet,
        err.row,
        err.col,
      ];
      void info;
    }
  }
}

void checkStrictTypes;
