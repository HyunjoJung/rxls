import type {
  RenderCapabilities,
  RenderWorkerOutgoingMessage,
} from "./protocol.mjs";

export type RenderMaybePromise<Value> = Value | PromiseLike<Value>;

export interface RenderWasmSession {
  stageViewportJson?(sheetIndex: number, geometryId: string, optionsJson: string): RenderMaybePromise<string>;
  commitViewport?(geometryId: string, revision: string): boolean;
  abortViewport?(geometryId: string): boolean;
  renderViewportTileJson?(sheetIndex: number, geometryId: string, revision: string, rectJson: string, namespace: string): RenderMaybePromise<string>;
  releaseViewport?(sheetIndex: number, geometryId: string, revision: string): boolean;
  inspectionJson(): RenderMaybePromise<string>;
  /** Protocol v3 requires EditState schema 2, including the session observation. */
  editStateJson(): RenderMaybePromise<string>;
  readCellJson(
    sheetIndex: number,
    row: number,
    col: number,
  ): RenderMaybePromise<string>;
  setCellJson(requestJson: string): RenderMaybePromise<string>;
  setCellRecalculateJson?(requestJson: string): RenderMaybePromise<string>;
  setRangeRecalculateJson?(requestJson: string): RenderMaybePromise<string>;
  setDocumentPropertiesJson(requestJson: string): RenderMaybePromise<string>;
  undoEditJson(): RenderMaybePromise<string>;
  redoEditJson(): RenderMaybePromise<string>;
  saveDocumentBytes(): RenderMaybePromise<Uint8Array>;
  printManifestJson(sheetIndex: number, optionsJson: string): RenderMaybePromise<string>;
  renderSheetSvg(sheetIndex: number, optionsJson: string): RenderMaybePromise<string>;
  renderSheetInteractiveJson?(
    sheetIndex: number,
    optionsJson: string,
  ): RenderMaybePromise<string>;
  renderTileSvg(
    sheetIndex: number,
    firstRow: number,
    firstCol: number,
    lastRow: number,
    lastCol: number,
    optionsJson: string,
  ): RenderMaybePromise<string>;
  renderPrintPageSvg(
    sheetIndex: number,
    pageIndex: number,
    optionsJson: string,
  ): RenderMaybePromise<string>;
  renderPrintPagePng(
    sheetIndex: number,
    pageIndex: number,
    dpi: number,
    optionsJson: string,
  ): RenderMaybePromise<Uint8Array>;
  free?(): void;
}

export interface RenderWasmSessionConstructor {
  new (bytes: Uint8Array, fontBundle: Uint8Array): RenderWasmSession;
}

export interface RenderWasmModule {
  readonly RenderSession: RenderWasmSessionConstructor;
  capabilitiesJson(): string;
  viewportCapabilitiesJson?(): string;
}

export type RenderWorkerSend = (
  message: RenderWorkerOutgoingMessage,
  transfer?: ArrayBuffer[],
) => void;

export interface RenderWorkerRuntimeOptions {
  readonly wasm: RenderWasmModule;
  readonly send: RenderWorkerSend;
}

export declare class RenderWorkerRuntime {
  constructor(options: RenderWorkerRuntimeOptions);
  receive(rawMessage: unknown): void;
  closeAll(): void;
  capabilities(): RenderCapabilities;
}

export interface RenderWorkerScope {
  postMessage(message: RenderWorkerOutgoingMessage): void;
  postMessage(message: RenderWorkerOutgoingMessage, transfer: ArrayBuffer[]): void;
  addEventListener(
    type: "message",
    listener: (event: { readonly data: unknown }) => void,
  ): void;
}

export interface InstallRenderWorkerOptions {
  readonly wasm: RenderWasmModule;
  readonly scope?: RenderWorkerScope;
}

export declare function installRenderWorker(
  options: InstallRenderWorkerOptions,
): RenderWorkerRuntime;
