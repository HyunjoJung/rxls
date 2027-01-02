//! Stateful local MCP tools and filesystem policy.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use rxls::{
    export_csv, export_html, export_markdown, Cell, CellErrorType, CsvOptions, EditCapability,
    EditReadOnlyReason, Sheet, SheetType, SheetVisible, Spreadsheet,
};
use schemars::JsonSchema;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::a1::{format_cell, parse_cell, CellAddress, CellRange};
use crate::model::{
    CellDifference, CellEdit, CellResult, CloseSessionResult, CompareWorkbooksParams,
    CompareWorkbooksResult, ComparedCell, ExportFormat, ExportSheetParams, ExportSheetResult,
    InputValue, InspectWorkbookResult, ListSessionsResult, OpenWorkbookParams, OpenWorkbookResult,
    ParseProvenanceResult, ReadRangeParams, ReadRangeResult, SaveCopyParams, SaveCopyResult,
    SessionParams, SessionSummary, SetCellsParams, SetCellsResult, SheetSummary, TypedCell,
};
use crate::{
    MAX_BATCH_EDITS, MAX_COMPARE_DETAIL_BYTES, MAX_COMPARE_DIFFERENCES, MAX_OUTPUT_BYTES,
    MAX_SESSIONS, MAX_SESSION_BYTES, MAX_WORKBOOK_BYTES,
};

static SAVE_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_CONCURRENT_HEAVY_OPS: usize = 2;
const MAX_SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AllowedRoot {
    canonical: PathBuf,
    raw: PathBuf,
}

/// Canonical filesystem roots and relative-path base used by the MCP server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    roots: Vec<PathBuf>,
    allowed_roots: Vec<AllowedRoot>,
    base_dir: PathBuf,
}

impl ServerConfig {
    /// Canonicalize and validate one or more allowed directory roots.
    ///
    /// Relative workbook paths are resolved from the process current directory,
    /// then checked against these roots. Existing paths are canonicalized before
    /// the check so a symlink cannot escape the configured boundary.
    pub fn new(roots: Vec<PathBuf>) -> Result<Self, String> {
        if roots.is_empty() {
            return Err(error(
                "RXLS_MCP_INVALID_ROOT",
                "at least one allowed root is required",
            ));
        }
        let raw_cwd = std::env::current_dir().map_err(|_| {
            error(
                "RXLS_MCP_CURRENT_DIR_FAILED",
                "could not read the process current directory",
            )
        })?;
        let base_dir = fs::canonicalize(&raw_cwd).map_err(|_| {
            error(
                "RXLS_MCP_CURRENT_DIR_FAILED",
                "could not canonicalize the process current directory",
            )
        })?;

        let mut canonical_roots = Vec::with_capacity(roots.len());
        let mut allowed_roots = Vec::with_capacity(roots.len());
        for root in roots {
            let raw_abs = if root.is_absolute() {
                lexical_normalize(&root)
            } else {
                lexical_normalize(&raw_cwd.join(&root))
            };
            let canonical = fs::canonicalize(&root).map_err(|_| {
                error(
                    "RXLS_MCP_INVALID_ROOT",
                    format!("root does not exist: {}", root.display()),
                )
            })?;
            if !canonical.is_dir() {
                return Err(error(
                    "RXLS_MCP_INVALID_ROOT",
                    format!("root is not a directory: {}", canonical.display()),
                ));
            }
            if !canonical_roots.contains(&canonical) {
                canonical_roots.push(canonical.clone());
            }
            let entry = AllowedRoot {
                canonical,
                raw: raw_abs,
            };
            if !allowed_roots.contains(&entry) {
                allowed_roots.push(entry);
            }
        }
        canonical_roots.sort();
        // Order deepest roots first so rebasing selects the narrowest matching root.
        allowed_roots.sort_by(|left, right| {
            right
                .canonical
                .components()
                .count()
                .cmp(&left.canonical.components().count())
                .then_with(|| left.canonical.cmp(&right.canonical))
                .then_with(|| left.raw.cmp(&right.raw))
        });
        Ok(Self {
            roots: canonical_roots,
            allowed_roots,
            base_dir,
        })
    }

    /// Canonical allowed roots in deterministic order.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
}

/// Stateful tools-only MCP server for reading and preserving spreadsheet files.
#[derive(Debug, Clone)]
pub struct RxlsMcpServer {
    config: Arc<ServerConfig>,
    state: Arc<Mutex<ServerState>>,
    heavy_ops: Arc<Semaphore>,
}

#[derive(Debug, Default)]
struct ServerState {
    sessions: BTreeMap<String, Session>,
    retained_bytes: usize,
    pending_opens: usize,
    pending_bytes: usize,
    next_session: u64,
}

#[derive(Debug)]
struct Session {
    id: String,
    path: PathBuf,
    format: WorkbookFormat,
    spreadsheet: Spreadsheet,
    source_sha256: String,
    current_sha256: String,
    current_bytes: usize,
    edited_parts: BTreeSet<String>,
    revision: u64,
}

struct OpenAdmissionGuard {
    state: Arc<Mutex<ServerState>>,
    reserved_bytes: usize,
    committed: bool,
}

impl OpenAdmissionGuard {
    fn acquire(state: &Arc<Mutex<ServerState>>) -> Result<Self, String> {
        let mut guard = state.lock().map_err(|_| {
            error(
                "RXLS_MCP_STATE_POISONED",
                "server state is unavailable after an internal panic",
            )
        })?;
        if guard.sessions.len().saturating_add(guard.pending_opens) >= MAX_SESSIONS {
            return Err(error(
                "RXLS_MCP_SESSION_LIMIT",
                format!("at most {MAX_SESSIONS} workbook sessions may be open"),
            ));
        }
        guard.pending_opens = guard.pending_opens.saturating_add(1);
        Ok(Self {
            state: Arc::clone(state),
            reserved_bytes: 0,
            committed: false,
        })
    }

    fn reserve_bytes(&mut self, bytes: usize) -> Result<(), String> {
        let mut guard = self.state.lock().map_err(|_| {
            error(
                "RXLS_MCP_STATE_POISONED",
                "server state is unavailable after an internal panic",
            )
        })?;
        let projected = guard
            .retained_bytes
            .saturating_add(guard.pending_bytes)
            .saturating_add(bytes);
        if projected > MAX_SESSION_BYTES {
            return Err(error(
                "RXLS_MCP_MEMORY_LIMIT",
                format!("open sessions may retain at most {MAX_SESSION_BYTES} source bytes"),
            ));
        }
        guard.pending_bytes = guard.pending_bytes.saturating_add(bytes);
        self.reserved_bytes = self.reserved_bytes.saturating_add(bytes);
        Ok(())
    }

    fn commit(
        &mut self,
        path: PathBuf,
        format: WorkbookFormat,
        spreadsheet: Spreadsheet,
        source_sha256: String,
        current_bytes: usize,
        sheets: Vec<SheetSummary>,
    ) -> Result<Json<OpenWorkbookResult>, String> {
        let mut guard = self.state.lock().map_err(|_| {
            error(
                "RXLS_MCP_STATE_POISONED",
                "server state is unavailable after an internal panic",
            )
        })?;
        if guard.sessions.len() >= MAX_SESSIONS {
            return Err(error(
                "RXLS_MCP_SESSION_LIMIT",
                format!("at most {MAX_SESSIONS} workbook sessions may be open"),
            ));
        }
        let other_pending = guard.pending_bytes.saturating_sub(self.reserved_bytes);
        if guard
            .retained_bytes
            .saturating_add(other_pending)
            .saturating_add(current_bytes)
            > MAX_SESSION_BYTES
        {
            return Err(error(
                "RXLS_MCP_MEMORY_LIMIT",
                format!("open sessions may retain at most {MAX_SESSION_BYTES} source bytes"),
            ));
        }

        let id = format!("wb-{:08}", guard.next_session);
        let session = Session {
            id: id.clone(),
            path,
            format,
            spreadsheet,
            source_sha256: source_sha256.clone(),
            current_sha256: source_sha256,
            current_bytes,
            edited_parts: BTreeSet::new(),
            revision: 0,
        };
        let result = OpenWorkbookResult {
            session: session.summary(),
            sheets,
        };
        let checked = checked_json(result)?;
        guard.next_session = guard.next_session.saturating_add(1);
        guard.pending_opens = guard.pending_opens.saturating_sub(1);
        guard.pending_bytes = guard.pending_bytes.saturating_sub(self.reserved_bytes);
        self.reserved_bytes = 0;
        self.committed = true;
        guard.retained_bytes = guard.retained_bytes.saturating_add(current_bytes);
        guard.sessions.insert(id, session);
        Ok(checked)
    }
}

impl Drop for OpenAdmissionGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.pending_opens = guard.pending_opens.saturating_sub(1);
            guard.pending_bytes = guard.pending_bytes.saturating_sub(self.reserved_bytes);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkbookFormat {
    Xls,
    Xlsx,
    Xlsm,
    Xlsb,
    Ods,
}

impl WorkbookFormat {
    fn from_path(path: &Path) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "xls" => Ok(Self::Xls),
            "xlsx" => Ok(Self::Xlsx),
            "xlsm" => Ok(Self::Xlsm),
            "xlsb" => Ok(Self::Xlsb),
            "ods" => Ok(Self::Ods),
            _ => Err(error(
                "RXLS_MCP_UNSUPPORTED_FORMAT",
                "supported extensions are .xls, .xlsx, .xlsm, .xlsb, and .ods",
            )),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Xls => "xls",
            Self::Xlsx => "xlsx",
            Self::Xlsm => "xlsm",
            Self::Xlsb => "xlsb",
            Self::Ods => "ods",
        }
    }

    const fn is_editable_ooxml(self) -> bool {
        matches!(self, Self::Xlsx | Self::Xlsm)
    }
}

impl RxlsMcpServer {
    /// Create an empty MCP server with validated filesystem policy.
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config: Arc::new(config),
            state: Arc::new(Mutex::new(ServerState {
                next_session: 1,
                ..ServerState::default()
            })),
            heavy_ops: Arc::new(Semaphore::new(MAX_CONCURRENT_HEAVY_OPS)),
        }
    }

    fn state(&self) -> Result<MutexGuard<'_, ServerState>, String> {
        self.state.lock().map_err(|_| {
            error(
                "RXLS_MCP_STATE_POISONED",
                "server state is unavailable after an internal panic",
            )
        })
    }

    fn resolve_existing(&self, input: &str) -> Result<PathBuf, String> {
        let requested = self.resolve_input(input)?;
        // Inspect symlinks and Windows junctions iteratively BEFORE calling
        // fs::canonicalize so an internal link pointing to a UNC/device target
        // or outside-root location is rejected before the OS can follow it.
        let preflighted = self.preflight_symlinks(&requested)?;
        match fs::canonicalize(&preflighted) {
            Ok(canonical) => {
                // Enforce root containment before probing file type so outside-root
                // paths never leak existence or directory-vs-file distinctions.
                self.ensure_allowed(&canonical)?;
                let metadata = fs::symlink_metadata(&canonical)
                    .map_err(|_| error("RXLS_MCP_PATH_NOT_FOUND", "path does not exist"))?;
                if !metadata.file_type().is_file() {
                    return Err(error("RXLS_MCP_NOT_A_FILE", "path is not a regular file"));
                }
                Ok(canonical)
            }
            Err(_) => {
                // Re-check symlinks in case a concurrent swap introduced an
                // escaping symlink between preflight and canonicalize.
                let _ = self.preflight_symlinks(&requested)?;
                Err(error("RXLS_MCP_PATH_NOT_FOUND", "path does not exist"))
            }
        }
    }

    fn resolve_new(&self, input: &str) -> Result<PathBuf, String> {
        let requested = self.resolve_input(input)?;
        if !self.is_lexically_allowed(&requested) {
            return Err(outside_root_error());
        }
        let file_name = requested.file_name().ok_or_else(|| {
            error(
                "RXLS_MCP_INVALID_DESTINATION",
                "destination must include a file name",
            )
        })?;
        validate_normal_component(file_name)?;
        let parent = requested.parent().ok_or_else(|| {
            error(
                "RXLS_MCP_INVALID_DESTINATION",
                "destination must include a parent directory",
            )
        })?;
        // Walk parent symlinks/junctions before fs::canonicalize(parent) so a
        // link inside the root pointing to a UNC/device or outside-root target
        // is rejected without dereferencing it.
        let preflighted_parent = self.preflight_symlinks(parent)?;
        let canonical_parent = match fs::canonicalize(&preflighted_parent) {
            Ok(canonical) => canonical,
            Err(_) => {
                let _ = self.preflight_symlinks(parent)?;
                return Err(error(
                    "RXLS_MCP_INVALID_DESTINATION",
                    "destination parent does not exist",
                ));
            }
        };
        // Check root containment before checking parent directory type or
        // destination existence so outside-root paths never act as an oracle.
        self.ensure_allowed(&canonical_parent)?;
        if !canonical_parent.is_dir() {
            return Err(error(
                "RXLS_MCP_INVALID_DESTINATION",
                "destination parent is not a directory",
            ));
        }
        let destination = canonical_parent.join(file_name);
        self.ensure_allowed(&destination)?;
        if destination.symlink_metadata().is_ok() {
            return Err(error(
                "RXLS_MCP_DESTINATION_EXISTS",
                format!("destination already exists: {}", destination.display()),
            ));
        }
        Ok(destination)
    }

    fn resolve_input(&self, input: &str) -> Result<PathBuf, String> {
        if input.is_empty() || input.contains('\0') {
            return Err(error(
                "RXLS_MCP_INVALID_PATH",
                "path must be a non-empty string without NUL bytes",
            ));
        }
        let path = Path::new(input);
        self.validate_path_components(path)?;
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.config.base_dir.join(path)
        };
        Ok(lexical_normalize(&joined))
    }

    fn validate_path_components(&self, path: &Path) -> Result<(), String> {
        let mut prefix_kind: Option<Prefix<'_>> = None;
        let mut has_root_dir = false;
        let mut has_dot_segment = false;
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => prefix_kind = Some(prefix.kind()),
                Component::RootDir => has_root_dir = true,
                Component::CurDir | Component::ParentDir => has_dot_segment = true,
                Component::Normal(segment) => validate_normal_component(segment)?,
            }
        }
        match prefix_kind {
            Some(Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) => {
                let requested_unc = normalize_unc_key(server, share);
                let allowed = self
                    .config
                    .roots
                    .iter()
                    .any(|root| extract_unc_key(root).as_ref() == Some(&requested_unc));
                if !allowed {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "UNC paths are rejected unless an allowed root shares the same UNC prefix",
                    ));
                }
                if matches!(prefix_kind, Some(Prefix::VerbatimUNC(_, _))) && has_dot_segment {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "verbatim UNC paths must not contain dot segments",
                    ));
                }
            }
            Some(Prefix::DeviceNS(_)) => {
                return Err(error(
                    "RXLS_MCP_INVALID_PATH",
                    "device namespace paths are not permitted",
                ));
            }
            Some(Prefix::Verbatim(_)) => {
                return Err(error(
                    "RXLS_MCP_INVALID_PATH",
                    "raw verbatim paths are not permitted",
                ));
            }
            Some(Prefix::Disk(_)) => {
                if !has_root_dir {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "drive-relative paths are not permitted",
                    ));
                }
            }
            Some(Prefix::VerbatimDisk(_)) => {
                if !has_root_dir {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "drive-relative paths are not permitted",
                    ));
                }
                if has_dot_segment {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "verbatim paths must not contain dot segments",
                    ));
                }
            }
            None =>
            {
                #[cfg(windows)]
                if has_root_dir || path.has_root() {
                    return Err(error(
                        "RXLS_MCP_INVALID_PATH",
                        "root-relative paths without a drive prefix are not permitted",
                    ));
                }
            }
        }
        Ok(())
    }

    fn rebase_to_canonical_root(&self, normalized: &Path) -> Option<(PathBuf, VecDeque<OsString>)> {
        let candidate_segments = normal_segments(normalized);
        for entry in &self.config.allowed_roots {
            if path_starts_with_lexical(normalized, &entry.canonical) {
                let root_len = normal_segments(&entry.canonical).len();
                let tail = candidate_segments[root_len..]
                    .iter()
                    .map(|segment| segment.to_os_string())
                    .collect();
                return Some((entry.canonical.clone(), tail));
            }
            if path_starts_with_lexical(normalized, &entry.raw) {
                let root_len = normal_segments(&entry.raw).len();
                let tail = candidate_segments[root_len..]
                    .iter()
                    .map(|segment| segment.to_os_string())
                    .collect();
                return Some((entry.canonical.clone(), tail));
            }
        }
        None
    }

    fn is_lexically_allowed(&self, normalized: &Path) -> bool {
        self.rebase_to_canonical_root(normalized).is_some()
    }

    fn ensure_allowed(&self, canonical: &Path) -> Result<(), String> {
        if self
            .config
            .roots
            .iter()
            .any(|root| path_starts_with_canonical(canonical, root))
        {
            Ok(())
        } else {
            Err(outside_root_error())
        }
    }

    fn preflight_symlinks(&self, requested: &Path) -> Result<PathBuf, String> {
        self.preflight_symlinks_with(requested, read_filesystem_link)
    }

    fn preflight_symlinks_with<F>(
        &self,
        requested: &Path,
        mut probe_link: F,
    ) -> Result<PathBuf, String>
    where
        F: FnMut(&Path) -> LinkProbe,
    {
        let Some((mut cursor, mut pending)) = self.rebase_to_canonical_root(requested) else {
            return Err(outside_root_error());
        };
        let mut symlink_hops = 0usize;
        while let Some(segment) = pending.pop_front() {
            cursor.push(&segment);
            if !self.is_lexically_allowed(&cursor) {
                return Err(outside_root_error());
            }
            match probe_link(&cursor) {
                LinkProbe::NotLink => {}
                LinkProbe::Missing => {
                    while let Some(rest) = pending.pop_front() {
                        cursor.push(rest);
                    }
                    return Ok(cursor);
                }
                LinkProbe::Unreadable => {
                    return Err(outside_root_error());
                }
                LinkProbe::Link(target) => {
                    symlink_hops = symlink_hops.saturating_add(1);
                    if symlink_hops > MAX_SYMLINK_HOPS {
                        return Err(outside_root_error());
                    }
                    // Reject UNC/device/verbatim/drive-relative/DOS-reserved targets
                    // before any OS call can dereference them.
                    self.validate_path_components(&target)?;
                    let resolved_target = if target.is_absolute() {
                        lexical_normalize(&target)
                    } else {
                        lexical_normalize(&cursor.parent().unwrap_or(Path::new(".")).join(&target))
                    };
                    let Some((new_base, new_tail)) =
                        self.rebase_to_canonical_root(&resolved_target)
                    else {
                        return Err(outside_root_error());
                    };
                    cursor = new_base;
                    for item in new_tail.into_iter().rev() {
                        pending.push_front(item);
                    }
                }
            }
        }
        Ok(cursor)
    }

    fn read_bounded_file(&self, canonical: &Path) -> Result<Vec<u8>, String> {
        let pre_meta = fs::symlink_metadata(canonical).map_err(|_| {
            error(
                "RXLS_MCP_READ_FAILED",
                format!("could not inspect workbook: {}", canonical.display()),
            )
        })?;
        if pre_meta.file_type().is_symlink() || !pre_meta.file_type().is_file() {
            return Err(error(
                "RXLS_MCP_NOT_A_FILE",
                "workbook path must be a regular file",
            ));
        }
        let _ = self.preflight_symlinks(canonical)?;
        let re_canonical = fs::canonicalize(canonical).map_err(|_| {
            error(
                "RXLS_MCP_READ_FAILED",
                "could not verify workbook path before opening",
            )
        })?;
        self.ensure_allowed(&re_canonical)?;
        if !paths_equal_platform(&re_canonical, canonical) {
            return Err(error(
                "RXLS_MCP_READ_FAILED",
                "workbook path changed before opening",
            ));
        }

        let file = File::open(canonical).map_err(|_| {
            error(
                "RXLS_MCP_READ_FAILED",
                format!("could not open workbook: {}", canonical.display()),
            )
        })?;
        let handle_meta = file
            .metadata()
            .map_err(|_| error("RXLS_MCP_READ_FAILED", "could not inspect workbook size"))?;
        if !handle_meta.is_file() {
            return Err(error(
                "RXLS_MCP_NOT_A_FILE",
                "opened workbook handle is not a regular file",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if handle_meta.dev() != pre_meta.dev() || handle_meta.ino() != pre_meta.ino() {
                return Err(error(
                    "RXLS_MCP_READ_FAILED",
                    "workbook changed concurrently during open",
                ));
            }
            let post_canonical = fs::canonicalize(canonical).map_err(|_| {
                error(
                    "RXLS_MCP_READ_FAILED",
                    "could not verify workbook path after opening",
                )
            })?;
            self.ensure_allowed(&post_canonical)?;
            let post_meta = fs::symlink_metadata(&post_canonical).map_err(|_| {
                error(
                    "RXLS_MCP_READ_FAILED",
                    "could not inspect workbook after opening",
                )
            })?;
            if post_meta.dev() != handle_meta.dev() || post_meta.ino() != handle_meta.ino() {
                return Err(error(
                    "RXLS_MCP_READ_FAILED",
                    "workbook changed concurrently during open",
                ));
            }
        }
        #[cfg(windows)]
        {
            let _ = self.preflight_symlinks(canonical)?;
            let post_canonical = fs::canonicalize(canonical).map_err(|_| {
                error(
                    "RXLS_MCP_READ_FAILED",
                    "could not verify workbook path after opening",
                )
            })?;
            self.ensure_allowed(&post_canonical)?;
            if !paths_equal_platform(&post_canonical, canonical) {
                return Err(error(
                    "RXLS_MCP_READ_FAILED",
                    "workbook path changed concurrently during open",
                ));
            }
        }
        if handle_meta.len() > MAX_WORKBOOK_BYTES as u64 {
            return Err(error(
                "RXLS_MCP_FILE_TOO_LARGE",
                format!("workbook exceeds the {MAX_WORKBOOK_BYTES}-byte limit"),
            ));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(handle_meta.len()).unwrap_or_default());
        file.take((MAX_WORKBOOK_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| error("RXLS_MCP_READ_FAILED", "could not read workbook bytes"))?;
        enforce_workbook_size(bytes.len())?;
        Ok(bytes)
    }

    fn revalidate_destination_parent(&self, destination: &Path) -> Result<(), String> {
        let parent = destination.parent().ok_or_else(|| {
            error(
                "RXLS_MCP_INVALID_DESTINATION",
                "destination must include a parent directory",
            )
        })?;
        let parent_meta = fs::symlink_metadata(parent).map_err(|_| {
            error(
                "RXLS_MCP_SAVE_FAILED",
                "destination parent is no longer accessible",
            )
        })?;
        if parent_meta.file_type().is_symlink() || !parent_meta.file_type().is_dir() {
            return Err(outside_root_error());
        }
        let _ = self.preflight_symlinks(parent)?;
        let re_parent = fs::canonicalize(parent).map_err(|_| {
            error(
                "RXLS_MCP_SAVE_FAILED",
                "destination parent could not be verified",
            )
        })?;
        self.ensure_allowed(&re_parent)?;
        if !paths_equal_platform(&re_parent, parent) {
            return Err(outside_root_error());
        }
        if destination.symlink_metadata().is_ok() {
            return Err(error(
                "RXLS_MCP_DESTINATION_EXISTS",
                format!("destination already exists: {}", destination.display()),
            ));
        }
        Ok(())
    }
}

#[tool_router]
impl RxlsMcpServer {
    /// Open one local workbook and return an opaque session ID.
    #[tool(
        description = "Open a local XLS, XLSX, XLSM, XLSB, or ODS workbook below an allowed root",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn workbook_open(
        &self,
        Parameters(params): Parameters<OpenWorkbookParams>,
    ) -> Result<Json<OpenWorkbookResult>, String> {
        // Validate path syntax and lexical root containment before acquiring
        // admission slots or issuing any filesystem syscalls.
        let requested = self.resolve_input(&params.path)?;
        if !self.is_lexically_allowed(&requested) {
            return Err(outside_root_error());
        }
        // Reserve a session slot before reading or parsing so pipelined requests
        // cannot bypass MAX_SESSIONS.
        let mut admission = OpenAdmissionGuard::acquire(&self.state)?;
        let permit = Arc::clone(&self.heavy_ops)
            .acquire_owned()
            .await
            .map_err(|_| {
                error(
                    "RXLS_MCP_INTERNAL",
                    "server concurrency limiter is unavailable",
                )
            })?;
        let server = self.clone();
        let path_input = params.path;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let path = server.resolve_existing(&path_input)?;
            let format = WorkbookFormat::from_path(&path)?;
            let bytes = server.read_bounded_file(&path)?;
            admission.reserve_bytes(bytes.len())?;
            let spreadsheet = Spreadsheet::open(&bytes).map_err(|source| {
                error(
                    "RXLS_MCP_OPEN_FAILED",
                    format!("rxls could not parse the workbook: {source}"),
                )
            })?;
            validate_detected_format(
                format,
                spreadsheet.edit_capability(),
                spreadsheet.workbook(),
                &bytes,
            )?;
            let source_sha256 = sha256(&bytes);
            let sheets = sheet_summaries(spreadsheet.workbook());
            admission.commit(
                path,
                format,
                spreadsheet,
                source_sha256,
                bytes.len(),
                sheets,
            )
        })
        .await
        .map_err(|_| error("RXLS_MCP_INTERNAL", "workbook open task failed"))?
    }

    /// List active local workbook sessions without returning workbook contents.
    #[tool(
        description = "List active rxls workbook sessions and their bounded memory use",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn workbook_list_sessions(&self) -> Result<Json<ListSessionsResult>, String> {
        let state = self.state()?;
        checked_json(ListSessionsResult {
            sessions: state.sessions.values().map(Session::summary).collect(),
            retained_bytes: state.retained_bytes,
            max_sessions: MAX_SESSIONS,
            max_retained_bytes: MAX_SESSION_BYTES,
        })
    }

    /// Inspect workbook structure, parse provenance, and edit capability.
    #[tool(
        description = "Inspect workbook metadata, sheets, parse provenance, and preservation edit status",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn workbook_inspect(
        &self,
        Parameters(params): Parameters<SessionParams>,
    ) -> Result<Json<InspectWorkbookResult>, String> {
        let state = self.state()?;
        let session = find_session(&state, &params.session_id)?;
        let workbook = session.spreadsheet.workbook();
        let provenance = workbook.parse_provenance();
        checked_json(InspectWorkbookResult {
            session: session.summary(),
            date_1904: workbook.date1904,
            text_truncated: workbook.text_truncated,
            active_sheet: workbook.active_sheet_name().map(str::to_string),
            defined_name_count: workbook.defined_names.len() + workbook.local_defined_names.len(),
            sheets: sheet_summaries(workbook),
            edited_parts: session.edited_parts.iter().cloned().collect(),
            provenance: ParseProvenanceResult {
                container: provenance.container.code().to_string(),
                recovered: provenance.is_recovered(),
                recovery_codes: provenance
                    .recoveries()
                    .iter()
                    .map(|code| code.code().to_string())
                    .collect(),
                recoveries_truncated: provenance.recoveries_truncated(),
                partial: provenance.partial,
            },
        })
    }

    /// Read a bounded A1 range with typed and display values.
    #[tool(
        description = "Read at most 10,000 cells from an inclusive A1 worksheet range",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn workbook_read_range(
        &self,
        Parameters(params): Parameters<ReadRangeParams>,
    ) -> Result<Json<ReadRangeResult>, String> {
        let range = CellRange::parse(&params.range)?;
        let skip_empty = params.skip_empty.unwrap_or(false);
        let state = self.state()?;
        let session = find_session(&state, &params.session_id)?;
        let sheet = find_worksheet(session.spreadsheet.workbook(), &params.sheet)?;
        let row_capacity = if skip_empty {
            0
        } else {
            usize::try_from(range.end.row - range.start.row + 1).unwrap_or_default()
        };
        let mut rows = Vec::with_capacity(row_capacity);
        let mut returned_cells = 0usize;
        for row in range.start.row..=range.end.row {
            let col_capacity = if skip_empty {
                0
            } else {
                usize::from(range.end.col - range.start.col + 1)
            };
            let mut cells = Vec::with_capacity(col_capacity);
            for col in range.start.col..=range.end.col {
                let value = sheet.cell(row, col).map(typed_cell);
                let display = sheet.formatted(row, col).map(str::to_string);
                if skip_empty && value.is_none() && display.is_none() {
                    continue;
                }
                let address = CellAddress { row, col };
                cells.push(CellResult {
                    address: format_cell(address),
                    row: row + 1,
                    column: col + 1,
                    value,
                    display,
                });
            }
            if !skip_empty || !cells.is_empty() {
                returned_cells = returned_cells.saturating_add(cells.len());
                rows.push(cells);
            }
        }
        checked_json(ReadRangeResult {
            session_id: session.id.clone(),
            sheet: sheet.name.clone(),
            range: params.range,
            cell_count: if skip_empty {
                returned_cells
            } else {
                range.cell_count()
            },
            rows,
        })
    }

    /// Compare a bounded A1 range across two open workbook sessions.
    #[tool(
        description = "Compare typed and displayed values for at most 10,000 matching worksheet cells",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn workbook_compare(
        &self,
        Parameters(params): Parameters<CompareWorkbooksParams>,
    ) -> Result<Json<CompareWorkbooksResult>, String> {
        let range = CellRange::parse(&params.range)?;
        let state = self.state()?;
        let left_session = find_session(&state, &params.left_session_id)?;
        let right_session = find_session(&state, &params.right_session_id)?;
        let left_sheet = find_worksheet(left_session.spreadsheet.workbook(), &params.left_sheet)?;
        let right_sheet =
            find_worksheet(right_session.spreadsheet.workbook(), &params.right_sheet)?;

        let mut difference_count = 0usize;
        let mut returned_detail_bytes = 0usize;
        let mut truncated_by_count = false;
        let mut truncated_by_size = false;
        let mut differences = Vec::new();
        for row in range.start.row..=range.end.row {
            for col in range.start.col..=range.end.col {
                if left_sheet.cell(row, col) == right_sheet.cell(row, col)
                    && left_sheet.formatted(row, col) == right_sheet.formatted(row, col)
                {
                    continue;
                }
                difference_count = difference_count.saturating_add(1);
                if truncated_by_size {
                    continue;
                }
                if differences.len() >= MAX_COMPARE_DIFFERENCES {
                    truncated_by_count = true;
                    continue;
                }
                let difference = CellDifference {
                    address: format_cell(CellAddress { row, col }),
                    row: row + 1,
                    column: col + 1,
                    left: compared_cell(left_sheet, row, col),
                    right: compared_cell(right_sheet, row, col),
                };
                let detail_bytes = serde_json::to_vec(&difference)
                    .map_err(|_| {
                        error(
                            "RXLS_MCP_SERIALIZE_FAILED",
                            "comparison detail could not be serialized",
                        )
                    })?
                    .len();
                if returned_detail_bytes.saturating_add(detail_bytes) > MAX_COMPARE_DETAIL_BYTES {
                    truncated_by_size = true;
                    continue;
                }
                returned_detail_bytes += detail_bytes;
                differences.push(difference);
            }
        }
        let returned_differences = differences.len();
        checked_json(CompareWorkbooksResult {
            left_session_id: left_session.id.clone(),
            left_sha256: left_session.current_sha256.clone(),
            left_sheet: left_sheet.name.clone(),
            right_session_id: right_session.id.clone(),
            right_sha256: right_session.current_sha256.clone(),
            right_sheet: right_sheet.name.clone(),
            range: params.range,
            compared_cells: range.cell_count(),
            identical: difference_count == 0,
            difference_count,
            returned_differences,
            max_returned_differences: MAX_COMPARE_DIFFERENCES,
            returned_detail_bytes,
            max_detail_bytes: MAX_COMPARE_DETAIL_BYTES,
            differences_truncated: returned_differences < difference_count,
            truncated_by_count,
            truncated_by_size,
            differences,
        })
    }

    /// Export one worksheet as bounded deterministic text.
    #[tool(
        description = "Export one worksheet as bounded CSV, Markdown, or HTML",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn workbook_export_sheet(
        &self,
        Parameters(params): Parameters<ExportSheetParams>,
    ) -> Result<Json<ExportSheetResult>, String> {
        let state = self.state()?;
        let session = find_session(&state, &params.session_id)?;
        let sheet = find_worksheet(session.spreadsheet.workbook(), &params.sheet)?;
        let export_limit = MAX_OUTPUT_BYTES / 2;
        let content = match params.format {
            ExportFormat::Csv => export_csv(
                sheet,
                CsvOptions {
                    max_output_bytes: export_limit,
                    ..CsvOptions::default()
                },
            )
            .map_err(|source| error("RXLS_MCP_EXPORT_FAILED", source))?,
            ExportFormat::Markdown => export_markdown(sheet, export_limit)
                .map_err(|source| error("RXLS_MCP_EXPORT_FAILED", source))?,
            ExportFormat::Html => export_html(sheet, export_limit)
                .map_err(|source| error("RXLS_MCP_EXPORT_FAILED", source))?,
        };
        checked_json(ExportSheetResult {
            session_id: session.id.clone(),
            sheet: sheet.name.clone(),
            format: params.format.as_str().to_string(),
            bytes: content.len(),
            content,
        })
    }

    /// Atomically apply a bounded batch of package-preserving XLSX/XLSM edits.
    #[tool(
        description = "Atomically set, clear, or write formulas to up to 100 XLSX/XLSM cells while preserving untouched package parts; optionally recalculate supported formula caches",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn workbook_set_cells(
        &self,
        Parameters(params): Parameters<SetCellsParams>,
    ) -> Result<Json<SetCellsResult>, String> {
        let parsed = validate_edits(&params.edits)?;
        let permit = Arc::clone(&self.heavy_ops)
            .acquire_owned()
            .await
            .map_err(|_| {
                error(
                    "RXLS_MCP_INTERNAL",
                    "server concurrency limiter is unavailable",
                )
            })?;
        let (session_id, expected_revision, mut candidate, existing_edited_parts, other_bytes) = {
            let state = self.state()?;
            let session = find_session(&state, &params.session_id)?;
            if !session.format.is_editable_ooxml()
                || session.spreadsheet.edit_capability() != &EditCapability::ReadWrite
            {
                return Err(error(
                    "RXLS_MCP_READ_ONLY",
                    "only losslessly retained XLSX/XLSM sessions can be edited",
                ));
            }
            let sheet = find_worksheet(session.spreadsheet.workbook(), &params.sheet)?;
            reject_merged_interior_edits(sheet, &parsed)?;
            (
                session.id.clone(),
                session.revision,
                session.spreadsheet.clone(),
                session.edited_parts.clone(),
                state.retained_bytes.saturating_sub(session.current_bytes),
            )
        };
        let server = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            for (edit, address) in params.edits.iter().zip(parsed) {
                apply_edit(&mut candidate, &params.sheet, edit, address)?;
            }
            let mut candidate_parts = candidate.edited_parts().to_vec();
            let mut bytes = candidate.save().map_err(|source| {
                error(
                    "RXLS_MCP_EDIT_FAILED",
                    format!("edited package could not be serialized: {source}"),
                )
            })?;
            enforce_workbook_size(bytes.len())?;
            if other_bytes.saturating_add(bytes.len()) > MAX_SESSION_BYTES {
                return Err(error(
                    "RXLS_MCP_MEMORY_LIMIT",
                    format!("open sessions may retain at most {MAX_SESSION_BYTES} current bytes"),
                ));
            }
            let mut reopened = Spreadsheet::open(&bytes).map_err(|source| {
                error(
                    "RXLS_MCP_EDIT_FAILED",
                    format!("edited package did not reopen cleanly: {source}"),
                )
            })?;
            if reopened.edit_capability() != &EditCapability::ReadWrite {
                return Err(error(
                    "RXLS_MCP_EDIT_FAILED",
                    "edited package lost preservation edit capability",
                ));
            }
            let mut recalculation = None;
            if params.recalculate {
                // candidate.workbook() still describes the pre-edit source. The
                // newly opened package is the only evaluation snapshot used here.
                let summary = crate::recalculation::apply(&mut reopened)?;
                if summary.computed_cells != summary.unchanged_cells {
                    candidate_parts.extend(reopened.edited_parts().iter().cloned());
                    bytes = reopened
                        .save()
                        .map_err(|source| error("RXLS_MCP_RECALC_SERIALIZE_FAILED", source))?;
                    enforce_workbook_size(bytes.len())?;
                    if other_bytes.saturating_add(bytes.len()) > MAX_SESSION_BYTES {
                        return Err(error(
                            "RXLS_MCP_MEMORY_LIMIT",
                            format!(
                                "open sessions may retain at most {MAX_SESSION_BYTES} current bytes"
                            ),
                        ));
                    }
                    reopened = Spreadsheet::open(&bytes)
                        .map_err(|source| error("RXLS_MCP_RECALC_REOPEN_FAILED", source))?;
                    if reopened.edit_capability() != &EditCapability::ReadWrite {
                        return Err(error(
                            "RXLS_MCP_RECALC_REOPEN_FAILED",
                            "recalculated package lost preservation edit capability",
                        ));
                    }
                }
                recalculation = Some(summary);
            }
            let mut edited_parts = existing_edited_parts;
            edited_parts.extend(candidate_parts);
            let current_sha256 = sha256(&bytes);
            let checked = checked_json(SetCellsResult {
                session_id: session_id.clone(),
                applied_edits: params.edits.len(),
                current_bytes: bytes.len(),
                current_sha256: current_sha256.clone(),
                edited_parts: edited_parts.iter().cloned().collect(),
                recalculation,
            })?;

            let mut state = server.state()?;
            let live_other_bytes = {
                let session = find_session(&state, &session_id)?;
                if session.revision != expected_revision {
                    return Err(error(
                        "RXLS_MCP_EDIT_CONFLICT",
                        "session was modified concurrently during edit; retry with current state",
                    ));
                }
                state.retained_bytes.saturating_sub(session.current_bytes)
            };
            if live_other_bytes
                .saturating_add(state.pending_bytes)
                .saturating_add(bytes.len())
                > MAX_SESSION_BYTES
            {
                return Err(error(
                    "RXLS_MCP_MEMORY_LIMIT",
                    format!("open sessions may retain at most {MAX_SESSION_BYTES} current bytes"),
                ));
            }
            let session = find_session_mut(&mut state, &session_id)?;
            session.edited_parts = edited_parts;
            session.spreadsheet = reopened;
            session.current_bytes = bytes.len();
            session.current_sha256 = current_sha256;
            session.revision = session.revision.saturating_add(1);
            state.retained_bytes = live_other_bytes.saturating_add(bytes.len());
            Ok(checked)
        })
        .await
        .map_err(|_| error("RXLS_MCP_INTERNAL", "workbook edit task failed"))?
    }

    /// Save current retained package bytes to a new path without overwriting.
    #[tool(
        description = "Save an edited XLSX/XLSM session to a new same-format path without overwriting any file",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn workbook_save_copy(
        &self,
        Parameters(params): Parameters<SaveCopyParams>,
    ) -> Result<Json<SaveCopyResult>, String> {
        // Validate path syntax and lexical containment before acquiring permits.
        let requested = self.resolve_input(&params.path)?;
        if !self.is_lexically_allowed(&requested) {
            return Err(outside_root_error());
        }
        let permit = Arc::clone(&self.heavy_ops)
            .acquire_owned()
            .await
            .map_err(|_| {
                error(
                    "RXLS_MCP_INTERNAL",
                    "server concurrency limiter is unavailable",
                )
            })?;
        let server = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let destination = server.resolve_new(&params.path)?;
            let destination_format = WorkbookFormat::from_path(&destination)?;
            let (id, source_format, spreadsheet, edited_parts) = {
                let state = server.state()?;
                let session = find_session(&state, &params.session_id)?;
                if !session.format.is_editable_ooxml()
                    || session.spreadsheet.edit_capability() != &EditCapability::ReadWrite
                {
                    return Err(error(
                        "RXLS_MCP_READ_ONLY",
                        "only losslessly retained XLSX/XLSM sessions can be saved",
                    ));
                }
                (
                    session.id.clone(),
                    session.format,
                    session.spreadsheet.clone(),
                    session.edited_parts.iter().cloned().collect::<Vec<_>>(),
                )
            };
            if destination_format != source_format {
                return Err(error(
                    "RXLS_MCP_FORMAT_MISMATCH",
                    format!(
                        "save-copy extension must remain .{}",
                        source_format.as_str()
                    ),
                ));
            }
            let bytes = spreadsheet.save().map_err(|source| {
                error(
                    "RXLS_MCP_SAVE_FAILED",
                    format!("retained package could not be serialized: {source}"),
                )
            })?;
            let checked = checked_json(SaveCopyResult {
                session_id: id,
                path: destination.to_string_lossy().into_owned(),
                bytes: bytes.len(),
                sha256: sha256(&bytes),
                edited_parts,
            })?;
            server.revalidate_destination_parent(&destination)?;
            publish_new_file(&destination, &bytes)?;
            Ok(checked)
        })
        .await
        .map_err(|_| error("RXLS_MCP_INTERNAL", "workbook save task failed"))?
    }

    /// Close a workbook session and release its retained bytes.
    #[tool(
        description = "Close an rxls workbook session and release its retained memory",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    fn workbook_close(
        &self,
        Parameters(params): Parameters<SessionParams>,
    ) -> Result<Json<CloseSessionResult>, String> {
        let mut state = self.state()?;
        let session = state.sessions.remove(&params.session_id).ok_or_else(|| {
            error(
                "RXLS_MCP_SESSION_NOT_FOUND",
                format!("unknown session: {}", params.session_id),
            )
        })?;
        state.retained_bytes = state.retained_bytes.saturating_sub(session.current_bytes);
        checked_json(CloseSessionResult {
            session_id: session.id,
            released_bytes: session.current_bytes,
            remaining_sessions: state.sessions.len(),
        })
    }
}

#[tool_handler(
    instructions = "Open a workbook first. Use returned session IDs for bounded reads, comparisons, exports, preservation-aware XLSX/XLSM edits, save-copy, and close. All paths remain below server-configured roots."
)]
impl ServerHandler for RxlsMcpServer {}

impl Session {
    fn summary(&self) -> SessionSummary {
        SessionSummary {
            session_id: self.id.clone(),
            path: self.path.to_string_lossy().into_owned(),
            format: self.format.as_str().to_string(),
            edit_capability: capability_code(self.spreadsheet.edit_capability()).to_string(),
            current_bytes: self.current_bytes,
            source_sha256: self.source_sha256.clone(),
            current_sha256: self.current_sha256.clone(),
            sheet_count: self.spreadsheet.workbook().sheets.len(),
        }
    }
}

enum LinkProbe {
    NotLink,
    Missing,
    Unreadable,
    Link(PathBuf),
}

fn read_filesystem_link(path: &Path) -> LinkProbe {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return LinkProbe::Missing,
        Err(_) => return LinkProbe::NotLink,
    };
    if meta.file_type().is_symlink() {
        return match fs::read_link(path) {
            Ok(target) => LinkProbe::Link(target),
            Err(_) => LinkProbe::Unreadable,
        };
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return match fs::read_link(path) {
                Ok(target) => LinkProbe::Link(target),
                Err(err) if err.kind() == std::io::ErrorKind::InvalidInput => LinkProbe::NotLink,
                Err(_) => LinkProbe::Unreadable,
            };
        }
    }
    LinkProbe::NotLink
}

fn outside_root_error() -> String {
    error(
        "RXLS_MCP_PATH_OUTSIDE_ROOT",
        "path is outside every allowed root",
    )
}

fn validate_normal_component(segment: &OsStr) -> Result<(), String> {
    let Some(name) = segment.to_str() else {
        return Ok(());
    };
    #[cfg(windows)]
    if name.contains(':') {
        return Err(error(
            "RXLS_MCP_INVALID_PATH",
            "path components must not contain colons or alternate data streams",
        ));
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(error(
            "RXLS_MCP_INVALID_PATH",
            "path components must not end with spaces or dots",
        ));
    }
    let stem = name.split('.').next().unwrap_or(name);
    if stem.ends_with(' ') {
        return Err(error(
            "RXLS_MCP_INVALID_PATH",
            "file name stems must not end with spaces",
        ));
    }
    if is_dos_reserved_name(stem) {
        return Err(error(
            "RXLS_MCP_INVALID_PATH",
            "Windows DOS reserved device names are not permitted",
        ));
    }
    Ok(())
}

fn is_dos_reserved_name(stem: &str) -> bool {
    let trimmed = stem.trim_end_matches(' ');
    if trimmed.eq_ignore_ascii_case("CON")
        || trimmed.eq_ignore_ascii_case("PRN")
        || trimmed.eq_ignore_ascii_case("AUX")
        || trimmed.eq_ignore_ascii_case("NUL")
        || trimmed.eq_ignore_ascii_case("CONIN$")
        || trimmed.eq_ignore_ascii_case("CONOUT$")
    {
        return true;
    }
    let mut chars = trimmed.chars();
    let (Some(a), Some(b), Some(c), Some(d), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) else {
        return false;
    };
    let prefix_is_com = a.eq_ignore_ascii_case(&'c')
        && b.eq_ignore_ascii_case(&'o')
        && c.eq_ignore_ascii_case(&'m');
    let prefix_is_lpt = a.eq_ignore_ascii_case(&'l')
        && b.eq_ignore_ascii_case(&'p')
        && c.eq_ignore_ascii_case(&'t');
    (prefix_is_com || prefix_is_lpt)
        && matches!(d, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}')
}

fn normalize_unc_key(server: &OsStr, share: &OsStr) -> (String, String) {
    (
        server.to_string_lossy().to_ascii_lowercase(),
        share.to_string_lossy().to_ascii_lowercase(),
    )
}

fn extract_unc_key(path: &Path) -> Option<(String, String)> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some(normalize_unc_key(server, share))
            }
            _ => None,
        },
        _ => None,
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut prefix: Option<OsString> = None;
    let mut has_root = false;
    let mut normals: Vec<OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(value) => prefix = Some(value.as_os_str().to_os_string()),
            Component::RootDir => has_root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                normals.pop();
            }
            Component::Normal(segment) => normals.push(segment.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(prefix) = prefix {
        out.push(prefix);
    }
    if has_root {
        out.push(Component::RootDir.as_os_str());
    }
    for segment in normals {
        out.push(segment);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum NormalizedPrefix {
    None,
    Disk(u8),
    Unc(String, String),
    Other(OsString),
}

fn normalized_prefix(path: &Path) -> NormalizedPrefix {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                NormalizedPrefix::Disk(drive.to_ascii_uppercase())
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let (server, share) = normalize_unc_key(server, share);
                NormalizedPrefix::Unc(server, share)
            }
            _ => NormalizedPrefix::Other(prefix.as_os_str().to_os_string()),
        },
        _ => NormalizedPrefix::None,
    }
}

fn normal_segments(path: &Path) -> Vec<&OsStr> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment),
            _ => None,
        })
        .collect()
}

fn segment_eq_case_insensitive(left: &OsStr, right: &OsStr) -> bool {
    match (left.to_str(), right.to_str()) {
        (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
        _ => left == right,
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn path_starts_with_case_insensitive(candidate: &Path, root: &Path) -> bool {
    if normalized_prefix(candidate) != normalized_prefix(root) {
        return false;
    }
    if candidate.has_root() != root.has_root() {
        return false;
    }
    let root_segments = normal_segments(root);
    let candidate_segments = normal_segments(candidate);
    if candidate_segments.len() < root_segments.len() {
        return false;
    }
    root_segments
        .iter()
        .zip(candidate_segments.iter())
        .all(|(r, c)| segment_eq_case_insensitive(c, r))
}

#[cfg(any(target_os = "macos", test))]
fn path_starts_with_macos_case_check<F>(candidate: &Path, root: &Path, same_inode: F) -> bool
where
    F: FnOnce(&Path, &Path) -> bool,
{
    if candidate.starts_with(root) {
        return true;
    }
    if !path_starts_with_case_insensitive(candidate, root) {
        return false;
    }
    let root_count = root.components().count();
    let prefix: PathBuf = candidate.components().take(root_count).collect();
    same_inode(&prefix, root)
}

fn path_starts_with_lexical(candidate: &Path, root: &Path) -> bool {
    // Use the exact same inode-verified containment predicate on macOS for both
    // lexical preflight and canonical verification so case-sensitive APFS volumes
    // cannot exhibit an outside-root existence oracle on case-differing siblings.
    path_starts_with_canonical(candidate, root)
}

fn path_starts_with_canonical(candidate: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        path_starts_with_case_insensitive(candidate, root)
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        path_starts_with_macos_case_check(candidate, root, |prefix, allowed_root| {
            match (fs::metadata(prefix), fs::metadata(allowed_root)) {
                (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
                _ => false,
            }
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        candidate.starts_with(root)
    }
}

fn paths_equal_platform(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        normalized_prefix(left) == normalized_prefix(right)
            && left.has_root() == right.has_root()
            && {
                let left_segments = normal_segments(left);
                let right_segments = normal_segments(right);
                left_segments.len() == right_segments.len()
                    && left_segments
                        .iter()
                        .zip(right_segments.iter())
                        .all(|(a, b)| segment_eq_case_insensitive(a, b))
            }
    } else {
        left == right
    }
}

fn enforce_workbook_size(bytes: usize) -> Result<(), String> {
    if bytes > MAX_WORKBOOK_BYTES {
        Err(error(
            "RXLS_MCP_FILE_TOO_LARGE",
            format!("workbook exceeds the {MAX_WORKBOOK_BYTES}-byte limit"),
        ))
    } else {
        Ok(())
    }
}

fn validate_detected_format(
    format: WorkbookFormat,
    capability: &EditCapability,
    workbook: &rxls::Workbook,
    bytes: &[u8],
) -> Result<(), String> {
    let matches = matches!(
        (format, capability),
        (
            WorkbookFormat::Xls,
            EditCapability::ReadOnly(EditReadOnlyReason::LegacyBiff)
        ) | (
            WorkbookFormat::Xlsb,
            EditCapability::ReadOnly(EditReadOnlyReason::BinaryPackage)
        ) | (
            WorkbookFormat::Ods,
            EditCapability::ReadOnly(EditReadOnlyReason::OpenDocument)
        ) | (
            WorkbookFormat::Xlsx | WorkbookFormat::Xlsm,
            EditCapability::ReadWrite
        ) | (
            WorkbookFormat::Xlsx | WorkbookFormat::Xlsm,
            EditCapability::ReadOnly(EditReadOnlyReason::PackageMetadataLoss),
        )
    );
    if !matches {
        return Err(error(
            "RXLS_MCP_FORMAT_MISMATCH",
            "file contents do not match the workbook extension",
        ));
    }
    if format == WorkbookFormat::Xlsx {
        let has_macro_sheet = workbook
            .sheets
            .iter()
            .any(|sheet| matches!(sheet.sheet_type(), SheetType::MacroSheet | SheetType::Vba));
        if has_macro_sheet || zip_central_directory_has_vba_project(bytes) {
            return Err(error(
                "RXLS_MCP_FORMAT_MISMATCH",
                "macro-enabled workbook contents do not match the .xlsx extension",
            ));
        }
    }
    Ok(())
}

/// Inspect the ZIP central directory without decompressing entries to detect
/// an embedded VBA project part (for example `xl/vbaProject.bin`).
fn zip_central_directory_has_vba_project(bytes: &[u8]) -> bool {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CD_HEADER_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    const MIN_EOCD_LEN: usize = 22;
    const MAX_EOCD_SEARCH: usize = MIN_EOCD_LEN + 65_535;
    const MAX_ENTRIES: usize = 65_536;

    if bytes.len() < MIN_EOCD_LEN {
        return false;
    }
    let search_start = bytes.len().saturating_sub(MAX_EOCD_SEARCH);
    let mut eocd_pos = None;
    let mut pos = bytes.len() - MIN_EOCD_LEN;
    loop {
        if bytes[pos..pos + 4] == EOCD_SIG {
            let comment_len = u16::from_le_bytes([bytes[pos + 20], bytes[pos + 21]]) as usize;
            if pos + MIN_EOCD_LEN + comment_len == bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
        if pos == search_start {
            break;
        }
        pos -= 1;
    }
    let Some(eocd) = eocd_pos else {
        return false;
    };
    let entry_count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        bytes[eocd + 12],
        bytes[eocd + 13],
        bytes[eocd + 14],
        bytes[eocd + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;
    if entry_count == 0xFFFF || cd_offset == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF {
        return false;
    }
    let Some(cd_end) = cd_offset.checked_add(cd_size) else {
        return false;
    };
    if cd_end > bytes.len() {
        return false;
    }
    let mut cursor = cd_offset;
    for _ in 0..entry_count.min(MAX_ENTRIES) {
        let Some(fixed_end) = cursor.checked_add(46) else {
            return false;
        };
        if fixed_end > cd_end || bytes[cursor..cursor + 4] != CD_HEADER_SIG {
            return false;
        }
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let Some(name_end) = fixed_end.checked_add(name_len) else {
            return false;
        };
        let Some(next) = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
        else {
            return false;
        };
        if next > cd_end {
            return false;
        }
        if is_vba_project_entry(&bytes[fixed_end..name_end]) {
            return true;
        }
        cursor = next;
    }
    false
}

fn is_vba_project_entry(raw_name: &[u8]) -> bool {
    let mut normalized = Vec::with_capacity(raw_name.len());
    for &byte in raw_name {
        let mapped = if byte == b'\\' {
            b'/'
        } else {
            byte.to_ascii_lowercase()
        };
        if normalized.is_empty() && mapped == b'/' {
            continue;
        }
        normalized.push(mapped);
    }
    normalized == b"xl/vbaproject.bin"
        || normalized == b"vbaproject.bin"
        || normalized.ends_with(b"/vbaproject.bin")
}

fn capability_code(capability: &EditCapability) -> &'static str {
    match capability {
        EditCapability::ReadWrite => "read_write_preserving",
        EditCapability::ReadOnly(EditReadOnlyReason::LegacyBiff) => "read_only_legacy_biff",
        EditCapability::ReadOnly(EditReadOnlyReason::BinaryPackage) => "read_only_binary_package",
        EditCapability::ReadOnly(EditReadOnlyReason::OpenDocument) => "read_only_open_document",
        EditCapability::ReadOnly(EditReadOnlyReason::PackageMetadataLoss) => {
            "read_only_package_metadata_loss"
        }
    }
}

fn find_session<'a>(state: &'a ServerState, id: &str) -> Result<&'a Session, String> {
    state.sessions.get(id).ok_or_else(|| {
        error(
            "RXLS_MCP_SESSION_NOT_FOUND",
            format!("unknown session: {id}"),
        )
    })
}

fn find_session_mut<'a>(state: &'a mut ServerState, id: &str) -> Result<&'a mut Session, String> {
    state.sessions.get_mut(id).ok_or_else(|| {
        error(
            "RXLS_MCP_SESSION_NOT_FOUND",
            format!("unknown session: {id}"),
        )
    })
}

fn find_worksheet<'a>(workbook: &'a rxls::Workbook, name: &str) -> Result<&'a Sheet, String> {
    let sheet = workbook
        .sheet_by_name(name)
        .ok_or_else(|| error("RXLS_MCP_SHEET_NOT_FOUND", format!("unknown sheet: {name}")))?;
    if !sheet.is_worksheet {
        return Err(error(
            "RXLS_MCP_NOT_A_WORKSHEET",
            format!("sheet does not contain a worksheet grid: {name}"),
        ));
    }
    Ok(sheet)
}

fn sheet_summaries(workbook: &rxls::Workbook) -> Vec<SheetSummary> {
    workbook.sheets.iter().map(sheet_summary).collect()
}

fn sheet_summary(sheet: &Sheet) -> SheetSummary {
    SheetSummary {
        name: sheet.name.clone(),
        sheet_type: match sheet.sheet_type() {
            SheetType::WorkSheet => "worksheet",
            SheetType::DialogSheet => "dialog_sheet",
            SheetType::MacroSheet => "macro_sheet",
            SheetType::ChartSheet => "chart_sheet",
            SheetType::Vba => "vba",
        }
        .to_string(),
        visibility: match sheet.visible() {
            SheetVisible::Visible => "visible",
            SheetVisible::Hidden => "hidden",
            SheetVisible::VeryHidden => "very_hidden",
        }
        .to_string(),
        used_range: sheet.dimensions().map(|(row0, col0, row1, col1)| {
            format!(
                "{}:{}",
                format_cell(CellAddress {
                    row: row0,
                    col: col0
                }),
                format_cell(CellAddress {
                    row: row1,
                    col: col1
                })
            )
        }),
        populated_cells: sheet.display_cells().count(),
    }
}

fn typed_cell(cell: &Cell) -> TypedCell {
    match cell {
        Cell::Text(value) => TypedCell::Text {
            value: value.clone(),
        },
        Cell::Number(value) => TypedCell::Number { value: *value },
        Cell::Date(serial) => TypedCell::Date { serial: *serial },
        Cell::Bool(value) => TypedCell::Boolean { value: *value },
        Cell::Error(value) => TypedCell::Error {
            value: value.clone(),
        },
        Cell::Formula { formula, cached } => TypedCell::Formula {
            formula: formula.clone(),
            cached: Box::new(typed_cell(cached)),
        },
    }
}

fn compared_cell(sheet: &Sheet, row: u32, col: u16) -> ComparedCell {
    ComparedCell {
        value: sheet.cell(row, col).map(typed_cell),
        display: sheet.formatted(row, col).map(str::to_string),
    }
}

fn validate_edits(edits: &[CellEdit]) -> Result<Vec<CellAddress>, String> {
    if edits.is_empty() {
        return Err(error(
            "RXLS_MCP_INVALID_EDIT",
            "at least one cell edit is required",
        ));
    }
    if edits.len() > MAX_BATCH_EDITS {
        return Err(error(
            "RXLS_MCP_EDIT_LIMIT",
            format!("at most {MAX_BATCH_EDITS} cell edits may be applied at once"),
        ));
    }
    let mut addresses = Vec::with_capacity(edits.len());
    let mut seen = BTreeSet::new();
    for edit in edits {
        let address = parse_cell(edit.address())?;
        if !seen.insert((address.row, address.col)) {
            return Err(error(
                "RXLS_MCP_DUPLICATE_EDIT",
                format!("cell appears more than once: {}", edit.address()),
            ));
        }
        match edit {
            CellEdit::Set { value, .. } => validate_input_value(value)?,
            CellEdit::Formula {
                formula, cached, ..
            } => {
                let source = formula.strip_prefix('=').unwrap_or(formula).trim();
                if source.is_empty() {
                    return Err(error(
                        "RXLS_MCP_INVALID_FORMULA",
                        "formula source must not be empty",
                    ));
                }
                validate_input_value(cached)?;
            }
            CellEdit::Clear { .. } => {}
        }
        addresses.push(address);
    }
    Ok(addresses)
}

fn validate_input_value(value: &InputValue) -> Result<(), String> {
    match value {
        InputValue::Number(value) | InputValue::Date(value) if !value.is_finite() => Err(error(
            "RXLS_MCP_INVALID_NUMBER",
            "numeric and date values must be finite",
        )),
        InputValue::Error(value) if CellErrorType::from_excel_error(value).is_none() => Err(error(
            "RXLS_MCP_INVALID_ERROR",
            "error value must be a standard Excel error such as #N/A or #DIV/0!",
        )),
        _ => Ok(()),
    }
}

fn input_cell(value: &InputValue) -> Cell {
    match value {
        InputValue::Text(value) => Cell::Text(value.clone()),
        InputValue::Number(value) => Cell::Number(*value),
        InputValue::Date(serial) => Cell::Date(*serial),
        InputValue::Boolean(value) => Cell::Bool(*value),
        InputValue::Error(value) => Cell::Error(value.clone()),
    }
}

fn reject_merged_interior_edits(sheet: &Sheet, addresses: &[CellAddress]) -> Result<(), String> {
    for &address in addresses {
        for &(first_row, first_col, last_row, last_col) in sheet.merged_ranges() {
            let in_merge = address.row >= first_row
                && address.row <= last_row
                && address.col >= first_col
                && address.col <= last_col;
            if in_merge && (address.row != first_row || address.col != first_col) {
                return Err(error(
                    "RXLS_MCP_EDIT_FAILED",
                    format!(
                        "{}: cell is inside merged range {}:{} and cannot be edited individually",
                        format_cell(address),
                        format_cell(CellAddress {
                            row: first_row,
                            col: first_col,
                        }),
                        format_cell(CellAddress {
                            row: last_row,
                            col: last_col,
                        }),
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn apply_edit(
    spreadsheet: &mut Spreadsheet,
    sheet: &str,
    edit: &CellEdit,
    address: CellAddress,
) -> Result<(), String> {
    let result = match edit {
        CellEdit::Set { value, .. } => {
            spreadsheet.set_cell_value(sheet, address.row, address.col, input_cell(value))
        }
        CellEdit::Formula {
            formula, cached, ..
        } => spreadsheet.set_cell_formula(
            sheet,
            address.row,
            address.col,
            formula,
            input_cell(cached),
        ),
        CellEdit::Clear { .. } => spreadsheet.clear_cell_value(sheet, address.row, address.col),
    };
    result.map_err(|source| {
        error(
            "RXLS_MCP_EDIT_FAILED",
            format!("{}: {source}", format_cell(address)),
        )
    })
}

fn publish_new_file(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    publish_new_file_with_linker(destination, bytes, |src, dst| fs::hard_link(src, dst))
}

fn publish_new_file_with_linker<F>(
    destination: &Path,
    bytes: &[u8],
    hard_link_fn: F,
) -> Result<(), String>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    let parent = destination.parent().unwrap_or(Path::new("."));
    let _file_name = destination.file_name().ok_or_else(|| {
        error(
            "RXLS_MCP_INVALID_DESTINATION",
            "destination must include a file name",
        )
    })?;
    let mut temporary = None;
    for _ in 0..128 {
        let ordinal = SAVE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".rxls-mcp-{}-{ordinal}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => {
                temporary = Some((temp_path, file));
                break;
            }
            Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err(error(
                    "RXLS_MCP_SAVE_FAILED",
                    "could not create a sibling temporary file",
                ));
            }
        }
    }
    let (temp_path, mut file) = temporary.ok_or_else(|| {
        error(
            "RXLS_MCP_SAVE_FAILED",
            "could not allocate a unique sibling temporary file",
        )
    })?;
    if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        drop(file);
        let _ = fs::remove_file(&temp_path);
        return Err(error(
            "RXLS_MCP_SAVE_FAILED",
            "could not write and sync the complete workbook",
        ));
    }
    drop(file);
    if let Err(source) = hard_link_fn(&temp_path, destination) {
        let _ = fs::remove_file(&temp_path);
        if source.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(error(
                "RXLS_MCP_DESTINATION_EXISTS",
                format!("destination already exists: {}", destination.display()),
            ));
        }
        if is_hard_link_unsupported(&source) {
            write_new_file_direct(destination, bytes)?;
            sync_parent_dir(parent)?;
            return Ok(());
        }
        return Err(error(
            "RXLS_MCP_SAVE_FAILED",
            "filesystem could not atomically publish the no-overwrite save copy",
        ));
    }
    let _ = fs::remove_file(&temp_path);
    sync_parent_dir(parent)?;
    Ok(())
}

fn is_hard_link_unsupported(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(1 | 50)) {
        return true;
    }
    false
}

fn write_new_file_direct(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
    {
        Ok(file) => file,
        Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(error(
                "RXLS_MCP_DESTINATION_EXISTS",
                format!("destination already exists: {}", destination.display()),
            ));
        }
        Err(_) => {
            return Err(error(
                "RXLS_MCP_SAVE_FAILED",
                "could not create destination file without overwriting",
            ));
        }
    };
    if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
        drop(file);
        let _ = fs::remove_file(destination);
        return Err(error(
            "RXLS_MCP_SAVE_FAILED",
            "could not write and sync the complete workbook",
        ));
    }
    Ok(())
}

fn sync_parent_dir(parent: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| {
            error(
                "RXLS_MCP_SAVE_FAILED",
                "could not sync the destination directory",
            )
        })?;
    #[cfg(not(unix))]
    let _ = parent;
    Ok(())
}

fn checked_json<T>(value: T) -> Result<Json<T>, String>
where
    T: Serialize + JsonSchema,
{
    let bytes = serde_json::to_vec(&value).map_err(|_| {
        error(
            "RXLS_MCP_SERIALIZE_FAILED",
            "tool result could not be serialized",
        )
    })?;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(error(
            "RXLS_MCP_OUTPUT_TOO_LARGE",
            format!("tool result exceeds the {MAX_OUTPUT_BYTES}-byte limit"),
        ));
    }
    Ok(Json(value))
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn error(code: &str, message: impl std::fmt::Display) -> String {
    format!("{code}: {message}")
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read as _, Write as _};
    use std::path::Path;

    use rmcp::model::CallToolRequestParams;
    use rmcp::ServiceExt;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    fn write_sample_xlsx(path: &Path) {
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_string(0, 0, "name");
        sheet.write_string(0, 1, "amount");
        sheet.write_string(1, 0, "alpha");
        sheet.write_number(1, 1, 10.0);
        let bytes = workbook.to_xlsx_checked().expect("author sample workbook");
        fs::write(path, bytes).expect("write sample workbook");
    }

    fn macro_fixture() -> Vec<u8> {
        use zip::write::SimpleFileOptions;

        fn add(archive: &mut zip::ZipWriter<Cursor<Vec<u8>>>, name: &str, bytes: &[u8]) {
            archive
                .start_file(name, SimpleFileOptions::default())
                .expect("start macro fixture ZIP part");
            archive
                .write_all(bytes)
                .expect("write macro fixture ZIP part");
        }

        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        add(
            &mut archive,
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="bin" ContentType="application/vnd.ms-office.vbaProject"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.ms-excel.sheet.macroEnabled.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        );
        add(
            &mut archive,
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        );
        add(
            &mut archive,
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Macro" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        );
        add(
            &mut archive,
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/></Relationships>"#,
        );
        add(
            &mut archive,
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>macro</t></is></c></row></sheetData></worksheet>"#,
        );
        add(
            &mut archive,
            "xl/vbaProject.bin",
            b"rxls MCP VBA preservation fixture",
        );
        archive
            .finish()
            .expect("finish macro fixture ZIP")
            .into_inner()
    }

    fn zip_part(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("open fixture ZIP");
        let mut part = archive.by_name(name).expect("find fixture ZIP part");
        let mut output = Vec::new();
        part.read_to_end(&mut output)
            .expect("read fixture ZIP part");
        output
    }

    fn write_number_column_xlsx(path: &Path, offset: f64, cells: usize) {
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        for row in 0..cells {
            sheet.write_number(
                u32::try_from(row).expect("test row fits in u32"),
                0,
                row as f64 + offset,
            );
        }
        let bytes = workbook
            .to_xlsx_checked()
            .expect("author comparison workbook");
        fs::write(path, bytes).expect("write comparison workbook");
    }

    fn write_text_column_xlsx(path: &Path, prefix: &str, cells: usize) {
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        let suffix = "x".repeat(20_000);
        for row in 0..cells {
            sheet.write_string(
                u32::try_from(row).expect("test row fits in u32"),
                0,
                format!("{prefix}-{row:04}-{suffix}"),
            );
        }
        let bytes = workbook
            .to_xlsx_checked()
            .expect("author long-text workbook");
        fs::write(path, bytes).expect("write long-text workbook");
    }

    fn server_for(root: &TempDir) -> RxlsMcpServer {
        RxlsMcpServer::new(
            ServerConfig::new(vec![root.path().to_path_buf()]).expect("configure server root"),
        )
    }

    async fn open_sample(server: &RxlsMcpServer, path: &Path) -> OpenWorkbookResult {
        server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: path.to_string_lossy().into_owned(),
            }))
            .await
            .expect("open sample")
            .0
    }

    #[tokio::test]
    async fn edits_reopen_in_session_and_save_without_overwrite() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("source.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        assert_eq!(opened.session.edit_capability, "read_write_preserving");

        let edited = server
            .workbook_set_cells(Parameters(SetCellsParams {
                recalculate: false,
                session_id: opened.session.session_id.clone(),
                sheet: "Data".to_string(),
                edits: vec![
                    CellEdit::Set {
                        cell: "B2".to_string(),
                        value: InputValue::Number(42.0),
                    },
                    CellEdit::Formula {
                        cell: "C2".to_string(),
                        formula: "=B2*2".to_string(),
                        cached: InputValue::Number(84.0),
                    },
                ],
            }))
            .await
            .expect("edit cells")
            .0;
        assert_eq!(edited.applied_edits, 2);
        assert_ne!(opened.session.source_sha256, edited.current_sha256);
        assert!(!edited.edited_parts.is_empty());

        let read = server
            .workbook_read_range(Parameters(ReadRangeParams {
                session_id: opened.session.session_id.clone(),
                sheet: "Data".to_string(),
                range: "A1:C2".to_string(),
                skip_empty: None,
            }))
            .expect("read edited range")
            .0;
        assert!(matches!(
            read.rows[1][1].value,
            Some(TypedCell::Number { value: 42.0 })
        ));
        assert!(matches!(
            &read.rows[1][2].value,
            Some(TypedCell::Formula { formula, cached })
                if formula == "B2*2" && matches!(**cached, TypedCell::Number { value: 84.0 })
        ));

        let destination = root.path().join("edited.xlsx");
        let saved = server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: opened.session.session_id.clone(),
                path: destination.to_string_lossy().into_owned(),
            }))
            .await
            .expect("save copy")
            .0;
        assert_eq!(saved.sha256, edited.current_sha256);
        let reopened = Spreadsheet::open(&fs::read(&destination).unwrap()).unwrap();
        assert!(matches!(
            reopened.workbook().sheet_by_name("Data").unwrap().cell(1, 1),
            Some(Cell::Number(value)) if *value == 42.0
        ));

        let error = server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: opened.session.session_id,
                path: destination.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("existing destination must fail");
        assert!(error.starts_with("RXLS_MCP_DESTINATION_EXISTS:"));
    }

    #[tokio::test]
    async fn xlsm_edit_and_save_copy_preserve_vba_payload() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("source.xlsm");
        let source_bytes = macro_fixture();
        let expected_vba = zip_part(&source_bytes, "xl/vbaProject.bin");
        fs::write(&source, &source_bytes).expect("write macro-enabled fixture");
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        assert_eq!(opened.session.format, "xlsm");
        assert_eq!(opened.session.edit_capability, "read_write_preserving");

        server
            .workbook_set_cells(Parameters(SetCellsParams {
                recalculate: false,
                session_id: opened.session.session_id.clone(),
                sheet: "Macro".to_string(),
                edits: vec![CellEdit::Set {
                    cell: "A1".to_string(),
                    value: InputValue::Text("MCP preserved VBA".to_string()),
                }],
            }))
            .await
            .expect("edit macro-enabled workbook");

        let destination = root.path().join("edited.xlsm");
        server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: opened.session.session_id,
                path: destination.to_string_lossy().into_owned(),
            }))
            .await
            .expect("save macro-enabled copy");

        let saved_bytes = fs::read(destination).expect("read saved macro-enabled copy");
        assert_eq!(
            zip_part(&saved_bytes, "xl/vbaProject.bin"),
            expected_vba,
            "the MCP adapter must preserve the VBA project byte-for-byte"
        );
        let reopened = Spreadsheet::open(&saved_bytes).expect("reopen saved macro-enabled copy");
        assert!(matches!(
            reopened.workbook().sheet_by_name("Macro").unwrap().cell(0, 0),
            Some(Cell::Text(value)) if value == "MCP preserved VBA"
        ));
        assert!(
            rxls::WorkbookReport::from_workbook_with_package(
                "xlsm",
                reopened.workbook(),
                &saved_bytes,
            )
            .features
            .vba_project
        );
    }

    #[tokio::test]
    async fn enforces_root_and_format_capability() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("outside.xlsx");
        write_sample_xlsx(&outside_file);
        let server = server_for(&root);
        let error = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: outside_file.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside-root open must fail");
        assert!(error.starts_with("RXLS_MCP_PATH_OUTSIDE_ROOT:"));

        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/xls/korean-unicode-biff8.xls");
        let local_xls = root.path().join("legacy.xls");
        fs::copy(fixture, &local_xls).unwrap();
        let opened = open_sample(&server, &local_xls).await;
        assert_eq!(opened.session.edit_capability, "read_only_legacy_biff");
        let error = server
            .workbook_set_cells(Parameters(SetCellsParams {
                recalculate: false,
                session_id: opened.session.session_id,
                sheet: opened.sheets[0].name.clone(),
                edits: vec![CellEdit::Set {
                    cell: "A1".to_string(),
                    value: InputValue::Text("blocked".to_string()),
                }],
            }))
            .await
            .err()
            .expect("legacy edit must fail");
        assert!(error.starts_with("RXLS_MCP_READ_ONLY:"));
    }

    #[test]
    fn rejects_duplicate_and_oversized_edit_batches() {
        let duplicate = vec![
            CellEdit::Set {
                cell: "A1".to_string(),
                value: InputValue::Text("first".to_string()),
            },
            CellEdit::Set {
                cell: "$A$1".to_string(),
                value: InputValue::Boolean(true),
            },
        ];
        assert!(validate_edits(&duplicate)
            .unwrap_err()
            .starts_with("RXLS_MCP_DUPLICATE_EDIT:"));
        let too_many = (0..=MAX_BATCH_EDITS)
            .map(|index| CellEdit::Set {
                cell: format!("A{}", index + 1),
                value: InputValue::Boolean(true),
            })
            .collect::<Vec<_>>();
        assert!(validate_edits(&too_many)
            .unwrap_err()
            .starts_with("RXLS_MCP_EDIT_LIMIT:"));
    }

    #[tokio::test]
    async fn compares_bounded_ranges_and_reports_truncation() {
        let root = TempDir::new().unwrap();
        let left_path = root.path().join("left.xlsx");
        let right_path = root.path().join("right.xlsx");
        write_number_column_xlsx(&left_path, 0.0, 101);
        write_number_column_xlsx(&right_path, 1.0, 101);
        let server = server_for(&root);
        let left = open_sample(&server, &left_path).await;
        let right = open_sample(&server, &right_path).await;

        let compared = server
            .workbook_compare(Parameters(CompareWorkbooksParams {
                left_session_id: left.session.session_id.clone(),
                left_sheet: "Data".to_string(),
                right_session_id: right.session.session_id,
                right_sheet: "Data".to_string(),
                range: "A1:A101".to_string(),
            }))
            .expect("compare workbooks")
            .0;
        assert!(!compared.identical);
        assert_eq!(compared.compared_cells, 101);
        assert_eq!(compared.difference_count, 101);
        assert_eq!(compared.returned_differences, MAX_COMPARE_DIFFERENCES);
        assert_eq!(compared.max_returned_differences, MAX_COMPARE_DIFFERENCES);
        assert!(compared.returned_detail_bytes <= compared.max_detail_bytes);
        assert!(compared.differences_truncated);
        assert!(compared.truncated_by_count);
        assert!(!compared.truncated_by_size);
        assert_eq!(compared.differences.first().unwrap().address, "A1");
        assert_eq!(compared.differences.last().unwrap().address, "A100");
        assert!(matches!(
            compared.differences[0].left.value,
            Some(TypedCell::Number { value: 0.0 })
        ));
        assert!(matches!(
            compared.differences[0].right.value,
            Some(TypedCell::Number { value: 1.0 })
        ));

        let identical = server
            .workbook_compare(Parameters(CompareWorkbooksParams {
                left_session_id: left.session.session_id.clone(),
                left_sheet: "Data".to_string(),
                right_session_id: left.session.session_id,
                right_sheet: "Data".to_string(),
                range: "A1:A101".to_string(),
            }))
            .expect("compare identical session")
            .0;
        assert!(identical.identical);
        assert_eq!(identical.difference_count, 0);
        assert!(identical.differences.is_empty());
        assert!(!identical.differences_truncated);
        assert!(!identical.truncated_by_count);
        assert!(!identical.truncated_by_size);
    }

    #[tokio::test]
    async fn comparison_detail_bytes_remain_bounded_for_long_cells() {
        let root = TempDir::new().unwrap();
        let left_path = root.path().join("long-left.xlsx");
        let right_path = root.path().join("long-right.xlsx");
        write_text_column_xlsx(&left_path, "left", 20);
        write_text_column_xlsx(&right_path, "right", 20);
        let server = server_for(&root);
        let left = open_sample(&server, &left_path).await;
        let right = open_sample(&server, &right_path).await;

        let compared = server
            .workbook_compare(Parameters(CompareWorkbooksParams {
                left_session_id: left.session.session_id,
                left_sheet: "Data".to_string(),
                right_session_id: right.session.session_id,
                right_sheet: "Data".to_string(),
                range: "A1:A20".to_string(),
            }))
            .expect("compare long cells")
            .0;
        assert_eq!(compared.difference_count, 20);
        assert!(compared.returned_differences < compared.difference_count);
        assert!(compared.returned_detail_bytes <= MAX_COMPARE_DETAIL_BYTES);
        assert!(compared.differences_truncated);
        assert!(!compared.truncated_by_count);
        assert!(compared.truncated_by_size);
    }

    #[tokio::test]
    async fn exposes_nine_tools_and_structured_results_over_mcp() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("protocol.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let (server_transport, client_transport) = tokio::io::duplex(64 * 1024);
        let server_task = tokio::spawn(async move {
            server
                .serve(server_transport)
                .await
                .expect("start server")
                .waiting()
                .await
                .expect("wait for server");
        });
        let client = ().serve(client_transport).await.expect("start client");

        let tools = client.list_tools(None).await.expect("list tools");
        let names = tools
            .tools
            .iter()
            .map(|tool| tool.name.as_ref())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            names,
            BTreeSet::from([
                "workbook_close",
                "workbook_compare",
                "workbook_export_sheet",
                "workbook_inspect",
                "workbook_list_sessions",
                "workbook_open",
                "workbook_read_range",
                "workbook_save_copy",
                "workbook_set_cells",
            ])
        );
        assert!(tools.tools.iter().all(|tool| tool.output_schema.is_some()));
        assert!(tools.tools.iter().all(|tool| {
            tool.annotations
                .as_ref()
                .is_some_and(|annotations| annotations.open_world_hint == Some(false))
        }));
        for name in [
            "workbook_compare",
            "workbook_export_sheet",
            "workbook_inspect",
            "workbook_list_sessions",
            "workbook_read_range",
        ] {
            let tool = tools
                .tools
                .iter()
                .find(|tool| tool.name == name)
                .expect("read-only tool");
            assert_eq!(
                tool.annotations
                    .as_ref()
                    .and_then(|annotations| annotations.read_only_hint),
                Some(true)
            );
        }

        let arguments = json!({ "path": source.to_string_lossy() })
            .as_object()
            .unwrap()
            .clone();
        let result = client
            .call_tool(CallToolRequestParams::new("workbook_open").with_arguments(arguments))
            .await
            .expect("call workbook_open");
        assert_ne!(result.is_error, Some(true));
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("format"))
                .and_then(serde_json::Value::as_str),
            Some("xlsx")
        );
        let session_id = result
            .structured_content
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(serde_json::Value::as_str)
            .expect("open result session ID")
            .to_string();

        let listed = client
            .call_tool(CallToolRequestParams::new("workbook_list_sessions"))
            .await
            .expect("call workbook_list_sessions");
        assert_ne!(listed.is_error, Some(true));
        assert_eq!(
            listed
                .structured_content
                .as_ref()
                .and_then(|value| value.get("sessions"))
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert!(listed
            .structured_content
            .as_ref()
            .and_then(|value| value.get("retained_bytes"))
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|bytes| bytes > 0));

        let arguments = json!({ "session_id": session_id.clone() })
            .as_object()
            .unwrap()
            .clone();
        let inspected = client
            .call_tool(CallToolRequestParams::new("workbook_inspect").with_arguments(arguments))
            .await
            .expect("call workbook_inspect");
        assert_ne!(inspected.is_error, Some(true));
        assert_eq!(
            inspected
                .structured_content
                .as_ref()
                .and_then(|value| value.get("active_sheet"))
                .and_then(serde_json::Value::as_str),
            Some("Data")
        );
        assert_eq!(
            inspected
                .structured_content
                .as_ref()
                .and_then(|value| value.get("edit_capability"))
                .and_then(serde_json::Value::as_str),
            Some("read_write_preserving")
        );

        let arguments = json!({
            "session_id": session_id.clone(),
            "sheet": "Data",
            "range": "A1:B2"
        })
        .as_object()
        .unwrap()
        .clone();
        let read = client
            .call_tool(CallToolRequestParams::new("workbook_read_range").with_arguments(arguments))
            .await
            .expect("call workbook_read_range");
        assert_ne!(read.is_error, Some(true));
        assert_eq!(
            read.structured_content
                .as_ref()
                .and_then(|value| value.get("cell_count"))
                .and_then(serde_json::Value::as_u64),
            Some(4)
        );

        let arguments = json!({
            "session_id": session_id.clone(),
            "sheet": "Data",
            "format": "markdown"
        })
        .as_object()
        .unwrap()
        .clone();
        let exported = client
            .call_tool(
                CallToolRequestParams::new("workbook_export_sheet").with_arguments(arguments),
            )
            .await
            .expect("call workbook_export_sheet");
        assert_ne!(exported.is_error, Some(true));
        assert!(exported
            .structured_content
            .as_ref()
            .and_then(|value| value.get("content"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|content| content.contains("alpha")));

        let arguments = json!({
            "left_session_id": session_id.clone(),
            "left_sheet": "Data",
            "right_session_id": session_id.clone(),
            "right_sheet": "Data",
            "range": "A1:B2"
        })
        .as_object()
        .unwrap()
        .clone();
        let compared = client
            .call_tool(CallToolRequestParams::new("workbook_compare").with_arguments(arguments))
            .await
            .expect("call workbook_compare");
        assert_ne!(compared.is_error, Some(true));
        assert_eq!(
            compared
                .structured_content
                .as_ref()
                .and_then(|value| value.get("identical"))
                .and_then(serde_json::Value::as_bool),
            Some(true)
        );

        let arguments = json!({
            "session_id": session_id.clone(),
            "sheet": "Data",
            "edits": [{
                "kind": "set",
                "cell": "B2",
                "value": { "type": "number", "value": 42.0 }
            }]
        })
        .as_object()
        .unwrap()
        .clone();
        let edited = client
            .call_tool(CallToolRequestParams::new("workbook_set_cells").with_arguments(arguments))
            .await
            .expect("call workbook_set_cells");
        assert_ne!(edited.is_error, Some(true));
        assert_eq!(
            edited
                .structured_content
                .as_ref()
                .and_then(|value| value.get("applied_edits"))
                .and_then(serde_json::Value::as_u64),
            Some(1)
        );

        let destination = root.path().join("protocol-edited.xlsx");
        let arguments = json!({
            "session_id": session_id.clone(),
            "path": destination.to_string_lossy()
        })
        .as_object()
        .unwrap()
        .clone();
        let saved = client
            .call_tool(CallToolRequestParams::new("workbook_save_copy").with_arguments(arguments))
            .await
            .expect("call workbook_save_copy");
        assert_ne!(saved.is_error, Some(true));
        assert!(destination.is_file());
        let reopened = Spreadsheet::open(&fs::read(&destination).unwrap()).unwrap();
        assert!(matches!(
            reopened.workbook().sheet_by_name("Data").unwrap().cell(1, 1),
            Some(Cell::Number(value)) if *value == 42.0
        ));

        let arguments = json!({ "session_id": session_id })
            .as_object()
            .unwrap()
            .clone();
        let closed = client
            .call_tool(CallToolRequestParams::new("workbook_close").with_arguments(arguments))
            .await
            .expect("call workbook_close");
        assert_ne!(closed.is_error, Some(true));
        assert_eq!(
            closed
                .structured_content
                .as_ref()
                .and_then(|value| value.get("remaining_sessions"))
                .and_then(serde_json::Value::as_u64),
            Some(0)
        );

        let listed = client
            .call_tool(CallToolRequestParams::new("workbook_list_sessions"))
            .await
            .expect("list sessions after close");
        assert_eq!(
            listed
                .structured_content
                .as_ref()
                .and_then(|value| value.get("sessions"))
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(0)
        );

        client.cancel().await.expect("cancel client");
        server_task.await.expect("join server");
    }
    fn recalc_params(id: &str, recalculate: bool) -> SetCellsParams {
        SetCellsParams {
            session_id: id.to_string(),
            sheet: "Data".to_string(),
            recalculate,
            edits: vec![CellEdit::Set {
                cell: "A1".to_string(),
                value: InputValue::Number(9.0),
            }],
        }
    }

    fn session_snapshot(
        server: &RxlsMcpServer,
        id: &str,
    ) -> (Vec<u8>, String, usize, Vec<String>, usize) {
        let state = server.state().unwrap();
        let session = find_session(&state, id).unwrap();
        (
            session.spreadsheet.save().unwrap(),
            session.current_sha256.clone(),
            session.current_bytes,
            session.edited_parts.iter().cloned().collect(),
            state.retained_bytes,
        )
    }

    fn cached_at(workbook: &rxls::Workbook, sheet: &str, row: u32, col: u16) -> Cell {
        match workbook
            .sheet_by_name(sheet)
            .unwrap()
            .cell(row, col)
            .unwrap()
        {
            Cell::Formula { cached, .. } => cached.as_ref().clone(),
            value => panic!("expected formula, got {value:?}"),
        }
    }

    #[tokio::test]
    async fn recalculation_is_optional_in_input_and_default_result_schema() {
        let base = json!({"session_id":"test","sheet":"Data","edits":[]});
        let omitted: SetCellsParams = serde_json::from_value(base.clone()).unwrap();
        assert!(!omitted.recalculate);
        let mut explicit = base;
        explicit["recalculate"] = json!(false);
        assert!(
            !serde_json::from_value::<SetCellsParams>(explicit)
                .unwrap()
                .recalculate
        );
        let input = serde_json::to_value(schemars::schema_for!(SetCellsParams)).unwrap();
        assert!(input["required"]
            .as_array()
            .unwrap()
            .iter()
            .all(|key| key != "recalculate"));
        assert_eq!(input["properties"]["recalculate"]["default"], false);
        let output = serde_json::to_value(schemars::schema_for!(SetCellsResult)).unwrap();
        assert!(output["required"]
            .as_array()
            .unwrap()
            .iter()
            .all(|key| key != "recalculation"));

        let root = TempDir::new().unwrap();
        let source = root.path().join("defaults.xlsx");
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 7.0);
        sheet.write_formula(0, 1, "A1*2", 14.0);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let server = server_for(&root);
        for flag in [None, Some(false)] {
            let opened = open_sample(&server, &source).await;
            let id = opened.session.session_id;
            let mut wire = json!({"session_id":id,"sheet":"Data","edits":[{"kind":"set","cell":"A1","value":{"type":"number","value":9}}]});
            if let Some(flag) = flag {
                wire["recalculate"] = json!(flag);
            }
            let params = serde_json::from_value(wire).unwrap();
            let result = server
                .workbook_set_cells(Parameters(params))
                .await
                .unwrap()
                .0;
            let result = serde_json::to_value(result).unwrap();
            assert_eq!(result.as_object().unwrap().len(), 5);
            assert!(result.get("recalculation").is_none());
            let state = server.state().unwrap();
            assert_eq!(
                cached_at(
                    find_session(&state, &id).unwrap().spreadsheet.workbook(),
                    "Data",
                    0,
                    1
                ),
                Cell::Number(14.0)
            );
        }
    }

    #[tokio::test]
    async fn recalculation_refreshes_cross_sheet_dependencies_and_preserves_fallback_parts() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("dependencies.xlsx");
        let mut workbook = rxls::Workbook::new();
        let data = workbook.add_sheet("Data");
        data.write_number(0, 0, 7.0);
        data.write_formula(0, 1, "A1*2", 14.0);
        workbook
            .add_sheet("Other")
            .write_formula(0, 0, "Data!B1+1", 15.0);
        workbook.add_sheet("Unchanged").write_formula_with_format(
            0,
            0,
            "45000",
            45_000.0,
            &rxls::Format::new().set_num_format("yyyy-mm-dd"),
        );
        let unsupported = workbook.add_sheet("Unsupported");
        unsupported.write_formula(0, 0, "NOW()", 42.0);
        unsupported.write_formula(0, 1, "A1+1", 43.0);
        unsupported.write_formula(0, 2, "NOTSUPPORTED(1)", "retained");
        let before = workbook.to_xlsx_checked().unwrap();
        fs::write(&source, &before).unwrap();
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        let id = opened.session.session_id;
        let edited = server
            .workbook_set_cells(Parameters(recalc_params(&id, true)))
            .await
            .unwrap()
            .0;
        assert_eq!(
            serde_json::to_value(edited.recalculation).unwrap(),
            json!({"computed_cells":3,"unchanged_cells":1,"unsupported_cells":3,"reasons":["unsupported_function","volatile"]})
        );
        assert_eq!(
            edited.edited_parts,
            ["xl/worksheets/sheet1.xml", "xl/worksheets/sheet2.xml"]
        );
        let (bytes, _, _, _, _) = session_snapshot(&server, &id);
        let reopened = rxls::Workbook::open(&bytes).unwrap();
        assert_eq!(cached_at(&reopened, "Data", 0, 1), Cell::Number(18.0));
        assert_eq!(cached_at(&reopened, "Other", 0, 0), Cell::Number(19.0));
        assert_eq!(
            cached_at(&reopened, "Unsupported", 0, 2),
            Cell::Text("retained".to_string())
        );
        for part in [
            "xl/workbook.xml",
            "xl/styles.xml",
            "xl/worksheets/sheet3.xml",
            "xl/worksheets/sheet4.xml",
        ] {
            assert_eq!(zip_part(&bytes, part), zip_part(&before, part), "{part}");
        }
        assert_eq!(fs::read(source).unwrap(), before);
    }

    #[tokio::test]
    async fn recalculation_saves_typed_values_and_keeps_new_unsupported_formula_cache() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("typed.xlsx");
        let mut workbook = rxls::Workbook::new();
        let data = workbook.add_sheet("Data");
        data.write_number(0, 0, 7.0);
        data.write_formula(0, 1, "A1=9", false);
        data.write_formula(0, 2, "1/0", 0.0);
        data.write_formula(0, 3, r#"IF(A1>0,"a;b[x]@{}",FALSE)"#, "stale");
        data.write_formula(0, 5, "ROUND(1.005,2)", 99.0);
        data.write_formula(0, 6, "SUM(A1:A1)", 99.0);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        let id = opened.session.session_id;
        let mut params = recalc_params(&id, true);
        params.edits.push(CellEdit::Formula {
            cell: "E1".to_string(),
            formula: "=NOW()".to_string(),
            cached: InputValue::Text("caller cache".to_string()),
        });
        let result = server
            .workbook_set_cells(Parameters(params))
            .await
            .unwrap()
            .0;
        assert_eq!(
            serde_json::to_value(result.recalculation).unwrap(),
            json!({"computed_cells":5,"unchanged_cells":0,"unsupported_cells":1,"reasons":["volatile"]})
        );
        let destination = root.path().join("saved.xlsx");
        server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: id,
                path: destination.to_string_lossy().into_owned(),
            }))
            .await
            .unwrap();
        let reopened = rxls::Workbook::open(&fs::read(destination).unwrap()).unwrap();
        assert_eq!(cached_at(&reopened, "Data", 0, 1), Cell::Bool(true));
        assert_eq!(
            cached_at(&reopened, "Data", 0, 2),
            Cell::Error("#DIV/0!".to_string())
        );
        assert_eq!(
            cached_at(&reopened, "Data", 0, 3),
            Cell::Text("a;b[x]@{}".to_string())
        );
        assert_eq!(
            cached_at(&reopened, "Data", 0, 4),
            Cell::Text("caller cache".to_string())
        );
        assert_eq!(cached_at(&reopened, "Data", 0, 5), Cell::Number(1.01));
        assert_eq!(cached_at(&reopened, "Data", 0, 6), Cell::Number(9.0));
        assert!(
            matches!(reopened.sheets[0].cell(0,4), Some(Cell::Formula { formula, .. }) if formula == "NOW()")
        );
    }

    #[tokio::test]
    async fn recalculation_budget_and_cache_write_errors_roll_back_the_entire_edit() {
        for (label, formulas, text, code) in [
            (
                "shared operations",
                vec![format!("{}1", "1+".repeat(2999)); 2],
                None,
                "operation_limit_exceeded",
            ),
            (
                "range",
                vec!["SUM(C1:C10001)".to_string()],
                None,
                "range_too_large",
            ),
            (
                "text budget",
                (0..21)
                    .map(|index| {
                        let reference = if index == 0 {
                            "C1".to_string()
                        } else {
                            format!("B{index}")
                        };
                        format!("{reference}&{reference}")
                    })
                    .collect(),
                Some("x".to_string()),
                "text_limit_exceeded",
            ),
            (
                "cache text",
                vec!["C1&C1".to_string()],
                Some("x".repeat(32767)),
                "RXLS_MCP_RECALC_CACHE_FAILED:",
            ),
        ] {
            let root = TempDir::new().unwrap();
            let source = root.path().join("rollback.xlsx");
            let mut workbook = rxls::Workbook::new();
            let data = workbook.add_sheet("Data");
            data.write_number(0, 0, 7.0);
            for (index, formula) in formulas.iter().enumerate() {
                data.write_formula(index as u32, 1, formula, 42.0);
            }
            if let Some(text) = text {
                data.write_string(0, 2, text);
            }
            fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
            let server = server_for(&root);
            let opened = open_sample(&server, &source).await;
            let id = opened.session.session_id;
            let before = session_snapshot(&server, &id);
            let error = server
                .workbook_set_cells(Parameters(recalc_params(&id, true)))
                .await
                .err()
                .expect("recalculation must fail");
            assert!(error.contains(code), "{label}: expected error code {code}");
            assert_eq!(session_snapshot(&server, &id), before, "{label}");
            // The same edit remains valid under the original non-recalculation API.
            server
                .workbook_set_cells(Parameters(recalc_params(&id, false)))
                .await
                .unwrap();
            let state = server.state().unwrap();
            assert_eq!(
                find_session(&state, &id)
                    .unwrap()
                    .spreadsheet
                    .workbook()
                    .sheets[0]
                    .cell(0, 0),
                Some(&Cell::Number(9.0))
            );
        }
    }

    #[tokio::test]
    async fn recalculation_target_limit_and_late_output_error_preserve_session_accounting() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("targets.xlsx");
        let mut workbook = rxls::Workbook::new();
        let data = workbook.add_sheet("Data");
        data.write_number(0, 0, 7.0);
        for row in 0..10_001 {
            data.write_formula(row, 1, "1+1", 42.0);
        }
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let server = server_for(&root);
        let id = open_sample(&server, &source).await.session.session_id;
        let before = session_snapshot(&server, &id);
        assert!(server
            .workbook_set_cells(Parameters(recalc_params(&id, true)))
            .await
            .err()
            .expect("target cap must fail")
            .contains("formula_target_limit"));
        assert_eq!(session_snapshot(&server, &id), before);

        // Deterministic seam: a valid dependency update reaches final output checking,
        // then accumulated session metadata exceeds the existing 1 MiB output cap.
        let source = root.path().join("late-output.xlsx");
        let mut workbook = rxls::Workbook::new();
        let data = workbook.add_sheet("Data");
        data.write_number(0, 0, 7.0);
        data.write_formula(0, 1, "A1*2", 14.0);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let id = open_sample(&server, &source).await.session.session_id;
        server
            .state()
            .unwrap()
            .sessions
            .get_mut(&id)
            .unwrap()
            .edited_parts
            .insert("x".repeat(MAX_OUTPUT_BYTES));
        let before = session_snapshot(&server, &id);
        assert!(server
            .workbook_set_cells(Parameters(recalc_params(&id, true)))
            .await
            .err()
            .expect("output cap must fail")
            .starts_with("RXLS_MCP_OUTPUT_TOO_LARGE:"));
        assert_eq!(session_snapshot(&server, &id), before);
        assert_eq!(
            server
                .workbook_read_range(Parameters(ReadRangeParams {
                    session_id: id,
                    sheet: "Data".to_string(),
                    range: "A1:B1".to_string(),
                    skip_empty: None,
                }))
                .unwrap()
                .0
                .cell_count,
            2
        );
    }

    #[tokio::test]
    async fn recalculation_preserves_macro_payload_and_unchanged_package_parts() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("macros.xlsm");
        let before = macro_fixture();
        fs::write(&source, &before).unwrap();
        let server = server_for(&root);
        let id = open_sample(&server, &source).await.session.session_id;
        let result = server
            .workbook_set_cells(Parameters(SetCellsParams {
                session_id: id.clone(),
                sheet: "Macro".to_string(),
                recalculate: true,
                edits: vec![CellEdit::Formula {
                    cell: "B1".to_string(),
                    formula: "=1+1".to_string(),
                    cached: InputValue::Number(99.0),
                }],
            }))
            .await
            .unwrap()
            .0;
        assert_eq!(result.recalculation.unwrap().computed_cells, 1);
        let (bytes, _, _, _, _) = session_snapshot(&server, &id);
        for part in [
            "[Content_Types].xml",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/vbaProject.bin",
        ] {
            assert_eq!(zip_part(&bytes, part), zip_part(&before, part), "{part}");
        }
        assert_eq!(
            cached_at(&rxls::Workbook::open(&bytes).unwrap(), "Macro", 0, 1),
            Cell::Number(2.0)
        );
    }

    #[tokio::test]
    async fn recalculation_does_not_upgrade_read_only_sessions_and_reports_empty_workbooks() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("empty-formulas.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let id = open_sample(&server, &source).await.session.session_id;
        let result = server
            .workbook_set_cells(Parameters(recalc_params(&id, true)))
            .await
            .unwrap()
            .0;
        assert_eq!(
            serde_json::to_value(result.recalculation).unwrap(),
            json!({"computed_cells":0,"unchanged_cells":0,"unsupported_cells":0,"reasons":[]})
        );
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/xls/korean-unicode-biff8.xls");
        let source = root.path().join("read-only.xls");
        fs::copy(fixture, &source).unwrap();
        let opened = open_sample(&server, &source).await;
        let id = opened.session.session_id;
        let before = serde_json::to_value(server.workbook_list_sessions().unwrap().0).unwrap();
        let mut params = recalc_params(&id, true);
        params.sheet = opened.sheets[0].name.clone();
        assert!(server
            .workbook_set_cells(Parameters(params))
            .await
            .err()
            .expect("read-only edit must fail")
            .starts_with("RXLS_MCP_READ_ONLY:"));
        assert_eq!(
            serde_json::to_value(server.workbook_list_sessions().unwrap().0).unwrap(),
            before
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn rejects_windows_unc_device_verbatim_and_relative_escape_paths_before_fs() {
        let root = TempDir::new().unwrap();
        let server = server_for(&root);
        let sep = "\\";
        let fsep = "/";
        let unc = format!("{sep}{sep}attacker{sep}share{sep}book.xlsx");
        let fwd_unc = format!("{fsep}{fsep}attacker{fsep}share{fsep}book.xlsx");
        let mixed_unc_a = format!("{sep}{fsep}attacker{fsep}share{fsep}book.xlsx");
        let mixed_unc_b = format!("{fsep}{sep}attacker{sep}share{sep}book.xlsx");
        let triple_fwd_unc = format!("{fsep}{fsep}{fsep}attacker{fsep}share{fsep}book.xlsx");
        let verbatim_unc = format!("{sep}{sep}?{sep}UNC{sep}attacker{sep}share{sep}book.xlsx");
        let fwd_verbatim_unc =
            format!("{fsep}{fsep}?{fsep}UNC{fsep}attacker{fsep}share{fsep}book.xlsx");
        let device_ns = format!("{sep}{sep}.{sep}pipe{sep}test");
        let fwd_device_ns = format!("{fsep}{fsep}.{fsep}pipe{fsep}test");
        let fwd_device_disk = format!("{fsep}{fsep}.{fsep}C:{fsep}root{fsep}book.xlsx");
        let raw_verbatim = format!("{sep}{sep}?{sep}globalroot{sep}book.xlsx");
        let drive_rel = "C:relative.xlsx".to_string();
        let root_rel = format!("{sep}Windows{sep}system.ini");
        let fwd_root_rel = format!("{fsep}Windows{fsep}system.ini");
        let ads_path = root
            .path()
            .join("book.xlsx:hidden")
            .to_string_lossy()
            .into_owned();
        for candidate in [
            unc,
            fwd_unc,
            mixed_unc_a,
            mixed_unc_b,
            triple_fwd_unc,
            verbatim_unc,
            fwd_verbatim_unc,
            device_ns,
            fwd_device_ns,
            fwd_device_disk,
            raw_verbatim,
            drive_rel,
            root_rel,
            fwd_root_rel,
            ads_path,
        ] {
            let input_err = server
                .resolve_input(&candidate)
                .err()
                .unwrap_or_else(|| panic!("expected resolve_input rejection for {candidate}"));
            assert!(
                input_err.starts_with("RXLS_MCP_INVALID_PATH:"),
                "{candidate}: got {input_err}"
            );
            let open_err = server
                .workbook_open(Parameters(OpenWorkbookParams {
                    path: candidate.clone(),
                }))
                .await
                .err()
                .unwrap_or_else(|| panic!("expected workbook_open rejection for {candidate}"));
            assert!(
                open_err.starts_with("RXLS_MCP_INVALID_PATH:"),
                "{candidate}: got {open_err}"
            );
            let save_err = server
                .workbook_save_copy(Parameters(SaveCopyParams {
                    session_id: "wb-00000001".to_string(),
                    path: candidate.clone(),
                }))
                .await
                .err()
                .unwrap_or_else(|| panic!("expected workbook_save_copy rejection for {candidate}"));
            assert!(
                save_err.starts_with("RXLS_MCP_INVALID_PATH:"),
                "{candidate}: got {save_err}"
            );
        }
    }

    #[tokio::test]
    async fn outside_root_errors_do_not_leak_existence_type_or_canonical_targets() {
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("secret.xlsx");
        write_sample_xlsx(&outside_file);
        let outside_missing = outside.path().join("missing.xlsx");
        let outside_dir = outside.path().join("subdir");
        fs::create_dir(&outside_dir).unwrap();

        let server = server_for(&root);
        let err_existing = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: outside_file.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside existing file must fail");
        let err_missing = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: outside_missing.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside missing file must fail");
        let err_dir = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: outside_dir.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside directory must fail");

        assert!(err_existing.starts_with("RXLS_MCP_PATH_OUTSIDE_ROOT:"));
        assert_eq!(err_existing, err_missing);
        assert_eq!(err_existing, err_dir);
        assert!(
            !err_existing.contains("secret.xlsx"),
            "outside-root error must not echo target path: {err_existing}"
        );

        let save_existing = server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: "wb-00000001".to_string(),
                path: outside_file.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside save to existing file must fail");
        let save_missing = server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: "wb-00000001".to_string(),
                path: outside_missing.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("outside save to missing file must fail");
        assert_eq!(save_existing, err_existing);
        assert_eq!(save_missing, err_existing);

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let live_link = root.path().join("escape-live.xlsx");
            let dangling_link = root.path().join("escape-dangling.xlsx");
            let dir_link = root.path().join("escape-dir");
            symlink(&outside_file, &live_link).unwrap();
            symlink(&outside_missing, &dangling_link).unwrap();
            symlink(&outside_dir, &dir_link).unwrap();
            for link in [&live_link, &dangling_link, &dir_link] {
                let err = server
                    .workbook_open(Parameters(OpenWorkbookParams {
                        path: link.to_string_lossy().into_owned(),
                    }))
                    .await
                    .err()
                    .expect("escaping symlink must fail");
                assert_eq!(err, err_existing);
                assert!(!err.contains("secret.xlsx"));
            }
            let save_via_dir_link = server
                .workbook_save_copy(Parameters(SaveCopyParams {
                    session_id: "wb-00000001".to_string(),
                    path: dir_link.join("out.xlsx").to_string_lossy().into_owned(),
                }))
                .await
                .err()
                .expect("save through escaping dir symlink must fail");
            assert_eq!(save_via_dir_link, err_existing);
        }
    }

    #[tokio::test]
    async fn rejects_dos_reserved_names_and_trailing_spaces_or_dots() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("source.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;

        for bad_name in [
            "CON.xlsx",
            "NUL.xlsx",
            "com1.xlsx",
            "LPT9.xlsm",
            "PRN.xlsx",
            "AUX.xlsx",
            "CONIN$.xlsx",
            "CONOUT$.xlsx",
            "conin$.xlsx",
            "COM\u{00B9}.xlsx",
            "lpt\u{00B3}.xlsx",
            "bad .xlsx",
            "bad.xlsx ",
            "bad.xlsx.",
        ] {
            let candidate = root.path().join(bad_name);
            let open_err = server
                .workbook_open(Parameters(OpenWorkbookParams {
                    path: candidate.to_string_lossy().into_owned(),
                }))
                .await
                .err()
                .unwrap_or_else(|| panic!("expected open rejection for {bad_name}"));
            assert!(
                open_err.starts_with("RXLS_MCP_INVALID_PATH:"),
                "{bad_name}: got {open_err}"
            );
            let save_err = server
                .workbook_save_copy(Parameters(SaveCopyParams {
                    session_id: opened.session.session_id.clone(),
                    path: candidate.to_string_lossy().into_owned(),
                }))
                .await
                .err()
                .unwrap_or_else(|| panic!("expected save rejection for {bad_name}"));
            assert!(
                save_err.starts_with("RXLS_MCP_INVALID_PATH:"),
                "{bad_name}: got {save_err}"
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn matches_windows_roots_case_insensitively() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("CaseTest.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let toggled = source.to_string_lossy().to_ascii_lowercase();
        let opened = server
            .workbook_open(Parameters(OpenWorkbookParams { path: toggled }))
            .await
            .expect("case-differing path inside Windows root should open")
            .0;
        assert_eq!(opened.session.format, "xlsx");
    }

    #[tokio::test]
    async fn session_limit_fails_fast_before_parsing_and_under_concurrency() {
        let root = TempDir::new().unwrap();
        let valid = root.path().join("valid.xlsx");
        write_sample_xlsx(&valid);
        let corrupt = root.path().join("corrupt.xlsx");
        fs::write(&corrupt, b"not a valid zip or workbook").unwrap();
        let server = server_for(&root);

        // Fill all MAX_SESSIONS slots.
        for _ in 0..MAX_SESSIONS {
            open_sample(&server, &valid).await;
        }
        // A 5th open of a corrupt file MUST fail with RXLS_MCP_SESSION_LIMIT
        // before attempting to parse it (which would yield RXLS_MCP_OPEN_FAILED).
        let err = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: corrupt.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("5th session must hit limit");
        assert!(
            err.starts_with("RXLS_MCP_SESSION_LIMIT:"),
            "expected fast session-limit rejection before parse, got: {err}"
        );

        // Concurrent pipelined burst on a fresh server must admit at most MAX_SESSIONS
        // and leave zero leaked pending counters.
        let concurrent_server = server_for(&root);
        let mut handles = Vec::new();
        for _ in 0..16 {
            let srv = concurrent_server.clone();
            let path = valid.to_string_lossy().into_owned();
            handles.push(tokio::spawn(async move {
                srv.workbook_open(Parameters(OpenWorkbookParams { path }))
                    .await
            }));
        }
        let mut successes = 0usize;
        let mut limit_errors = 0usize;
        for handle in handles {
            match handle.await.unwrap() {
                Ok(_) => successes += 1,
                Err(message) => {
                    assert!(
                        message.starts_with("RXLS_MCP_SESSION_LIMIT:"),
                        "unexpected concurrent open error: {message}"
                    );
                    limit_errors += 1;
                }
            }
        }
        assert_eq!(successes, MAX_SESSIONS);
        assert_eq!(limit_errors, 16 - MAX_SESSIONS);
        let state = concurrent_server.state().unwrap();
        assert_eq!(state.sessions.len(), MAX_SESSIONS);
        assert_eq!(state.pending_opens, 0);
        assert_eq!(state.pending_bytes, 0);
    }

    #[tokio::test]
    async fn save_copy_handles_long_filenames_and_hard_link_fallback_without_overwrite() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("source.xlsx");
        write_sample_xlsx(&source);
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;

        // Long filename (230 bytes) would overflow a 255-byte NAME_MAX if the
        // temporary filename embedded the full destination name.
        let long_name = format!("{}.xlsx", "a".repeat(225));
        let long_dest = root.path().join(&long_name);
        let saved = server
            .workbook_save_copy(Parameters(SaveCopyParams {
                session_id: opened.session.session_id.clone(),
                path: long_dest.to_string_lossy().into_owned(),
            }))
            .await
            .expect("long destination filename should save")
            .0;
        assert!(saved.bytes > 0);
        let reopened = Spreadsheet::open(&fs::read(&long_dest).unwrap()).unwrap();
        assert_eq!(reopened.workbook().sheets.len(), 1);

        // Simulate hard_link Unsupported -> falls back to create_new(true).
        let fallback_dest = root.path().join("fallback.xlsx");
        let payload = b"rxls fallback payload";
        publish_new_file_with_linker(&fallback_dest, payload, |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "hard links unsupported",
            ))
        })
        .expect("unsupported hard_link should fall back to create_new");
        assert_eq!(fs::read(&fallback_dest).unwrap(), payload);

        // Fallback MUST still fail closed if destination already exists.
        let err = publish_new_file_with_linker(&fallback_dest, b"overwrite", |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "hard links denied",
            ))
        })
        .expect_err("fallback must reject existing destination");
        assert!(err.starts_with("RXLS_MCP_DESTINATION_EXISTS:"));
        assert_eq!(fs::read(&fallback_dest).unwrap(), payload);

        // Primary AlreadyExists MUST fail closed without overwriting.
        let err = publish_new_file_with_linker(&fallback_dest, b"overwrite", |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "already exists",
            ))
        })
        .expect_err("AlreadyExists must fail closed");
        assert!(err.starts_with("RXLS_MCP_DESTINATION_EXISTS:"));
        assert_eq!(fs::read(&fallback_dest).unwrap(), payload);
    }

    #[tokio::test]
    async fn rejects_macro_enabled_package_disguised_as_xlsx() {
        let root = TempDir::new().unwrap();
        let disguised = root.path().join("disguised.xlsx");
        fs::write(&disguised, macro_fixture()).unwrap();
        let server = server_for(&root);
        let err = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: disguised.to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("macro package with .xlsx extension must be rejected");
        assert!(
            err.starts_with("RXLS_MCP_FORMAT_MISMATCH:"),
            "expected format mismatch, got: {err}"
        );
    }

    #[tokio::test]
    async fn clear_cell_edit_clears_values_recalculates_and_rolls_back_atomically() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("clear.xlsx");
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_number(0, 0, 10.0);
        sheet.write_number(0, 1, 5.0);
        sheet.write_formula(0, 2, "A1+B1", 15.0);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        let id = opened.session.session_id;

        // Clear A1 with recalculate: true -> C1 updates from 15 to 5.
        let edited = server
            .workbook_set_cells(Parameters(SetCellsParams {
                session_id: id.clone(),
                sheet: "Data".to_string(),
                edits: vec![CellEdit::Clear {
                    cell: "A1".to_string(),
                }],
                recalculate: true,
            }))
            .await
            .expect("clear cell with recalculation")
            .0;
        assert_eq!(edited.applied_edits, 1);
        assert_eq!(edited.recalculation.unwrap().computed_cells, 1);
        let read = server
            .workbook_read_range(Parameters(ReadRangeParams {
                session_id: id.clone(),
                sheet: "Data".to_string(),
                range: "A1:C1".to_string(),
                skip_empty: None,
            }))
            .unwrap()
            .0;
        assert!(read.rows[0][0].value.is_none());
        assert!(matches!(
            &read.rows[0][2].value,
            Some(TypedCell::Formula { cached, .. })
                if matches!(**cached, TypedCell::Number { value } if value == 5.0)
        ));

        // Failed batch containing a Clear must roll back cleanly.
        let before = session_snapshot(&server, &id);
        let err = server
            .workbook_set_cells(Parameters(SetCellsParams {
                session_id: id.clone(),
                sheet: "Data".to_string(),
                edits: vec![
                    CellEdit::Clear {
                        cell: "B1".to_string(),
                    },
                    CellEdit::Set {
                        cell: "B2".to_string(),
                        value: InputValue::Error("#NOT_AN_ERROR".to_string()),
                    },
                ],
                recalculate: false,
            }))
            .await
            .err()
            .expect("invalid batch must fail");
        assert!(err.starts_with("RXLS_MCP_INVALID_ERROR:"));
        assert_eq!(session_snapshot(&server, &id), before);
    }

    #[tokio::test]
    async fn compare_size_truncation_stops_deterministically_without_holes() {
        let root = TempDir::new().unwrap();
        let left_path = root.path().join("hole-left.xlsx");
        let right_path = root.path().join("hole-right.xlsx");
        let mut left_wb = rxls::Workbook::new();
        let mut right_wb = rxls::Workbook::new();
        let ls = left_wb.add_sheet("Data");
        let rs = right_wb.add_sheet("Data");
        let big = "x".repeat(25_000);
        for row in 0..15u32 {
            ls.write_string(row, 0, format!("L-{row:02}-{big}"));
            rs.write_string(row, 0, format!("R-{row:02}-{big}"));
        }
        // Row 15 (A16) is a tiny difference that would fit in remaining budget if
        // the loop kept skipping oversized entries instead of stopping detail collection.
        ls.write_string(15, 0, "tiny-left");
        rs.write_string(15, 0, "tiny-right");
        fs::write(&left_path, left_wb.to_xlsx_checked().unwrap()).unwrap();
        fs::write(&right_path, right_wb.to_xlsx_checked().unwrap()).unwrap();

        let server = server_for(&root);
        let left = open_sample(&server, &left_path).await;
        let right = open_sample(&server, &right_path).await;
        let compared = server
            .workbook_compare(Parameters(CompareWorkbooksParams {
                left_session_id: left.session.session_id,
                left_sheet: "Data".to_string(),
                right_session_id: right.session.session_id,
                right_sheet: "Data".to_string(),
                range: "A1:A16".to_string(),
            }))
            .expect("compare with size truncation")
            .0;
        assert_eq!(compared.difference_count, 16);
        assert!(compared.truncated_by_size);
        assert!(!compared.truncated_by_count);
        assert!(compared.returned_differences < 15);
        // Returned differences must be a strict contiguous prefix A1..Ak without A16.
        for (idx, diff) in compared.differences.iter().enumerate() {
            assert_eq!(diff.row, (idx + 1) as u32, "hole detected at index {idx}");
            assert_ne!(diff.address, "A16");
        }
    }

    #[tokio::test]
    async fn read_range_skip_empty_avoids_dense_empty_cell_expansion() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("sparse.xlsx");
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_string(0, 0, "top-left");
        sheet.write_number(999, 9, 42.0);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();
        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;

        let sparse = server
            .workbook_read_range(Parameters(ReadRangeParams {
                session_id: opened.session.session_id.clone(),
                sheet: "Data".to_string(),
                range: "A1:J1000".to_string(),
                skip_empty: Some(true),
            }))
            .expect("sparse read of 10,000-cell range should succeed")
            .0;
        assert_eq!(sparse.cell_count, 2);
        assert_eq!(sparse.rows.len(), 2);
        assert_eq!(sparse.rows[0].len(), 1);
        assert_eq!(sparse.rows[0][0].address, "A1");
        assert_eq!(sparse.rows[1].len(), 1);
        assert_eq!(sparse.rows[1][0].address, "J1000");

        // Default (skip_empty omitted) remains dense and backward compatible.
        let dense = server
            .workbook_read_range(Parameters(ReadRangeParams {
                session_id: opened.session.session_id,
                sheet: "Data".to_string(),
                range: "A1:B2".to_string(),
                skip_empty: None,
            }))
            .expect("dense default read")
            .0;
        assert_eq!(dense.cell_count, 4);
        assert_eq!(dense.rows.len(), 2);
        assert_eq!(dense.rows[0].len(), 2);
        assert!(dense.rows[0][1].value.is_none());
    }

    #[test]
    fn preflight_symlinks_blocks_unc_device_intermediate_escapes_and_long_chains() {
        let root = TempDir::new().unwrap();
        let server = server_for(&root);
        let canonical_root = server.config.roots()[0].clone();

        // B1: symlink/junction inside an allowed root pointing to UNC/device/verbatim
        // must be rejected BEFORE fs::canonicalize can dereference it.
        #[cfg(windows)]
        {
            let sep = "\\";
            let fsep = "/";
            for raw_target in [
                format!("{sep}{sep}attacker{sep}share{sep}invoice.xlsx"),
                format!("{fsep}{fsep}attacker{fsep}share{fsep}invoice.xlsx"),
                format!("{sep}{sep}?{sep}UNC{sep}attacker{sep}share{sep}invoice.xlsx"),
                format!("{sep}{sep}.{sep}pipe{sep}evil"),
                format!("{sep}{sep}?{sep}globalroot{sep}evil.xlsx"),
            ] {
                let link_path = canonical_root.join("invoice.xlsx");
                let err = server
                    .preflight_symlinks_with(&link_path, |probe| {
                        if paths_equal_platform(probe, &link_path) {
                            LinkProbe::Link(PathBuf::from(&raw_target))
                        } else {
                            LinkProbe::NotLink
                        }
                    })
                    .expect_err("UNC/device symlink target inside root must be rejected");
                assert!(
                    err.starts_with("RXLS_MCP_INVALID_PATH:"),
                    "target {raw_target}: got {err}"
                );
            }
        }

        // B3 part 1: intermediate symlink resets cursor to the resolved target so a
        // subsequent relative symlink escaping the root is caught identically whether
        // the outside target exists or not.
        let link_up = canonical_root.join("a").join("b").join("link_up");
        let escape_link = canonical_root.join("escape");
        let requested = link_up.join("escape");
        let err = server
            .preflight_symlinks_with(&requested, |probe| {
                if paths_equal_platform(probe, &link_up) {
                    LinkProbe::Link(canonical_root.clone())
                } else if paths_equal_platform(probe, &escape_link) {
                    LinkProbe::Link(PathBuf::from("../outside/target.xlsx"))
                } else {
                    LinkProbe::NotLink
                }
            })
            .expect_err("chained intermediate symlink escaping root must fail");
        assert_eq!(err, outside_root_error());

        // B3 part 2: symlink chains exceeding MAX_SYMLINK_HOPS (including loops) must
        // fail closed with RXLS_MCP_PATH_OUTSIDE_ROOT rather than returning Ok/NotFound.
        let loop_a = canonical_root.join("loop_a");
        let loop_b = canonical_root.join("loop_b");
        let err = server
            .preflight_symlinks_with(&loop_a, |probe| {
                if paths_equal_platform(probe, &loop_a) {
                    LinkProbe::Link(PathBuf::from("loop_b"))
                } else if paths_equal_platform(probe, &loop_b) {
                    LinkProbe::Link(PathBuf::from("loop_a"))
                } else {
                    LinkProbe::NotLink
                }
            })
            .expect_err("exceeding symlink hop limit must fail closed");
        assert_eq!(err, outside_root_error());

        // A valid internal symlink chain inside the root resolves cleanly.
        let alias = canonical_root.join("alias.xlsx");
        let real = canonical_root.join("sub").join("real.xlsx");
        let resolved = server
            .preflight_symlinks_with(&alias, |probe| {
                if paths_equal_platform(probe, &alias) {
                    LinkProbe::Link(PathBuf::from("sub/real.xlsx"))
                } else {
                    LinkProbe::NotLink
                }
            })
            .expect("internal symlink within root should resolve");
        assert!(paths_equal_platform(&resolved, &real));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_chained_intermediate_and_deep_symlinks_have_no_existence_oracle() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let server = server_for(&root);
        let canonical_root = server.config.roots()[0].clone();

        fs::create_dir_all(root.path().join("a").join("b")).unwrap();
        let link_up = root.path().join("a").join("b").join("link_up");
        symlink(&canonical_root, &link_up).unwrap();

        // /root/escape -> ../<outside_name>/target.xlsx
        let outside_name = outside.path().file_name().unwrap();
        let escape_existing = root.path().join("escape_existing");
        let escape_missing = root.path().join("escape_missing");
        let outside_target = outside.path().join("exists.xlsx");
        write_sample_xlsx(&outside_target);
        symlink(
            PathBuf::from("..").join(outside_name).join("exists.xlsx"),
            &escape_existing,
        )
        .unwrap();
        symlink(
            PathBuf::from("..").join(outside_name).join("missing.xlsx"),
            &escape_missing,
        )
        .unwrap();

        let err_existing = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: link_up
                    .join("escape_existing")
                    .to_string_lossy()
                    .into_owned(),
            }))
            .await
            .err()
            .expect("existing escaped target via intermediate link must fail");
        let err_missing = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: link_up
                    .join("escape_missing")
                    .to_string_lossy()
                    .into_owned(),
            }))
            .await
            .err()
            .expect("missing escaped target via intermediate link must fail");
        assert_eq!(err_existing, outside_root_error());
        assert_eq!(err_missing, outside_root_error());

        // >40-hop chain fails closed with RXLS_MCP_PATH_OUTSIDE_ROOT.
        for idx in 0..=MAX_SYMLINK_HOPS {
            let link = root.path().join(format!("hop_{idx}"));
            let next = format!("hop_{}", idx + 1);
            symlink(next, &link).unwrap();
        }
        let err_hops = server
            .workbook_open(Parameters(OpenWorkbookParams {
                path: root.path().join("hop_0").to_string_lossy().into_owned(),
            }))
            .await
            .err()
            .expect("excessive symlink chain must fail closed");
        assert_eq!(err_hops, outside_root_error());
    }

    #[test]
    fn macos_case_check_rejects_case_sensitive_sibling_and_accepts_same_inode() {
        let root = Path::new("/Volumes/CS/root");
        let exact = Path::new("/Volumes/CS/root/book.xlsx");
        let sibling_case = Path::new("/Volumes/CS/ROOT/book.xlsx");
        let unrelated = Path::new("/Volumes/CS/other/book.xlsx");

        // Exact case match succeeds without even consulting inode equality.
        assert!(path_starts_with_macos_case_check(exact, root, |_, _| {
            panic!("exact case match should not require inode check");
        }));
        // Unrelated prefix fails without consulting inode equality.
        assert!(!path_starts_with_macos_case_check(
            unrelated,
            root,
            |_, _| {
                panic!("unrelated prefix should not require inode check");
            }
        ));
        // Case-sensitive APFS sibling (different inode) MUST fail closed.
        assert!(!path_starts_with_macos_case_check(
            sibling_case,
            root,
            |prefix, allowed| {
                assert_eq!(prefix, Path::new("/Volumes/CS/ROOT"));
                assert_eq!(allowed, root);
                false
            }
        ));
        // Case-insensitive APFS alias (exact same inode) is accepted.
        assert!(path_starts_with_macos_case_check(
            sibling_case,
            root,
            |prefix, allowed| {
                assert_eq!(prefix, Path::new("/Volumes/CS/ROOT"));
                assert_eq!(allowed, root);
                true
            }
        ));
    }

    #[tokio::test]
    async fn rejects_single_cell_edits_and_clears_inside_merged_ranges() {
        let root = TempDir::new().unwrap();
        let source = root.path().join("merged.xlsx");
        let mut workbook = rxls::Workbook::new();
        let sheet = workbook.add_sheet("Data");
        sheet.write_string(0, 0, "header");
        sheet.merge(0, 0, 1, 1);
        fs::write(&source, workbook.to_xlsx_checked().unwrap()).unwrap();

        let server = server_for(&root);
        let opened = open_sample(&server, &source).await;
        let id = opened.session.session_id;
        let before = session_snapshot(&server, &id);

        // Editing or clearing a merged interior cell (B1, A2, B2) must fail atomically.
        for interior in ["B1", "A2", "B2"] {
            let set_err = server
                .workbook_set_cells(Parameters(SetCellsParams {
                    session_id: id.clone(),
                    sheet: "Data".to_string(),
                    edits: vec![CellEdit::Set {
                        cell: interior.to_string(),
                        value: InputValue::Text("hidden".to_string()),
                    }],
                    recalculate: false,
                }))
                .await
                .err()
                .expect("merged interior set must fail");
            assert!(
                set_err.starts_with("RXLS_MCP_EDIT_FAILED:"),
                "{interior}: {set_err}"
            );
            assert_eq!(session_snapshot(&server, &id), before);

            let clear_err = server
                .workbook_set_cells(Parameters(SetCellsParams {
                    session_id: id.clone(),
                    sheet: "Data".to_string(),
                    edits: vec![CellEdit::Clear {
                        cell: interior.to_string(),
                    }],
                    recalculate: false,
                }))
                .await
                .err()
                .expect("merged interior clear must fail");
            assert!(
                clear_err.starts_with("RXLS_MCP_EDIT_FAILED:"),
                "{interior}: {clear_err}"
            );
            assert_eq!(session_snapshot(&server, &id), before);
        }

        // Editing the top-left anchor cell (A1) remains allowed.
        let ok = server
            .workbook_set_cells(Parameters(SetCellsParams {
                session_id: id,
                sheet: "Data".to_string(),
                edits: vec![CellEdit::Set {
                    cell: "A1".to_string(),
                    value: InputValue::Text("updated header".to_string()),
                }],
                recalculate: false,
            }))
            .await
            .expect("merged range anchor A1 must remain editable")
            .0;
        assert_eq!(ok.applied_edits, 1);
    }
}
