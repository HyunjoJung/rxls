import assert from "node:assert/strict";

interface CdpMessage {
  id?: number;
  method?: string;
  sessionId?: string;
  params?: Record<string, unknown>;
  result?: Record<string, unknown>;
  error?: { code?: number; message?: string };
}

interface CdpTargetInfo {
  targetId: string;
  type: string;
  url: string;
  title?: string;
}

class CdpConnection {
  private readonly socket: WebSocket;
  private nextId = 1;
  private readonly pending = new Map<
    number,
    { resolve(value: Record<string, unknown>): void; reject(error: Error): void }
  >();
  private readonly eventListeners = new Set<(message: CdpMessage) => void>();

  private constructor(socket: WebSocket) {
    this.socket = socket;
    socket.addEventListener("message", (event) => {
      const raw = typeof event.data === "string" ? event.data : String(event.data);
      const parsed = JSON.parse(raw) as CdpMessage;
      if (typeof parsed.id === "number") {
        const entry = this.pending.get(parsed.id);
        if (entry) {
          this.pending.delete(parsed.id);
          if (parsed.error) {
            entry.reject(new Error(parsed.error.message ?? "CDP command failed"));
          } else {
            entry.resolve(parsed.result ?? {});
          }
        }
        return;
      }
      for (const listener of this.eventListeners) {
        listener(parsed);
      }
    });
    socket.addEventListener("close", () => {
      for (const entry of this.pending.values()) {
        entry.reject(new Error("CDP connection closed"));
      }
      this.pending.clear();
    });
  }

  public static async connect(url: string): Promise<CdpConnection> {
    const socket = new WebSocket(url);
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Timed out connecting to CDP")), 10_000);
      socket.addEventListener(
        "open",
        () => {
          clearTimeout(timer);
          resolve();
        },
        { once: true }
      );
      socket.addEventListener(
        "error",
        () => {
          clearTimeout(timer);
          reject(new Error("Failed to connect to CDP WebSocket"));
        },
        { once: true }
      );
    });
    return new CdpConnection(socket);
  }

  public onEvent(listener: (message: CdpMessage) => void): () => void {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  public send(
    method: string,
    params: Record<string, unknown> = {},
    sessionId?: string
  ): Promise<Record<string, unknown>> {
    const id = this.nextId++;
    const payload: Record<string, unknown> = { id, method, params };
    if (sessionId) {
      payload.sessionId = sessionId;
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP command timed out: ${method}`));
      }, 15_000);
      this.pending.set(id, {
        resolve(value) {
          clearTimeout(timer);
          resolve(value);
        },
        reject(error) {
          clearTimeout(timer);
          reject(error);
        }
      });
      this.socket.send(JSON.stringify(payload));
    });
  }

  public close(): void {
    this.socket.close();
  }
}

interface ViewerContext {
  sessionId: string;
  contextId: number;
}

interface ViewerDomSnapshot {
  reference: string;
  inspectorRef: string;
  inspectorValue: string;
  inspectorKind: string;
  inspectorStatus: string;
  selectionVisible: boolean;
  readOnlyLayer: boolean;
  editingLayer: boolean;
  inputHidden: boolean;
  inputDisabled: boolean;
  cellDialogOpen: boolean;
  pasteDialogOpen: boolean;
  activeId: string;
  dirty: boolean;
  errorVisible: boolean;
}

export async function exerciseWebviewCellInspection(cdpPort: number): Promise<void> {
  const versionResponse = await fetch(`http://127.0.0.1:${cdpPort}/json/version`);
  assert.equal(versionResponse.ok, true, "CDP /json/version endpoint must respond");
  const versionInfo = (await versionResponse.json()) as { webSocketDebuggerUrl?: string };
  assert.ok(versionInfo.webSocketDebuggerUrl, "CDP webSocketDebuggerUrl is missing");

  const cdp = await CdpConnection.connect(versionInfo.webSocketDebuggerUrl);
  try {
    const viewer = await findViewerWebviewContext(cdp);
    const evalViewer = async <T>(expression: string): Promise<T> => {
      const response = await cdp.send(
        "Runtime.evaluate",
        {
          expression,
          contextId: viewer.contextId,
          returnByValue: true,
          awaitPromise: true,
          userGesture: true
        },
        viewer.sessionId
      );
      if (response.exceptionDetails) {
        throw new Error(`Webview evaluation failed: ${JSON.stringify(response.exceptionDetails)}`);
      }
      const result = response.result as { value?: T } | undefined;
      return result?.value as T;
    };

    const snapshot = (): Promise<ViewerDomSnapshot> =>
      evalViewer<ViewerDomSnapshot>(`(() => {
        const surface = document.getElementById("document-surface");
        const layer = document.getElementById("grid-layer");
        const selection = document.getElementById("grid-selection");
        const input = document.getElementById("grid-input");
        const refInput = document.getElementById("inspector-reference");
        const valInput = document.getElementById("inspector-value");
        const kind = document.getElementById("inspector-kind");
        const status = document.getElementById("inspector-status");
        const cellDialog = document.getElementById("cell-dialog");
        const pasteDialog = document.getElementById("paste-dialog");
        const errorBanner = document.getElementById("error-banner");
        const state = typeof globalThis.__rxlsViewerState === "function"
          ? globalThis.__rxlsViewerState()
          : { dirty: false };
        return {
          reference: selection?.dataset?.reference ?? "",
          inspectorRef: refInput?.value ?? "",
          inspectorValue: valInput?.value ?? "",
          inspectorKind: kind?.textContent ?? "",
          inspectorStatus: status?.textContent ?? "",
          selectionVisible: Boolean(selection && !selection.hidden && !layer?.hidden && selection.getBoundingClientRect().width > 0),
          readOnlyLayer: Boolean(layer?.classList.contains("is-readonly")),
          editingLayer: Boolean(layer?.classList.contains("is-editing")),
          inputHidden: Boolean(input?.hidden),
          inputDisabled: Boolean(input?.disabled),
          cellDialogOpen: Boolean(cellDialog?.open),
          pasteDialogOpen: Boolean(pasteDialog?.open),
          activeId: document.activeElement?.id ?? "",
          dirty: Boolean(state.dirty),
          errorVisible: Boolean(errorBanner && !errorBanner.hidden),
        };
      })()`);

    const waitSnapshot = async (
      predicate: (state: ViewerDomSnapshot) => boolean,
      label: string
    ): Promise<ViewerDomSnapshot> => {
      const deadline = Date.now() + 15_000;
      let latest = await snapshot();
      while (Date.now() < deadline) {
        if (predicate(latest)) {
          return latest;
        }
        await delay(50);
        latest = await snapshot();
      }
      throw new Error(`VS Code webview did not reach ${label}: ${JSON.stringify(latest)}`);
    };

    // Wait for initial read-only grid mount and A1 inspection.
    const initial = await waitSnapshot(
      (s) =>
        s.selectionVisible &&
        s.reference === "A1" &&
        s.inspectorRef === "A1" &&
        s.inspectorValue.includes("Q3 Operations Snapshot"),
      "initial read-only webview selection"
    );
    assert.equal(initial.readOnlyLayer, true);
    assert.equal(initial.inputHidden, true);
    assert.equal(initial.inputDisabled, true);
    assert.equal(initial.dirty, false);
    assert.equal(initial.errorVisible, false);

    // Click inside C9 ("$128,000") using the actual rendered SVG text geometry.
    const hitC9 = await evalViewer<boolean>(`(() => {
      const texts = [...document.querySelectorAll("#document-surface svg text")];
      const target = texts.find((el) => el.textContent?.trim() === "$128,000");
      if (!target) return false;
      const box = target.getBoundingClientRect();
      const surface = document.getElementById("document-surface");
      surface.dispatchEvent(new PointerEvent("pointerdown", {
        clientX: box.left + box.width / 2,
        clientY: box.top + box.height / 2,
        button: 0,
        bubbles: true,
        cancelable: true,
      }));
      return true;
    })()`);
    assert.equal(hitC9, true, "rendered C9 cell text ($128,000) must exist");
    const afterClickC9 = await waitSnapshot(
      (s) =>
        s.reference === "C9" &&
        s.inspectorRef === "C9" &&
        s.inspectorValue === "128000" &&
        s.inspectorKind === "number",
      "pointer click on C9"
    );
    assert.equal(afterClickC9.activeId, "document-surface");
    assert.equal(afterClickC9.inputHidden, true);
    assert.equal(afterClickC9.dirty, false);

    // ArrowDown from C9 moves onto formula cell C10 (=SUM(C4:C9), cached $1,374,000).
    await evalViewer<void>(`(() => {
      const surface = document.getElementById("document-surface");
      surface.focus();
      surface.dispatchEvent(new KeyboardEvent("keydown", {
        key: "ArrowDown",
        bubbles: true,
        cancelable: true,
      }));
    })()`);
    const atFormulaC10 = await waitSnapshot(
      (s) =>
        s.reference === "C10" &&
        s.inspectorRef === "C10" &&
        s.inspectorValue === "=SUM(C4:C9)" &&
        s.inspectorKind === "formula" &&
        s.inspectorStatus.includes("$1,374,000"),
      "ArrowDown onto formula cell C10"
    );
    assert.equal(atFormulaC10.selectionVisible, true);
    assert.equal(atFormulaC10.inputHidden, true);
    assert.equal(atFormulaC10.inputDisabled, true);
    assert.equal(atFormulaC10.dirty, false);

    // ArrowLeft from C10 moves onto merged A10:B10 anchor A10; ArrowRight returns to C10.
    await evalViewer<void>(`(() => {
      document.getElementById("document-surface").dispatchEvent(new KeyboardEvent("keydown", {
        key: "ArrowLeft",
        bubbles: true,
        cancelable: true,
      }));
    })()`);
    await waitSnapshot(
      (s) =>
        s.reference === "A10" &&
        s.inspectorRef === "A10" &&
        s.inspectorValue === "Portfolio total",
      "ArrowLeft onto merged A10:B10 anchor"
    );

    // Click covered right interior of merged A1:E1 (column C horizontally, row 1 vertically) -> selects anchor A1.
    const hitMergedA1 = await evalViewer<boolean>(`(() => {
      const texts = [...document.querySelectorAll("#document-surface svg text")];
      const titleText = texts.find((el) => el.textContent?.trim() === "Q3 Operations Snapshot");
      const budgetText = texts.find((el) => el.textContent?.trim() === "$420,000");
      if (!titleText || !budgetText) return false;
      const titleBox = titleText.getBoundingClientRect();
      const budgetBox = budgetText.getBoundingClientRect();
      document.getElementById("document-surface").dispatchEvent(new PointerEvent("pointerdown", {
        clientX: budgetBox.left + budgetBox.width / 2,
        clientY: titleBox.top + titleBox.height / 2,
        button: 0,
        bubbles: true,
        cancelable: true,
      }));
      return true;
    })()`);
    assert.equal(hitMergedA1, true, "merged A1:E1 geometry must exist");
    await waitSnapshot(
      (s) =>
        s.reference === "A1" &&
        s.inspectorRef === "A1" &&
        s.inspectorValue === "Q3 Operations Snapshot",
      "clicking merged A1:E1 interior selects anchor A1"
    );

    // Click C10 directly ("$1,374,000") and verify formula + value, then verify edit keys & paste cannot edit.
    const hitC10 = await evalViewer<boolean>(`(() => {
      const texts = [...document.querySelectorAll("#document-surface svg text")];
      const target = texts.find((el) => el.textContent?.trim() === "$1,374,000");
      if (!target) return false;
      const box = target.getBoundingClientRect();
      document.getElementById("document-surface").dispatchEvent(new PointerEvent("pointerdown", {
        clientX: box.left + box.width / 2,
        clientY: box.top + box.height / 2,
        button: 0,
        bubbles: true,
        cancelable: true,
      }));
      return true;
    })()`);
    assert.equal(hitC10, true, "rendered formula cell C10 ($1,374,000) must exist");
    await waitSnapshot(
      (s) =>
        s.reference === "C10" &&
        s.inspectorRef === "C10" &&
        s.inspectorValue === "=SUM(C4:C9)" &&
        s.inspectorStatus.includes("$1,374,000"),
      "pointer click directly on formula cell C10"
    );

    // Verify edit triggers, typing, paste, and shortcuts cannot start an edit; Tab is not trapped.
    const guardReport = await evalViewer<{ tabPrevented: boolean; pastePrevented: boolean }>(`(() => {
      const surface = document.getElementById("document-surface");
      surface.focus();
      for (const init of [
        { key: "Enter" },
        { key: "F2" },
        { key: "Backspace" },
        { key: "Delete" },
        { key: "9" },
        { key: "e", ctrlKey: true },
        { key: "s", ctrlKey: true },
        { key: "z", ctrlKey: true },
        { key: "y", ctrlKey: true },
      ]) {
        surface.dispatchEvent(new KeyboardEvent("keydown", { ...init, bubbles: true, cancelable: true }));
      }
      const pasteData = new DataTransfer();
      pasteData.setData("text/plain", "1\\t2\\n3\\t4");
      const pasteEvent = new ClipboardEvent("paste", {
        clipboardData: pasteData,
        bubbles: true,
        cancelable: true,
      });
      surface.dispatchEvent(pasteEvent);
      const tabEvent = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
      surface.dispatchEvent(tabEvent);
      return { tabPrevented: tabEvent.defaultPrevented, pastePrevented: pasteEvent.defaultPrevented };
    })()`);
    assert.equal(guardReport.tabPrevented, false, "Tab must not be trapped in read-only grid");
    assert.equal(guardReport.pastePrevented, false, "Paste must not open range paste in read-only grid");

    const afterGuards = await snapshot();
    assert.equal(afterGuards.editingLayer, false);
    assert.equal(afterGuards.inputHidden, true);
    assert.equal(afterGuards.inputDisabled, true);
    assert.equal(afterGuards.cellDialogOpen, false);
    assert.equal(afterGuards.pasteDialogOpen, false);
    assert.equal(afterGuards.dirty, false);
    assert.equal(afterGuards.errorVisible, false);
    assert.equal(afterGuards.inspectorRef, "C10");
    assert.equal(afterGuards.inspectorValue, "=SUM(C4:C9)");

    // Manual address input remains functional in VS Code preview.
    await evalViewer<void>(`(() => {
      const refInput = document.getElementById("inspector-reference");
      const form = document.getElementById("cell-inspector");
      refInput.value = "C4";
      refInput.dispatchEvent(new Event("input", { bubbles: true }));
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    })()`);
    await waitSnapshot(
      (s) => s.reference === "C4" && s.inspectorRef === "C4" && s.inspectorValue === "420000",
      "manual inspector address lookup in VS Code preview"
    );
  } finally {
    cdp.close();
  }
}

async function findViewerWebviewContext(cdp: CdpConnection): Promise<ViewerContext> {
  const attachedSessions = new Map<string, string>();
  const contextsBySession = new Map<string, Set<number>>();
  const unsubscribe = cdp.onEvent((message) => {
    if (message.method === "Runtime.executionContextCreated" && message.sessionId) {
      const context = message.params?.context as { id?: number } | undefined;
      if (typeof context?.id === "number") {
        let set = contextsBySession.get(message.sessionId);
        if (!set) {
          set = new Set<number>();
          contextsBySession.set(message.sessionId, set);
        }
        set.add(context.id);
      }
    }
  });

  try {
    const deadline = Date.now() + 20_000;
    while (Date.now() < deadline) {
      const { targetInfos } = (await cdp.send("Target.getTargets")) as {
        targetInfos?: CdpTargetInfo[];
      };
      for (const info of targetInfos ?? []) {
        if (!["iframe", "webview", "page"].includes(info.type)) {
          continue;
        }
        if (info.url.startsWith("devtools://")) {
          continue;
        }
        if (!attachedSessions.has(info.targetId)) {
          try {
            const attached = (await cdp.send("Target.attachToTarget", {
              targetId: info.targetId,
              flatten: true
            })) as { sessionId?: string };
            if (attached.sessionId) {
              attachedSessions.set(info.targetId, attached.sessionId);
              await cdp.send("Runtime.enable", {}, attached.sessionId);
            }
          } catch {
            // Target may have closed between discovery and attach.
          }
        }
      }
      await delay(150);
      for (const sessionId of attachedSessions.values()) {
        const contextIds = [...(contextsBySession.get(sessionId) ?? [])];
        for (const contextId of contextIds) {
          try {
            const evaluated = (await cdp.send(
              "Runtime.evaluate",
              {
                expression: `Boolean(
                  document.querySelector('meta[name="rxls-host-kind"]')?.getAttribute("content") === "vscode" &&
                  document.getElementById("document-surface") &&
                  document.getElementById("inspector-reference") &&
                  document.querySelector("#document-surface svg")
                )`,
                contextId,
                returnByValue: true
              },
              sessionId
            )) as { result?: { value?: unknown } };
            if (evaluated.result?.value === true) {
              return { sessionId, contextId };
            }
          } catch {
            // Execution context may belong to a transient frame.
          }
        }
      }
    }
    throw new Error("Could not locate rendered rxls VS Code webview frame via CDP");
  } finally {
    unsubscribe();
  }
}

function delay(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}
