import * as path from "node:path";
import * as vscode from "vscode";

import { normalizeUriPath, parentUriPath } from "./protocol";

export type DocumentChangeKind = "changed" | "created" | "deleted";

export class RxlsPreviewDocument implements vscode.CustomDocument {
  private readonly changeEmitter = new vscode.EventEmitter<DocumentChangeKind>();
  private readonly disposables: vscode.Disposable[] = [];
  private debounce: NodeJS.Timeout | undefined;
  private disposed = false;

  public readonly onDidChange = this.changeEmitter.event;

  public constructor(public readonly uri: vscode.Uri) {
    this.watch();
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    if (this.debounce) {
      clearTimeout(this.debounce);
      this.debounce = undefined;
    }
    for (const disposable of this.disposables) {
      disposable.dispose();
    }
    this.changeEmitter.dispose();
  }

  private watch(): void {
    const fileName = path.posix.basename(normalizeUriPath(this.uri.path));
    if (!fileName) {
      return;
    }
    const parent = this.uri.with({
      path: parentUriPath(this.uri.path),
      query: "",
      fragment: ""
    });
    try {
      // Watch the parent directory non-recursively and filter by exact URI so
      // filenames containing glob metacharacters never silently fail to match.
      const watcher = vscode.workspace.createFileSystemWatcher(
        new vscode.RelativePattern(parent, "*"),
        false,
        false,
        false
      );
      this.disposables.push(
        watcher,
        watcher.onDidChange((eventUri) => this.handleWatchEvent(eventUri, "changed")),
        watcher.onDidCreate((eventUri) => this.handleWatchEvent(eventUri, "created")),
        watcher.onDidDelete((eventUri) => this.handleWatchEvent(eventUri, "deleted"))
      );
    } catch {
      // Provider-backed resources may not expose watch support. Manual reload remains available.
    }
  }

  private handleWatchEvent(eventUri: vscode.Uri, kind: DocumentChangeKind): void {
    if (this.disposed || !this.matchesUri(eventUri)) {
      return;
    }
    this.schedule(kind);
  }

  private matchesUri(candidate: vscode.Uri): boolean {
    if (candidate.toString() === this.uri.toString()) {
      return true;
    }
    const scheme = this.uri.scheme.toLowerCase();
    if (
      candidate.scheme.toLowerCase() !== scheme ||
      (candidate.query ?? "") !== (this.uri.query ?? "") ||
      (candidate.fragment ?? "") !== (this.uri.fragment ?? "")
    ) {
      return false;
    }
    const candidatePath = normalizeUriPath(candidate.path);
    const targetPath = normalizeUriPath(this.uri.path);
    const candidateAuthority = candidate.authority ?? "";
    const targetAuthority = this.uri.authority ?? "";
    const isWindowsFile =
      scheme === "file" &&
      (process.platform === "win32" ||
        /^\/[A-Za-z]:\//.test(targetPath) ||
        targetAuthority.length > 0);
    const authorityMatches = isWindowsFile
      ? candidateAuthority.toLowerCase() === targetAuthority.toLowerCase()
      : candidateAuthority === targetAuthority;
    if (!authorityMatches) {
      return false;
    }
    if (candidatePath === targetPath) {
      return true;
    }
    return isWindowsFile && candidatePath.toLowerCase() === targetPath.toLowerCase();
  }

  private schedule(kind: DocumentChangeKind): void {
    if (this.disposed) {
      return;
    }
    if (this.debounce) {
      clearTimeout(this.debounce);
    }
    this.debounce = setTimeout(() => {
      this.debounce = undefined;
      if (!this.disposed) {
        this.changeEmitter.fire(kind);
      }
    }, 120);
  }
}
