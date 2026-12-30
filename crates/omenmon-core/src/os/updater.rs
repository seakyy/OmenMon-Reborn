//! Audited, zero-telemetry Windows WinHTTP GitHub Releases auto-updater.
//!
//! Security & privacy invariants:
//! - This module is the **only** file in the entire workspace permitted to call WinHTTP.
//! - `NetworkPolicy { offline_mode: true }` is checked as the first statement of both
//!   `UpdaterService` operations and `WinHttpUpdateTransport::get_bytes` — zero WinHTTP
//!   handles are ever opened when Offline Mode is enabled.
//! - Every initial URL and every HTTP redirect `Location` target is validated against a
//!   strict HTTPS-only, default-port-only, exact-host allowlist for `seakyy/OmenMon-Reborn`.
//! - Every downloaded executable is verified against `SHA256SUMS.txt` using Windows CNG
//!   SHA-256 (`crate::os::sha256`) in constant time, checked for PE `"MZ"` magic and minimum
//!   size, staged to disk with flush+sync, and swapped atomically via `MoveFileExW` with
//!   automatic rollback. User configuration files (`OmenMon.xml`, `OmenMon-AutoCal.xml`,
//!   and fan profiles) are never touched.

use crate::config::AppConfig;
use crate::error::OmenError;
use crate::os::security::{
    AuthenticodeStatus, create_private_directory, verify_authenticode_signature,
};
use crate::os::sha256;
use serde::Deserialize;
use std::cmp::Ordering as CmpOrdering;
use std::collections::HashMap;
use std::ffi::{OsStr, c_void};
use std::fmt;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_SECURE_PROTOCOLS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_FLAG_NUMBER64,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::{PCWSTR, w};

pub const GITHUB_REPO_OWNER: &str = "seakyy";
pub const GITHUB_REPO_NAME: &str = "OmenMon-Reborn";
pub const GITHUB_API_LATEST_URL: &str =
    "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest";
pub const GITHUB_API_RELEASES_URL: &str =
    "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases?per_page=10";

pub const MAX_API_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
pub const MAX_BINARY_ASSET_BYTES: usize = 64 * 1024 * 1024;
pub const MIN_PE_BINARY_BYTES: usize = 64 * 1024;
pub const MAX_REDIRECTS: usize = 5;

pub const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
pub const GUI_BINARY_ASSET_NAME: &str = "omenmon-gui.exe";
pub const CLI_BINARY_ASSET_NAME: &str = "omenmon.exe";

const STATIC_USER_AGENT: &str = concat!("OmenMon-Reborn/", env!("CARGO_PKG_VERSION"));
const ALLOWED_API_PREFIX: &str = "/repos/seakyy/OmenMon-Reborn/releases";
const ALLOWED_GITHUB_PREFIX: &str = "/seakyy/OmenMon-Reborn/releases/";
const MAX_REDIRECT_HEADER_BYTES: u32 = 16 * 1024;
const READ_CHUNK_SIZE: usize = 64 * 1024;

static UPDATE_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    #[error("Offline Mode is enabled; all outbound network access is blocked")]
    OfflineModeEnabled,
    #[error("Invalid update URL: {0}")]
    InvalidUrl(String),
    #[error("Host or path not allowed by update allowlist: {0}")]
    HostNotAllowed(String),
    #[error("Exceeded maximum redirect limit ({MAX_REDIRECTS})")]
    RedirectLimitExceeded,
    #[error("Unexpected HTTP status {0}")]
    HttpStatus(u16),
    #[error("Response exceeded safety size limit ({0} bytes)")]
    ResponseTooLarge(usize),
    #[error("Update operation was cancelled")]
    Cancelled,
    #[error("Network error: {0}")]
    Network(String),
    #[error("Failed to parse update metadata: {0}")]
    Parse(String),
    #[error("Release is missing required SHA256SUMS.txt checksum manifest")]
    MissingChecksums,
    #[error("SHA-256 checksum mismatch for '{file}' (expected {expected}, got {actual})")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("Authenticode signature verification failed: {0}")]
    SignatureVerificationFailed(String),
    #[error("Release is missing required asset '{0}'")]
    MissingAsset(String),
    #[error("Installation directory is not writable: {0}")]
    InstallNotWritable(String),
    #[error("Filesystem I/O error: {0}")]
    Io(String),
}

impl From<UpdateError> for OmenError {
    fn from(err: UpdateError) -> Self {
        Self::Update(err.to_string())
    }
}

/// Network access policy enforced before every WinHTTP call and update stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkPolicy {
    pub offline_mode: bool,
}

impl NetworkPolicy {
    pub const OFFLINE: Self = Self { offline_mode: true };
    pub const ONLINE: Self = Self {
        offline_mode: false,
    };

    pub const fn from_config(cfg: &AppConfig) -> Self {
        Self {
            offline_mode: cfg.network_offline_mode,
        }
    }
}

/// SemVer 2.0.0 pre-release identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreReleaseId {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PreReleaseId {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // SemVer 2.0.0 §11.4.3: numeric identifiers always have lower precedence
            // than non-numeric identifiers.
            (Self::Numeric(_), Self::AlphaNumeric(_)) => CmpOrdering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => CmpOrdering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreReleaseId {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreReleaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{}", n),
            Self::AlphaNumeric(s) => f.write_str(s),
        }
    }
}

/// SemVer 2.0.0 version with full pre-release precedence ordering.
///
/// Build metadata (`+...`) is validated during parsing and ignored for precedence
/// and equality per SemVer 2.0.0 §10.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreReleaseId>,
}

impl SemVer {
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let s = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);

        let (without_build, build_opt) = match s.split_once('+') {
            Some((left, build)) => (left, Some(build)),
            None => (s, None),
        };

        if let Some(build) = build_opt {
            if build.is_empty() {
                return None;
            }
            for id in build.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
            }
        }

        let (core, pre_opt) = match without_build.split_once('-') {
            Some((left, pre)) => (left, Some(pre)),
            None => (without_build, None),
        };

        let mut core_parts = core.split('.');
        let major = parse_semver_numeric(core_parts.next()?)?;
        let minor = parse_semver_numeric(core_parts.next()?)?;
        let patch = parse_semver_numeric(core_parts.next()?)?;
        if core_parts.next().is_some() {
            return None;
        }

        let mut pre = Vec::new();
        if let Some(pre_str) = pre_opt {
            if pre_str.is_empty() {
                return None;
            }
            for id in pre_str.split('.') {
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if id.bytes().all(|b| b.is_ascii_digit()) {
                    pre.push(PreReleaseId::Numeric(parse_semver_numeric(id)?));
                } else {
                    pre.push(PreReleaseId::AlphaNumeric(id.to_string()));
                }
            }
        }

        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

fn parse_semver_numeric(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<u64>().ok()
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            CmpOrdering::Equal => {}
            ord => return ord,
        }

        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => CmpOrdering::Equal,
            // SemVer 2.0.0 §11.3: normal release has higher precedence than pre-release.
            (true, false) => CmpOrdering::Greater,
            (false, true) => CmpOrdering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                    match a.cmp(b) {
                        CmpOrdering::Equal => continue,
                        ord => return ord,
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            f.write_str("-")?;
            for (idx, id) in self.pre.iter().enumerate() {
                if idx > 0 {
                    f.write_str(".")?;
                }
                write!(f, "{}", id)?;
            }
        }
        Ok(())
    }
}

/// Validated, allowlisted HTTPS URL parsed for WinHTTP execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpsUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
    pub raw: String,
}

/// Validates that `url` is strictly HTTPS on default port 443, free of userinfo,
/// control characters, whitespace, or path traversal, and targets an explicitly
/// allowlisted GitHub Releases host and repository path.
pub fn validate_update_url(url: &str) -> std::result::Result<ParsedHttpsUrl, UpdateError> {
    if url.is_empty() {
        return Err(UpdateError::InvalidUrl("URL must not be empty".into()));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(UpdateError::InvalidUrl(
            "URL must not contain whitespace or control characters".into(),
        ));
    }

    let scheme_prefix = url
        .get(..8)
        .ok_or_else(|| UpdateError::InvalidUrl("URL must use https:// scheme".into()))?;
    if !scheme_prefix.eq_ignore_ascii_case("https://") {
        return Err(UpdateError::InvalidUrl(
            "Only https:// URLs are permitted for updates".into(),
        ));
    }

    let rest = &url[8..];
    if rest.is_empty() {
        return Err(UpdateError::InvalidUrl("Missing host in URL".into()));
    }

    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let remainder = &rest[auth_end..];

    if authority.is_empty() {
        return Err(UpdateError::InvalidUrl("Missing host in URL".into()));
    }
    if authority.contains('@') {
        return Err(UpdateError::InvalidUrl(
            "Userinfo (@) is not permitted in update URLs".into(),
        ));
    }
    if authority.contains('\\') || authority.contains('[') || authority.contains(']') {
        return Err(UpdateError::InvalidUrl(
            "Invalid characters in URL authority".into(),
        ));
    }

    let (host_part, port) = if let Some((h, p)) = authority.split_once(':') {
        if p != "443" {
            return Err(UpdateError::InvalidUrl(format!(
                "Non-default port ':{}' is not permitted",
                p
            )));
        }
        (h, INTERNET_DEFAULT_HTTPS_PORT)
    } else {
        (authority, INTERNET_DEFAULT_HTTPS_PORT)
    };

    if host_part.is_empty()
        || !host_part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(UpdateError::InvalidUrl(format!(
            "Invalid hostname '{}'",
            host_part
        )));
    }
    let host = host_part.to_ascii_lowercase();

    // Strip any fragment (`#...`) from the HTTP request target while ensuring path starts with '/'.
    let path_and_query = match remainder.split_once('#') {
        Some((pq, _)) => pq,
        None => remainder,
    };
    if !path_and_query.starts_with('/') {
        return Err(UpdateError::InvalidUrl(
            "Update URL must specify an absolute path starting with '/'".into(),
        ));
    }

    let path_only = match path_and_query.split_once('?') {
        Some((p, _)) => p,
        None => path_and_query,
    };
    if path_only.contains('\\') || has_unsafe_path_segment(path_only) {
        return Err(UpdateError::InvalidUrl(
            "URL path contains forbidden traversal or backslash sequence".into(),
        ));
    }

    match host.as_str() {
        "api.github.com" => {
            if !path_matches_prefix_boundary(path_only, ALLOWED_API_PREFIX) {
                return Err(UpdateError::HostNotAllowed(format!(
                    "{}{}",
                    host, path_only
                )));
            }
        }
        "github.com" => {
            if !path_only.starts_with(ALLOWED_GITHUB_PREFIX)
                || path_only.len() <= ALLOWED_GITHUB_PREFIX.len()
            {
                return Err(UpdateError::HostNotAllowed(format!(
                    "{}{}",
                    host, path_only
                )));
            }
        }
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" => {
            if path_only.len() <= 1 {
                return Err(UpdateError::InvalidUrl(
                    "Release asset download URL is missing object path".into(),
                ));
            }
        }
        _ => {
            return Err(UpdateError::HostNotAllowed(host));
        }
    }

    Ok(ParsedHttpsUrl {
        host,
        port,
        path_and_query: path_and_query.to_string(),
        raw: url.to_string(),
    })
}

fn path_matches_prefix_boundary(path: &str, prefix: &str) -> bool {
    if let Some(rest) = path.strip_prefix(prefix) {
        rest.is_empty() || rest.starts_with('/')
    } else {
        false
    }
}

fn has_unsafe_path_segment(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return true;
    }
    path.split('/').any(|seg| seg == "." || seg == "..")
}

/// Resolves an HTTP `Location` redirect header against `current` and strictly validates
/// the resulting target against [`validate_update_url`].
pub fn resolve_redirect_url(
    current: &ParsedHttpsUrl,
    location: &str,
) -> std::result::Result<ParsedHttpsUrl, UpdateError> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err(UpdateError::InvalidUrl(
            "HTTP redirect Location header is empty".into(),
        ));
    }
    // Reject protocol-relative redirects (`//evil.com/...`) explicitly.
    if loc.starts_with("//") {
        return Err(UpdateError::InvalidUrl(
            "Protocol-relative redirect URLs are not permitted".into(),
        ));
    }
    let candidate = if loc.starts_with('/') {
        format!("https://{}{}", current.host, loc)
    } else {
        loc.to_string()
    };
    validate_update_url(&candidate)
}

/// Parses a standard `SHA256SUMS.txt` file (`<64-hex>  [*]<filename>` per line).
///
/// Handles optional UTF-8 BOM and LF/CRLF line endings. Rejects malformed lines,
/// invalid filenames containing path separators or traversal, empty manifests, and
/// conflicting duplicate filenames.
pub fn parse_sha256sums(
    content: &str,
) -> std::result::Result<HashMap<String, String>, UpdateError> {
    let body = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let mut map: HashMap<String, String> = HashMap::new();
    let mut seen_lower: HashMap<String, String> = HashMap::new();

    for (idx, raw_line) in body.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches([' ', '\t']);
        if line.is_empty() {
            continue;
        }
        if line.len() < 66 {
            return Err(UpdateError::Parse(format!(
                "Malformed SHA256SUMS line {}: too short",
                line_no
            )));
        }

        let (hex_part, rest) = line
            .split_at_checked(64)
            .ok_or_else(|| UpdateError::Parse(format!("Malformed SHA256SUMS line {}", line_no)))?;
        if !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UpdateError::Parse(format!(
                "Invalid SHA-256 hex digest on line {}",
                line_no
            )));
        }

        let Some(first_sep) = rest.as_bytes().first().copied() else {
            return Err(UpdateError::Parse(format!(
                "Missing separator on SHA256SUMS line {}",
                line_no
            )));
        };
        if first_sep != b' ' && first_sep != b'\t' {
            return Err(UpdateError::Parse(format!(
                "Expected whitespace after digest on SHA256SUMS line {}",
                line_no
            )));
        }

        let after_ws = rest.trim_start_matches([' ', '\t']);
        let filename = after_ws.strip_prefix('*').unwrap_or(after_ws);
        if filename.is_empty()
            || filename.chars().any(|c| c.is_control())
            || filename.contains('/')
            || filename.contains('\\')
            || filename == "."
            || filename == ".."
        {
            return Err(UpdateError::Parse(format!(
                "Invalid filename '{}' on SHA256SUMS line {}",
                filename, line_no
            )));
        }

        let digest_lower = hex_part.to_ascii_lowercase();
        let key_lower = filename.to_ascii_lowercase();
        if let Some(prev) = seen_lower.get(&key_lower) {
            if prev != &digest_lower {
                return Err(UpdateError::Parse(format!(
                    "Conflicting duplicate SHA256SUMS entry for '{}'",
                    filename
                )));
            }
            continue;
        }
        seen_lower.insert(key_lower, digest_lower.clone());
        map.insert(filename.to_string(), digest_lower);
    }

    if map.is_empty() {
        return Err(UpdateError::Parse(
            "SHA256SUMS.txt contains no valid checksum entries".into(),
        ));
    }

    Ok(map)
}

/// Returns `true` when an automatic startup/background update check is allowed and due.
pub fn should_auto_check(cfg: &AppConfig, now_unix: u64) -> bool {
    if cfg.network_offline_mode || !cfg.auto_update_enabled {
        return false;
    }
    if cfg.auto_update_interval_hours == 0 {
        return true;
    }
    let interval_secs = u64::from(cfg.auto_update_interval_hours).saturating_mul(3600);
    now_unix.saturating_sub(cfg.auto_update_last_check_unix) >= interval_secs
}

/// Returns the current Unix timestamp in seconds (0 if system clock predates epoch).
pub fn current_unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Abstract HTTPS transport for GitHub Releases metadata and binary assets.
pub trait UpdateTransport: Send + Sync {
    fn get_bytes(
        &self,
        url: &str,
        accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<Vec<u8>, UpdateError>;
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn from_raw(raw: *mut c_void, context: &str) -> std::result::Result<Self, UpdateError> {
        if raw.is_null() {
            let code = unsafe { GetLastError().0 };
            return Err(UpdateError::Network(format!(
                "{} failed (Win32 error {})",
                context, code
            )));
        }
        Ok(Self(raw))
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn to_wide_path_null(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Audited Win32 WinHTTP transport with strict offline gate, TLS 1.2/1.3 enforcement,
/// static zero-telemetry User-Agent, and manual allowlist-checked redirect handling.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinHttpUpdateTransport;

impl WinHttpUpdateTransport {
    pub const fn new() -> Self {
        Self
    }

    fn query_status_code(request: &WinHttpHandle) -> std::result::Result<u16, UpdateError> {
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                std::ptr::null_mut(),
            )
            .map_err(|e| {
                UpdateError::Network(format!("WinHttpQueryHeaders(STATUS_CODE) failed: {}", e))
            })?;
        }
        Ok(status as u16)
    }

    fn query_content_length(request: &WinHttpHandle) -> Option<u64> {
        let mut len64: u64 = 0;
        let mut size = std::mem::size_of::<u64>() as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                PCWSTR::null(),
                Some((&mut len64 as *mut u64).cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        };
        if ok.is_ok() {
            return Some(len64);
        }
        None
    }

    fn query_location_header(request: &WinHttpHandle) -> std::result::Result<String, UpdateError> {
        let mut byte_len: u32 = 0;
        let first = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                None,
                &mut byte_len,
                std::ptr::null_mut(),
            )
        };
        if first.is_ok() || byte_len == 0 {
            return Err(UpdateError::InvalidUrl(
                "HTTP redirect missing Location header".into(),
            ));
        }
        let last_err = unsafe { GetLastError() };
        if last_err != ERROR_INSUFFICIENT_BUFFER {
            return Err(UpdateError::Network(format!(
                "WinHttpQueryHeaders(LOCATION) failed (Win32 error {})",
                last_err.0
            )));
        }
        if byte_len > MAX_REDIRECT_HEADER_BYTES {
            return Err(UpdateError::InvalidUrl(
                "Redirect Location header exceeds safety limit".into(),
            ));
        }

        let wide_cap = (byte_len as usize).div_ceil(2);
        let mut buf = vec![0u16; wide_cap];
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(buf.as_mut_ptr().cast()),
                &mut byte_len,
                std::ptr::null_mut(),
            )
            .map_err(|e| {
                UpdateError::Network(format!("WinHttpQueryHeaders(LOCATION) failed: {}", e))
            })?;
        }
        let chars = ((byte_len as usize) / 2).min(buf.len());
        let loc = String::from_utf16_lossy(&buf[..chars]);
        Ok(loc.trim_end_matches('\0').to_string())
    }
}

impl UpdateTransport for WinHttpUpdateTransport {
    fn get_bytes(
        &self,
        url: &str,
        accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<Vec<u8>, UpdateError> {
        // Hard privacy gate: ZERO WinHttpOpen calls when Offline Mode is active.
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        if accept.contains(['\r', '\n', '\0']) {
            return Err(UpdateError::InvalidUrl(
                "Accept header contains forbidden control characters".into(),
            ));
        }

        let mut current_url = validate_update_url(url)?;

        let ua_wide = to_wide_null(STATIC_USER_AGENT);
        let raw_session = unsafe {
            let auto = WinHttpOpen(
                PCWSTR(ua_wide.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if auto.is_null() {
                WinHttpOpen(
                    PCWSTR(ua_wide.as_ptr()),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            } else {
                auto
            }
        };
        let session = WinHttpHandle::from_raw(raw_session, "WinHttpOpen")?;

        unsafe {
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000)
                .map_err(|e| UpdateError::Network(format!("WinHttpSetTimeouts failed: {}", e)))?;

            // Enforce TLS 1.2 / 1.3 (best-effort fallback to TLS 1.2 on older Windows 10 builds).
            let tls_12_13: u32 =
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            if WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls_12_13.to_ne_bytes()),
            )
            .is_err()
            {
                let tls_12: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
                let _ = WinHttpSetOption(
                    Some(session.0.cast_const()),
                    WINHTTP_OPTION_SECURE_PROTOCOLS,
                    Some(&tls_12.to_ne_bytes()),
                );
            }

            // Disable automatic redirects so every redirect Location passes validate_update_url.
            let redirect_never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            WinHttpSetOption(
                Some(session.0.cast_const()),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_never.to_ne_bytes()),
            )
            .map_err(|e| {
                UpdateError::Network(format!("Failed to disable WinHTTP redirects: {}", e))
            })?;
        }

        for redirect_count in 0..=MAX_REDIRECTS {
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }

            let host_wide = to_wide_null(&current_url.host);
            let connect = WinHttpHandle::from_raw(
                unsafe {
                    WinHttpConnect(session.0, PCWSTR(host_wide.as_ptr()), current_url.port, 0)
                },
                "WinHttpConnect",
            )?;

            let path_wide = to_wide_null(&current_url.path_and_query);
            let request = WinHttpHandle::from_raw(
                unsafe {
                    WinHttpOpenRequest(
                        connect.0,
                        w!("GET"),
                        PCWSTR(path_wide.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        std::ptr::null(),
                        WINHTTP_FLAG_SECURE,
                    )
                },
                "WinHttpOpenRequest",
            )?;

            unsafe {
                let redirect_never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
                WinHttpSetOption(
                    Some(request.0.cast_const()),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&redirect_never.to_ne_bytes()),
                )
                .map_err(|e| {
                    UpdateError::Network(format!(
                        "Failed to set request redirect policy to NEVER: {}",
                        e
                    ))
                })?;
                let _ = WinHttpSetTimeouts(request.0, 10_000, 10_000, 15_000, 30_000);
            }

            let mut header_str = String::new();
            if !accept.is_empty() {
                header_str.push_str("Accept: ");
                header_str.push_str(accept);
                header_str.push_str("\r\n");
            }
            if current_url.host == "api.github.com" {
                header_str.push_str("X-GitHub-Api-Version: 2022-11-28\r\n");
            }
            let headers_wide: Vec<u16> = header_str.encode_utf16().collect();
            let headers_opt = if headers_wide.is_empty() {
                None
            } else {
                Some(headers_wide.as_slice())
            };

            unsafe {
                WinHttpSendRequest(request.0, headers_opt, None, 0, 0, 0).map_err(|e| {
                    UpdateError::Network(format!("WinHttpSendRequest failed: {}", e))
                })?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| {
                    UpdateError::Network(format!("WinHttpReceiveResponse failed: {}", e))
                })?;
            }

            let status = Self::query_status_code(&request)?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if redirect_count >= MAX_REDIRECTS {
                    return Err(UpdateError::RedirectLimitExceeded);
                }
                let location = Self::query_location_header(&request)?;
                current_url = resolve_redirect_url(&current_url, &location)?;
                continue;
            }

            if status != 200 {
                return Err(UpdateError::HttpStatus(status));
            }

            let content_len = Self::query_content_length(&request);
            if let Some(expected_len) = content_len
                && expected_len > max_bytes as u64
            {
                return Err(UpdateError::ResponseTooLarge(max_bytes));
            }

            let initial_cap = content_len
                .map(|n| (n as usize).min(max_bytes).min(1024 * 1024))
                .unwrap_or(0);
            let mut body = Vec::with_capacity(initial_cap);
            let mut scratch = vec![0u8; READ_CHUNK_SIZE];

            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err(UpdateError::Cancelled);
                }

                let mut available: u32 = 0;
                unsafe {
                    WinHttpQueryDataAvailable(request.0, &mut available).map_err(|e| {
                        UpdateError::Network(format!("WinHttpQueryDataAvailable failed: {}", e))
                    })?;
                }
                if available == 0 {
                    break;
                }

                let to_read = (available as usize).min(scratch.len());
                let mut bytes_read: u32 = 0;
                unsafe {
                    WinHttpReadData(
                        request.0,
                        scratch.as_mut_ptr().cast(),
                        to_read as u32,
                        &mut bytes_read,
                    )
                    .map_err(|e| UpdateError::Network(format!("WinHttpReadData failed: {}", e)))?;
                }
                if bytes_read == 0 {
                    break;
                }

                let read_usize = bytes_read as usize;
                if body.len().saturating_add(read_usize) > max_bytes {
                    return Err(UpdateError::ResponseTooLarge(max_bytes));
                }
                body.extend_from_slice(&scratch[..read_usize]);
                on_progress(body.len() as u64, content_len);
            }

            return Ok(body);
        }

        Err(UpdateError::RedirectLimitExceeded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReleaseInfo {
    pub tag_name: String,
    pub name: String,
    pub version: SemVer,
    pub prerelease: bool,
    pub html_url: String,
    pub published_at: String,
    pub body: String,
    pub assets: Vec<ReleaseAsset>,
}

impl UpdateReleaseInfo {
    pub fn find_asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: SemVer,
        latest_version: Option<SemVer>,
    },
    UpdateAvailable(UpdateReleaseInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStage {
    Checking,
    DownloadingChecksums,
    DownloadingBinary,
    VerifyingChecksum,
    Staging,
    Swapping,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProgress {
    pub stage: UpdateStage,
    pub message: String,
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
    pub percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdateResult {
    pub release_tag: String,
    pub version: SemVer,
    pub updated_gui_exe: PathBuf,
    pub backup_gui_exe: PathBuf,
    pub updated_cli_exe: Option<PathBuf>,
    pub backup_cli_exe: Option<PathBuf>,
    pub gui_sha256: String,
    pub cli_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

/// High-level GitHub Releases updater service parameterized over [`UpdateTransport`].
pub struct UpdaterService<T: UpdateTransport> {
    transport: T,
}

impl Default for UpdaterService<WinHttpUpdateTransport> {
    fn default() -> Self {
        Self::new(WinHttpUpdateTransport::new())
    }
}

impl<T: UpdateTransport> UpdaterService<T> {
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Queries GitHub Releases for `seakyy/OmenMon-Reborn` and compares against `current_version`.
    pub fn check_for_update(
        &self,
        current_version: &str,
        include_prerelease: bool,
        policy: NetworkPolicy,
        cancel: &AtomicBool,
    ) -> std::result::Result<UpdateCheckOutcome, UpdateError> {
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        let current = SemVer::parse(current_version).ok_or_else(|| {
            UpdateError::Parse(format!("Invalid current version '{}'", current_version))
        })?;

        let api_url = if include_prerelease {
            GITHUB_API_RELEASES_URL
        } else {
            GITHUB_API_LATEST_URL
        };

        let raw_json = self.transport.get_bytes(
            api_url,
            "application/vnd.github+json",
            policy,
            MAX_API_RESPONSE_BYTES,
            cancel,
            &mut |_, _| {},
        )?;

        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        let releases: Vec<GitHubReleaseDto> = parse_github_releases_payload(&raw_json)?;

        let mut best: Option<(SemVer, GitHubReleaseDto)> = None;
        let mut saw_eligible_non_draft = false;

        for dto in releases {
            if dto.draft {
                continue;
            }
            if dto.prerelease && !include_prerelease {
                continue;
            }
            saw_eligible_non_draft = true;
            let Some(ver) = SemVer::parse(&dto.tag_name) else {
                continue;
            };
            if ver.is_prerelease() && !include_prerelease {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((best_ver, _)) => ver > *best_ver,
            };
            if replace {
                best = Some((ver, dto));
            }
        }

        let Some((best_ver, best_dto)) = best else {
            if saw_eligible_non_draft && !include_prerelease {
                return Err(UpdateError::Parse(
                    "GitHub release tag is not a valid SemVer version".into(),
                ));
            }
            return Ok(UpdateCheckOutcome::UpToDate {
                current_version: current,
                latest_version: None,
            });
        };

        if best_ver <= current {
            return Ok(UpdateCheckOutcome::UpToDate {
                current_version: current,
                latest_version: Some(best_ver),
            });
        }

        // Validate html_url and every asset browser_download_url against the strict allowlist.
        validate_update_url(&best_dto.html_url)?;
        let mut validated_assets = Vec::with_capacity(best_dto.assets.len());
        for asset in best_dto.assets {
            validate_update_url(&asset.browser_download_url)?;
            validated_assets.push(ReleaseAsset {
                name: asset.name,
                download_url: asset.browser_download_url,
                size: asset.size,
            });
        }

        let display_name = best_dto
            .name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| best_dto.tag_name.clone());

        Ok(UpdateCheckOutcome::UpdateAvailable(UpdateReleaseInfo {
            tag_name: best_dto.tag_name,
            name: display_name,
            version: best_ver,
            prerelease: best_dto.prerelease,
            html_url: best_dto.html_url,
            published_at: best_dto.published_at.unwrap_or_default(),
            body: best_dto.body.unwrap_or_default(),
            assets: validated_assets,
        }))
    }

    /// Downloads, verifies (CNG SHA-256 + PE `"MZ"` + size check), stages, and atomically swaps
    /// `current_exe` (and optional sibling `omenmon.exe` if present).
    pub fn download_verify_and_install<F>(
        &self,
        release: &UpdateReleaseInfo,
        current_exe: &Path,
        policy: NetworkPolicy,
        cancel: &AtomicBool,
        on_progress: F,
    ) -> std::result::Result<StagedUpdateResult, UpdateError>
    where
        F: FnMut(UpdateProgress),
    {
        self.download_verify_and_install_with_min_size(
            release,
            current_exe,
            policy,
            cancel,
            MIN_PE_BINARY_BYTES,
            on_progress,
        )
    }

    /// Same as [`Self::download_verify_and_install`], with a configurable `min_pe_bytes`
    /// floor (intended for offline unit tests with small synthetic PE payloads).
    pub fn download_verify_and_install_with_min_size<F>(
        &self,
        release: &UpdateReleaseInfo,
        current_exe: &Path,
        policy: NetworkPolicy,
        cancel: &AtomicBool,
        min_pe_bytes: usize,
        mut on_progress: F,
    ) -> std::result::Result<StagedUpdateResult, UpdateError>
    where
        F: FnMut(UpdateProgress),
    {
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        // 1. Verify write permission in current_exe.parent() BEFORE touching the network.
        let exe_dir = current_exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                UpdateError::InstallNotWritable(format!(
                    "Unable to determine parent directory for '{}'",
                    current_exe.display()
                ))
            })?;
        probe_directory_writable(exe_dir)?;

        // 2. Determine whether `current_exe` is the CLI (`omenmon.exe`) or GUI (`omenmon-gui.exe`)
        //    binary so invoking the updater from either binary updates both safely without
        //    overwriting CLI with GUI or colliding on the sibling path.
        let primary_is_cli = is_cli_binary_path(current_exe);
        let checksums_asset = release
            .find_asset(CHECKSUMS_ASSET_NAME)
            .ok_or(UpdateError::MissingChecksums)?;
        validate_update_url(&checksums_asset.download_url)?;
        if checksums_asset.size > MAX_CHECKSUMS_BYTES as u64 {
            return Err(UpdateError::ResponseTooLarge(MAX_CHECKSUMS_BYTES));
        }

        let (gui_target, gui_asset, cli_target, cli_asset) = if primary_is_cli {
            let cli_asset = release
                .find_asset(CLI_BINARY_ASSET_NAME)
                .ok_or_else(|| UpdateError::MissingAsset(CLI_BINARY_ASSET_NAME.into()))?;
            let sibling_gui = exe_dir.join(GUI_BINARY_ASSET_NAME);
            let gui_asset = if sibling_gui.exists() {
                release.find_asset(GUI_BINARY_ASSET_NAME)
            } else {
                None
            };
            (
                gui_asset.map(|_| sibling_gui),
                gui_asset,
                Some(current_exe.to_path_buf()),
                Some(cli_asset),
            )
        } else {
            let gui_asset = release
                .find_asset(GUI_BINARY_ASSET_NAME)
                .ok_or_else(|| UpdateError::MissingAsset(GUI_BINARY_ASSET_NAME.into()))?;
            let sibling_cli = exe_dir.join(CLI_BINARY_ASSET_NAME);
            let cli_asset = if sibling_cli.exists() {
                release.find_asset(CLI_BINARY_ASSET_NAME)
            } else {
                None
            };
            (
                Some(current_exe.to_path_buf()),
                Some(gui_asset),
                cli_asset.map(|_| sibling_cli),
                cli_asset,
            )
        };

        if let Some(gui) = gui_asset {
            validate_update_url(&gui.download_url)?;
            if gui.size > MAX_BINARY_ASSET_BYTES as u64 {
                return Err(UpdateError::ResponseTooLarge(MAX_BINARY_ASSET_BYTES));
            }
        }
        if let Some(cli) = cli_asset {
            validate_update_url(&cli.download_url)?;
            if cli.size > MAX_BINARY_ASSET_BYTES as u64 {
                return Err(UpdateError::ResponseTooLarge(MAX_BINARY_ASSET_BYTES));
            }
        }

        // 3. Download and parse SHA256SUMS.txt.
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        on_progress(UpdateProgress {
            stage: UpdateStage::DownloadingChecksums,
            message: format!("Downloading {}...", CHECKSUMS_ASSET_NAME),
            bytes_downloaded: 0,
            total_bytes: (checksums_asset.size > 0).then_some(checksums_asset.size),
            percent: 5,
        });

        let checksums_bytes = self.transport.get_bytes(
            &checksums_asset.download_url,
            "application/octet-stream",
            policy,
            MAX_CHECKSUMS_BYTES,
            cancel,
            &mut |_, _| {},
        )?;
        let checksums_text = String::from_utf8(checksums_bytes)
            .map_err(|e| UpdateError::Parse(format!("SHA256SUMS.txt is not valid UTF-8: {}", e)))?;
        let checksums = parse_sha256sums(&checksums_text)?;

        let expected_gui_sha = if gui_asset.is_some() {
            Some(
                lookup_checksum_case_insensitive(&checksums, GUI_BINARY_ASSET_NAME)
                    .ok_or(UpdateError::MissingChecksums)?
                    .to_string(),
            )
        } else {
            None
        };
        let expected_cli_sha = if cli_asset.is_some() {
            Some(
                lookup_checksum_case_insensitive(&checksums, CLI_BINARY_ASSET_NAME)
                    .ok_or(UpdateError::MissingChecksums)?
                    .to_string(),
            )
        } else {
            None
        };

        // 4. Download required binary + optional sibling binary.
        if policy.offline_mode {
            return Err(UpdateError::OfflineModeEnabled);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        let both_present = gui_asset.is_some() && cli_asset.is_some();
        let gui_bytes = if let Some(gui) = gui_asset {
            let gui_pct_start: u8 = 10;
            let gui_pct_span: u8 = if both_present { 50 } else { 70 };
            on_progress(UpdateProgress {
                stage: UpdateStage::DownloadingBinary,
                message: format!("Downloading {}...", GUI_BINARY_ASSET_NAME),
                bytes_downloaded: 0,
                total_bytes: (gui.size > 0).then_some(gui.size),
                percent: gui_pct_start,
            });
            let bytes = self.transport.get_bytes(
                &gui.download_url,
                "application/octet-stream",
                policy,
                MAX_BINARY_ASSET_BYTES,
                cancel,
                &mut |dl, total| {
                    let effective_total = total.or((gui.size > 0).then_some(gui.size));
                    let pct =
                        compute_stage_percent(gui_pct_start, gui_pct_span, dl, effective_total);
                    on_progress(UpdateProgress {
                        stage: UpdateStage::DownloadingBinary,
                        message: format!("Downloading {}...", GUI_BINARY_ASSET_NAME),
                        bytes_downloaded: dl,
                        total_bytes: effective_total,
                        percent: pct,
                    });
                },
            )?;
            Some(bytes)
        } else {
            None
        };

        let cli_bytes = if let Some(cli) = cli_asset {
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }
            let cli_pct_start: u8 = if both_present { 60 } else { 10 };
            let cli_pct_span: u8 = if both_present { 20 } else { 70 };
            on_progress(UpdateProgress {
                stage: UpdateStage::DownloadingBinary,
                message: format!("Downloading {}...", CLI_BINARY_ASSET_NAME),
                bytes_downloaded: 0,
                total_bytes: (cli.size > 0).then_some(cli.size),
                percent: cli_pct_start,
            });
            let bytes = self.transport.get_bytes(
                &cli.download_url,
                "application/octet-stream",
                policy,
                MAX_BINARY_ASSET_BYTES,
                cancel,
                &mut |dl, total| {
                    let effective_total = total.or((cli.size > 0).then_some(cli.size));
                    let pct =
                        compute_stage_percent(cli_pct_start, cli_pct_span, dl, effective_total);
                    on_progress(UpdateProgress {
                        stage: UpdateStage::DownloadingBinary,
                        message: format!("Downloading {}...", CLI_BINARY_ASSET_NAME),
                        bytes_downloaded: dl,
                        total_bytes: effective_total,
                        percent: pct,
                    });
                },
            )?;
            Some(bytes)
        } else {
            None
        };

        let primary_bytes_len = if primary_is_cli {
            cli_bytes.as_ref().map(|b| b.len()).unwrap_or(0)
        } else {
            gui_bytes.as_ref().map(|b| b.len()).unwrap_or(0)
        } as u64;

        // 5. Verify CNG SHA-256 + PE "MZ" header + minimum PE size.
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        on_progress(UpdateProgress {
            stage: UpdateStage::VerifyingChecksum,
            message: "Verifying SHA-256 cryptographic checksums...".into(),
            bytes_downloaded: primary_bytes_len,
            total_bytes: Some(primary_bytes_len),
            percent: 85,
        });

        let verified_gui_sha = match (&gui_bytes, &expected_gui_sha) {
            (Some(bytes), Some(expected)) => Some(verify_binary_payload(
                GUI_BINARY_ASSET_NAME,
                bytes,
                expected,
                min_pe_bytes,
            )?),
            _ => None,
        };
        let verified_cli_sha = match (&cli_bytes, &expected_cli_sha) {
            (Some(bytes), Some(expected)) => Some(verify_binary_payload(
                CLI_BINARY_ASSET_NAME,
                bytes,
                expected,
                min_pe_bytes,
            )?),
            _ => None,
        };

        // 6. Stage verified binaries into a freshly created unique owner+SYSTEM-only temp
        //    directory (`create_private_directory` + `create_new(true)`) to eliminate
        //    symlink/hardlink TOCTOU races in user-writable portable folders.
        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }
        on_progress(UpdateProgress {
            stage: UpdateStage::Staging,
            message: "Staging verified executables...".into(),
            bytes_downloaded: primary_bytes_len,
            total_bytes: Some(primary_bytes_len),
            percent: 90,
        });

        let stage_dir = allocate_private_stage_dir(exe_dir)?;
        let mut cleanup_guard = TempCleanupGuard::with_dir(stage_dir.clone());

        let staged_gui = match (&gui_target, &gui_bytes) {
            (Some(target), Some(bytes)) => {
                let stage_path = stage_dir.join("omenmon-gui.exe.new");
                write_and_sync_new_file(&stage_path, bytes)?;
                cleanup_guard.track(stage_path.clone());
                Some((target.clone(), stage_path))
            }
            _ => None,
        };

        let staged_cli = match (&cli_target, &cli_bytes) {
            (Some(target), Some(bytes)) => {
                let stage_path = stage_dir.join("omenmon.exe.new");
                write_and_sync_new_file(&stage_path, bytes)?;
                cleanup_guard.track(stage_path.clone());
                Some((target.clone(), stage_path))
            }
            _ => None,
        };

        // 6b. Authenticode downgrade protection (`WinVerifyTrust`): if the currently running
        //     binary is validly signed, require all downloaded binaries to also carry a valid
        //     Authenticode signature.
        let current_sig = verify_authenticode_signature(current_exe);
        if let Some((_, ref gui_stage)) = staged_gui {
            let staged_sig = verify_authenticode_signature(gui_stage);
            verify_authenticode_downgrade_policy(current_sig, staged_sig, GUI_BINARY_ASSET_NAME)?;
        }
        if let Some((_, ref cli_stage)) = staged_cli {
            let staged_sig = verify_authenticode_signature(cli_stage);
            verify_authenticode_downgrade_policy(current_sig, staged_sig, CLI_BINARY_ASSET_NAME)?;
        }

        if cancel.load(Ordering::Acquire) {
            return Err(UpdateError::Cancelled);
        }

        // 7. Atomic Win32 MoveFileExW swap with automatic rollback on any failure.
        on_progress(UpdateProgress {
            stage: UpdateStage::Swapping,
            message: "Applying atomic binary update...".into(),
            bytes_downloaded: primary_bytes_len,
            total_bytes: Some(primary_bytes_len),
            percent: 95,
        });

        let gui_backup_path = staged_gui.as_ref().map(|(p, _)| backup_path_for(p));
        let cli_backup_path = staged_cli.as_ref().map(|(p, _)| backup_path_for(p));

        if primary_is_cli {
            let (cli_cur, cli_stage) = staged_cli
                .as_ref()
                .ok_or_else(|| UpdateError::MissingAsset(CLI_BINARY_ASSET_NAME.into()))?;
            let cli_bak = cli_backup_path
                .as_ref()
                .ok_or_else(|| UpdateError::MissingAsset(CLI_BINARY_ASSET_NAME.into()))?;
            swap_staged_binaries(
                cli_cur.as_path(),
                cli_stage.as_path(),
                cli_bak.as_path(),
                staged_gui.as_ref().zip(gui_backup_path.as_ref()).map(
                    |((gui_cur, gui_stage), gui_bak)| {
                        (gui_cur.as_path(), gui_stage.as_path(), gui_bak.as_path())
                    },
                ),
                move_file_replace_win32,
            )?;
        } else {
            let (gui_cur, gui_stage) = staged_gui
                .as_ref()
                .ok_or_else(|| UpdateError::MissingAsset(GUI_BINARY_ASSET_NAME.into()))?;
            let gui_bak = gui_backup_path
                .as_ref()
                .ok_or_else(|| UpdateError::MissingAsset(GUI_BINARY_ASSET_NAME.into()))?;
            swap_staged_binaries(
                gui_cur.as_path(),
                gui_stage.as_path(),
                gui_bak.as_path(),
                staged_cli.as_ref().zip(cli_backup_path.as_ref()).map(
                    |((cli_cur, cli_stage), cli_bak)| {
                        (cli_cur.as_path(), cli_stage.as_path(), cli_bak.as_path())
                    },
                ),
                move_file_replace_win32,
            )?;
        }

        cleanup_guard.disarm_files();
        drop(cleanup_guard);

        on_progress(UpdateProgress {
            stage: UpdateStage::Completed,
            message: format!("Update {} installed. Restart to launch.", release.tag_name),
            bytes_downloaded: primary_bytes_len,
            total_bytes: Some(primary_bytes_len),
            percent: 100,
        });

        Ok(StagedUpdateResult {
            release_tag: release.tag_name.clone(),
            version: release.version.clone(),
            updated_gui_exe: staged_gui.map(|(p, _)| p).unwrap_or_default(),
            backup_gui_exe: gui_backup_path.unwrap_or_default(),
            updated_cli_exe: staged_cli.map(|(p, _)| p),
            backup_cli_exe: cli_backup_path,
            gui_sha256: verified_gui_sha.unwrap_or_default(),
            cli_sha256: verified_cli_sha,
        })
    }
}

/// Returns `true` when `exe_path` refers to the CLI binary (`omenmon.exe`) rather than
/// `omenmon-gui.exe`.
pub fn is_cli_binary_path(exe_path: &Path) -> bool {
    exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("omenmon"))
}

/// Enforces Authenticode signature downgrade protection:
/// - If the currently running executable is validly signed (`ValidSigned`), every downloaded
///   binary MUST also pass `WinVerifyTrust` (`ValidSigned`).
/// - Even when running an unsigned community/dev build, explicitly tampered or distrusted
///   signatures (`TRUST_E_BAD_DIGEST`, `TRUST_E_EXPLICIT_DISTRUST`, `CERT_E_REVOKED`,
///   `CERT_E_UNTRUSTEDROOT`, `TRUST_E_FAIL`) are rejected.
pub fn verify_authenticode_downgrade_policy(
    current_status: AuthenticodeStatus,
    staged_status: AuthenticodeStatus,
    asset_name: &str,
) -> std::result::Result<(), UpdateError> {
    const EXPLICIT_TAMPER_CODES: &[u32] = &[
        0x8009_6010, // TRUST_E_BAD_DIGEST
        0x800B_0111, // TRUST_E_EXPLICIT_DISTRUST
        0x800B_010C, // CERT_E_REVOKED
        0x800B_0109, // CERT_E_UNTRUSTEDROOT
        0x800B_010B, // TRUST_E_FAIL
    ];

    if let AuthenticodeStatus::InvalidOrUntrusted(hr) = staged_status
        && EXPLICIT_TAMPER_CODES.contains(&hr)
    {
        return Err(UpdateError::SignatureVerificationFailed(format!(
            "Downloaded '{}' failed Authenticode integrity verification (0x{:08X})",
            asset_name, hr
        )));
    }

    if current_status == AuthenticodeStatus::ValidSigned
        && staged_status != AuthenticodeStatus::ValidSigned
    {
        return Err(UpdateError::SignatureVerificationFailed(format!(
            "Refusing signed-to-unsigned downgrade for '{}': current binary is validly signed, \
             but downloaded binary verification returned {:?}",
            asset_name, staged_status
        )));
    }

    Ok(())
}

/// Removes leftover `*.exe.old` and `.omenmon-*.update.*` update staging artifacts in `exe_dir`.
///
/// Best-effort: ignores locked or unreadable files and NEVER touches user configuration files
/// (`OmenMon.xml`, `OmenMon-AutoCal.xml`, or fan profiles).
pub fn cleanup_old_update_artifacts(exe_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let lower = name_str.to_ascii_lowercase();
        let is_old_backup = file_type.is_file() && lower.ends_with(".exe.old");
        let is_update_temp_file =
            file_type.is_file() && lower.starts_with(".omenmon-") && lower.contains(".update.");
        let is_update_stage_dir = file_type.is_dir() && lower.starts_with(".omenmon-stage.update.");
        if is_old_backup || is_update_temp_file {
            let _ = std::fs::remove_file(entry.path());
        } else if is_update_stage_dir {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn parse_github_releases_payload(
    raw_json: &[u8],
) -> std::result::Result<Vec<GitHubReleaseDto>, UpdateError> {
    let trimmed = raw_json
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &raw_json[i..])
        .unwrap_or(&[]);

    if trimmed.starts_with(b"[") {
        serde_json::from_slice::<Vec<GitHubReleaseDto>>(trimmed)
            .map_err(|e| UpdateError::Parse(format!("Invalid GitHub releases JSON array: {}", e)))
    } else {
        let single = serde_json::from_slice::<GitHubReleaseDto>(trimmed)
            .map_err(|e| UpdateError::Parse(format!("Invalid GitHub release JSON: {}", e)))?;
        Ok(vec![single])
    }
}

fn lookup_checksum_case_insensitive<'a>(
    map: &'a HashMap<String, String>,
    name: &str,
) -> Option<&'a str> {
    if let Some(exact) = map.get(name) {
        return Some(exact.as_str());
    }
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn verify_binary_payload(
    file_name: &str,
    bytes: &[u8],
    expected_sha256: &str,
    min_pe_bytes: usize,
) -> std::result::Result<String, UpdateError> {
    let actual_sha256 = sha256::sha256_hex(bytes).map_err(UpdateError::Io)?;
    if !sha256::constant_time_eq_hex(expected_sha256, &actual_sha256) {
        return Err(UpdateError::ChecksumMismatch {
            file: file_name.to_string(),
            expected: expected_sha256.to_ascii_lowercase(),
            actual: actual_sha256,
        });
    }
    if bytes.len() < min_pe_bytes {
        return Err(UpdateError::Parse(format!(
            "Downloaded '{}' is too small ({} bytes; minimum {} bytes)",
            file_name,
            bytes.len(),
            min_pe_bytes
        )));
    }
    if !bytes.starts_with(b"MZ") {
        return Err(UpdateError::Parse(format!(
            "Downloaded '{}' does not start with a valid Windows PE 'MZ' header",
            file_name
        )));
    }
    Ok(actual_sha256)
}

fn compute_stage_percent(start: u8, span: u8, downloaded: u64, total: Option<u64>) -> u8 {
    match total {
        Some(t) if t > 0 => {
            let scaled = (downloaded.min(t).saturating_mul(u64::from(span))) / t;
            start
                .saturating_add(scaled as u8)
                .min(start.saturating_add(span))
        }
        _ => start,
    }
}

fn probe_directory_writable(dir: &Path) -> std::result::Result<(), UpdateError> {
    let probe = dir.join(format!(".omenmon-write.update.{}.tmp", std::process::id()));
    let open_res = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe);
    match open_res {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(UpdateError::InstallNotWritable(format!(
            "{}: {}",
            dir.display(),
            e
        ))),
    }
}

fn allocate_private_stage_dir(exe_dir: &Path) -> std::result::Result<PathBuf, UpdateError> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for _ in 0..16 {
        let seq = UPDATE_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = exe_dir.join(format!(".omenmon-stage.update.{}.{}.{}", pid, nanos, seq));
        match create_private_directory(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(UpdateError::Io(format!(
                    "Failed to create private update staging directory '{}': {}",
                    candidate.display(),
                    e
                )));
            }
        }
    }
    Err(UpdateError::Io(
        "Failed to allocate unique private update staging directory after 16 attempts".into(),
    ))
}

fn write_and_sync_new_file(path: &Path, bytes: &[u8]) -> std::result::Result<(), UpdateError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| UpdateError::Io(format!("Failed to create '{}': {}", path.display(), e)))?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(path);
        return Err(UpdateError::Io(format!(
            "Failed to write/sync '{}': {}",
            path.display(),
            err
        )));
    }
    Ok(())
}

fn backup_path_for(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn move_file_replace_win32(src: &Path, dst: &Path) -> std::result::Result<(), UpdateError> {
    let src_w = to_wide_path_null(src);
    let dst_w = to_wide_path_null(dst);
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|e| {
            UpdateError::Io(format!(
                "MoveFileExW('{}' -> '{}') failed: {}",
                src.display(),
                dst.display(),
                e
            ))
        })
    }
}

/// Atomically swaps `gui_cur` (and optional `cli`) using `mover` with full rollback
/// if any step fails.
fn swap_staged_binaries<M>(
    gui_cur: &Path,
    gui_stage: &Path,
    gui_backup: &Path,
    cli: Option<(&Path, &Path, &Path)>,
    mut mover: M,
) -> std::result::Result<(), UpdateError>
where
    M: FnMut(&Path, &Path) -> std::result::Result<(), UpdateError>,
{
    // Step 1: Move running GUI binary aside to `.old`.
    mover(gui_cur, gui_backup)?;

    // Step 2: Move staged GUI binary into active location; rollback Step 1 on error.
    if let Err(err) = mover(gui_stage, gui_cur) {
        let _ = mover(gui_backup, gui_cur);
        return Err(err);
    }

    // Step 3 & 4: Optional sibling CLI binary swap with full multi-file rollback.
    if let Some((cli_cur, cli_stage, cli_backup)) = cli {
        if let Err(err) = mover(cli_cur, cli_backup) {
            let _ = mover(gui_cur, gui_stage);
            let _ = mover(gui_backup, gui_cur);
            return Err(err);
        }
        if let Err(err) = mover(cli_stage, cli_cur) {
            let _ = mover(cli_backup, cli_cur);
            let _ = mover(gui_cur, gui_stage);
            let _ = mover(gui_backup, gui_cur);
            return Err(err);
        }
    }

    Ok(())
}

#[derive(Default)]
struct TempCleanupGuard {
    stage_dir: Option<PathBuf>,
    paths: Vec<PathBuf>,
    armed_files: bool,
}

impl TempCleanupGuard {
    fn with_dir(dir: PathBuf) -> Self {
        Self {
            stage_dir: Some(dir),
            paths: Vec::new(),
            armed_files: false,
        }
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
        self.armed_files = true;
    }

    fn disarm_files(&mut self) {
        self.armed_files = false;
    }
}

impl Drop for TempCleanupGuard {
    fn drop(&mut self) {
        if self.armed_files {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
        }
        if let Some(ref dir) = self.stage_dir {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    struct MockTransport {
        responses: HashMap<String, Vec<u8>>,
        calls: AtomicUsize,
        requested_urls: Mutex<Vec<String>>,
    }

    impl MockTransport {
        fn new() -> Self {
            Self {
                responses: HashMap::new(),
                calls: AtomicUsize::new(0),
                requested_urls: Mutex::new(Vec::new()),
            }
        }

        fn with_response(mut self, url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
            self.responses.insert(url.into(), body.into());
            self
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl UpdateTransport for MockTransport {
        fn get_bytes(
            &self,
            url: &str,
            _accept: &str,
            policy: NetworkPolicy,
            max_bytes: usize,
            cancel: &AtomicBool,
            on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> std::result::Result<Vec<u8>, UpdateError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.requested_urls.lock().unwrap().push(url.to_string());
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }
            validate_update_url(url)?;
            let body = self
                .responses
                .get(url)
                .ok_or(UpdateError::HttpStatus(404))?
                .clone();
            if body.len() > max_bytes {
                return Err(UpdateError::ResponseTooLarge(max_bytes));
            }
            on_progress(body.len() as u64, Some(body.len() as u64));
            Ok(body)
        }
    }

    fn make_synthetic_pe(seed: u8, len: usize) -> Vec<u8> {
        let mut buf = vec![seed; len.max(64)];
        buf[0] = b'M';
        buf[1] = b'Z';
        buf
    }

    #[test]
    fn test_offline_mode_hard_blocks_service_and_winhttp_transport() {
        let cancel = AtomicBool::new(false);

        // 1. Real WinHttpUpdateTransport must immediately return OfflineModeEnabled
        //    without ever calling WinHttpOpen (even for a non-allowlisted or unresolvable URL).
        let real_transport = WinHttpUpdateTransport::new();
        let err = real_transport
            .get_bytes(
                GITHUB_API_LATEST_URL,
                "application/vnd.github+json",
                NetworkPolicy::OFFLINE,
                MAX_API_RESPONSE_BYTES,
                &cancel,
                &mut |_, _| {},
            )
            .unwrap_err();
        assert_eq!(err, UpdateError::OfflineModeEnabled);

        // 2. UpdaterService::check_for_update must reject BEFORE invoking transport (0 calls).
        let mock = MockTransport::new();
        let svc = UpdaterService::new(mock);
        let check_err = svc
            .check_for_update("2.0.0", false, NetworkPolicy::OFFLINE, &cancel)
            .unwrap_err();
        assert_eq!(check_err, UpdateError::OfflineModeEnabled);
        assert_eq!(svc.transport().call_count(), 0);

        // 3. UpdaterService::download_verify_and_install must reject BEFORE invoking transport or FS.
        let dir = TempDir::new().unwrap();
        let exe_path = dir.path().join("omenmon-gui.exe");
        let release = UpdateReleaseInfo {
            tag_name: "v2.0.1".into(),
            name: "v2.0.1".into(),
            version: SemVer::parse("2.0.1").unwrap(),
            prerelease: false,
            html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1".into(),
            published_at: String::new(),
            body: String::new(),
            assets: vec![],
        };
        let dl_err = svc
            .download_verify_and_install(
                &release,
                &exe_path,
                NetworkPolicy::OFFLINE,
                &cancel,
                |_| {},
            )
            .unwrap_err();
        assert_eq!(dl_err, UpdateError::OfflineModeEnabled);
        assert_eq!(svc.transport().call_count(), 0);
    }

    #[test]
    fn test_validate_update_url_strict_allowlist_and_rejections() {
        // Allowed URLs
        let api_latest = validate_update_url(GITHUB_API_LATEST_URL).unwrap();
        assert_eq!(api_latest.host, "api.github.com");
        assert_eq!(api_latest.port, 443);

        assert!(validate_update_url(GITHUB_API_RELEASES_URL).is_ok());
        assert!(
            validate_update_url(
                "https://API.GITHUB.COM:443/repos/seakyy/OmenMon-Reborn/releases/latest"
            )
            .is_ok()
        );
        assert!(
            validate_update_url(
                "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/omenmon-gui.exe"
            )
            .is_ok()
        );
        assert!(
            validate_update_url("https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1")
                .is_ok()
        );
        assert!(
            validate_update_url(
                "https://objects.githubusercontent.com/github-production-release-asset-2e65be/123?X-Amz-Signature=abc"
            )
            .is_ok()
        );
        assert!(
            validate_update_url(
                "https://release-assets.githubusercontent.com/github-production-release-asset/456"
            )
            .is_ok()
        );

        // Non-HTTPS rejected
        assert!(matches!(
            validate_update_url(
                "http://api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_update_url("file:///C:/Windows/System32/calc.exe"),
            Err(UpdateError::InvalidUrl(_))
        ));

        // Userinfo, non-default port, whitespace, control chars rejected
        assert!(matches!(
            validate_update_url(
                "https://user:pass@api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://api.github.com:8443/repos/seakyy/OmenMon-Reborn/releases/latest"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest "
            ),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/latest\r\nX-Injected: 1"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));

        // Path traversal rejected
        assert!(matches!(
            validate_update_url(
                "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/../../../other/repo"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://api.github.com/repos/seakyy/OmenMon-Reborn/releases/%2e%2e/evil"
            ),
            Err(UpdateError::InvalidUrl(_))
        ));

        // Wrong hosts & wrong repository paths rejected with HostNotAllowed
        assert!(matches!(
            validate_update_url("https://evil.example.com/omenmon-gui.exe"),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://api.github.com.evil.com/repos/seakyy/OmenMon-Reborn/releases"
            ),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://raw.githubusercontent.com/seakyy/OmenMon-Reborn/main/OmenMon.xml"
            ),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            validate_update_url("https://api.github.com/repos/attacker/fork/releases/latest"),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            validate_update_url("https://api.github.com/repos/seakyy/OmenMon-Reborn/releases-evil"),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            validate_update_url(
                "https://github.com/attacker/OmenMon-Reborn/releases/download/v2.0.1/a.exe"
            ),
            Err(UpdateError::HostNotAllowed(_))
        ));

        // Redirect resolution + allowlist checks
        let gh_dl = validate_update_url(
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/omenmon-gui.exe",
        )
        .unwrap();
        assert_eq!(
            resolve_redirect_url(
                &gh_dl,
                "https://objects.githubusercontent.com/github-production-release-asset/999"
            )
            .unwrap()
            .host,
            "objects.githubusercontent.com"
        );
        assert_eq!(
            resolve_redirect_url(
                &gh_dl,
                "https://release-assets.githubusercontent.com/github-production-release-asset/999"
            )
            .unwrap()
            .host,
            "release-assets.githubusercontent.com"
        );
        assert!(
            resolve_redirect_url(
                &gh_dl,
                "/seakyy/OmenMon-Reborn/releases/download/v2.0.1/b.exe"
            )
            .is_ok()
        );
        // Malicious redirects: downgrade to HTTP, external host, protocol-relative, wrong repo path
        assert!(matches!(
            resolve_redirect_url(&gh_dl, "http://objects.githubusercontent.com/asset"),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            resolve_redirect_url(&gh_dl, "//evil.example.com/omenmon-gui.exe"),
            Err(UpdateError::InvalidUrl(_))
        ));
        assert!(matches!(
            resolve_redirect_url(&gh_dl, "https://evil.example.com/omenmon-gui.exe"),
            Err(UpdateError::HostNotAllowed(_))
        ));
        assert!(matches!(
            resolve_redirect_url(
                &gh_dl,
                "/attacker/OmenMon-Reborn/releases/download/v2.0.1/a.exe"
            ),
            Err(UpdateError::HostNotAllowed(_))
        ));
    }

    #[test]
    fn test_semver_2_0_0_parsing_and_precedence() {
        let rc1 = SemVer::parse("v2.0.0-rc1").unwrap();
        let rc2 = SemVer::parse("V2.0.0-rc2").unwrap();
        let rc_dot_1 = SemVer::parse("2.0.0-rc.1").unwrap();
        let rc_dot_2 = SemVer::parse("2.0.0-rc.2").unwrap();
        let rc_dot_10 = SemVer::parse("2.0.0-rc.10").unwrap();
        let v200 = SemVer::parse("2.0.0").unwrap();
        let v200_build = SemVer::parse("v2.0.0+build.20261228").unwrap();
        let v201 = SemVer::parse("v2.0.1").unwrap();

        assert!(rc1.is_prerelease());
        assert!(!v200.is_prerelease());
        assert!(rc1 < v200);
        assert!(rc1 < rc2);
        assert!(rc_dot_1 < rc_dot_2);
        assert!(rc_dot_2 < rc_dot_10);
        assert!(rc_dot_10 < v200);
        assert_eq!(v200, v200_build);
        assert!(v200 < v201);

        // Numeric pre-release < alphanumeric pre-release; shorter pre-release < longer prefix
        assert!(SemVer::parse("2.0.0-1").unwrap() < SemVer::parse("2.0.0-alpha").unwrap());
        assert!(SemVer::parse("2.0.0-alpha").unwrap() < SemVer::parse("2.0.0-alpha.1").unwrap());

        // Invalid SemVer strings
        assert!(SemVer::parse("").is_none());
        assert!(SemVer::parse("2.0").is_none());
        assert!(SemVer::parse("02.0.0").is_none());
        assert!(SemVer::parse("2.0.0-01").is_none());
        assert!(SemVer::parse("2.0.0-").is_none());
        assert!(SemVer::parse("2.0.0+").is_none());
        assert!(SemVer::parse("vv2.0.0").is_none());
    }

    #[test]
    fn test_parse_sha256sums_valid_bom_crlf_and_malformed_rejection() {
        let h1 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let h2 = "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855";

        let content = format!(
            "\u{FEFF}{}  omenmon-gui.exe\r\n\r\n{} *omenmon.exe\n",
            h1, h2
        );
        let parsed = parse_sha256sums(&content).unwrap();
        assert_eq!(parsed.get("omenmon-gui.exe").map(String::as_str), Some(h1));
        assert_eq!(
            parsed.get("omenmon.exe").map(String::as_str),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );

        // Identical duplicate entry is allowed
        let dup_same = format!("{}  omenmon-gui.exe\n{}  omenmon-gui.exe\n", h1, h1);
        assert_eq!(parse_sha256sums(&dup_same).unwrap().len(), 1);

        // Conflicting duplicate entry MUST be rejected
        let dup_conflict = format!("{}  omenmon-gui.exe\n{}  OMENMON-GUI.EXE\n", h1, h2);
        assert!(matches!(
            parse_sha256sums(&dup_conflict),
            Err(UpdateError::Parse(_))
        ));

        // Malformed lines, short digests, path traversal filenames, empty file MUST be rejected
        assert!(parse_sha256sums("").is_err());
        assert!(parse_sha256sums("not-a-valid-line").is_err());
        assert!(parse_sha256sums(&format!("{}  ../omenmon-gui.exe", h1)).is_err());
        assert!(parse_sha256sums(&format!("{}  dir\\omenmon-gui.exe", h1)).is_err());
        assert!(parse_sha256sums(&format!("{}omenmon-gui.exe", h1)).is_err());
    }

    #[test]
    fn test_should_auto_check_policy_and_cadence() {
        let mut cfg = AppConfig::default();
        // Default: auto_update_enabled=false, offline=false
        assert!(!should_auto_check(&cfg, 1_700_000_000));

        // Opt-in enabled, never checked before (last_check=0) -> due immediately
        cfg.auto_update_enabled = true;
        cfg.auto_update_interval_hours = 24;
        cfg.auto_update_last_check_unix = 0;
        assert!(should_auto_check(&cfg, 1_700_000_000));

        // Checked 1 hour ago with 24h interval -> not due
        cfg.auto_update_last_check_unix = 1_700_000_000 - 3_600;
        assert!(!should_auto_check(&cfg, 1_700_000_000));

        // Checked exactly 24h ago -> due
        cfg.auto_update_last_check_unix = 1_700_000_000 - 24 * 3_600;
        assert!(should_auto_check(&cfg, 1_700_000_000));

        // Interval 0 = every startup -> always due when online & enabled
        cfg.auto_update_interval_hours = 0;
        cfg.auto_update_last_check_unix = 1_700_000_000;
        assert!(should_auto_check(&cfg, 1_700_000_000));

        // Offline Mode hard-blocks even when auto_update_enabled=true and interval=0
        cfg.network_offline_mode = true;
        assert!(!should_auto_check(&cfg, 1_700_000_000));
    }

    #[test]
    fn test_check_for_update_filters_drafts_prereleases_and_rejects_evil_asset_urls() {
        let cancel = AtomicBool::new(false);
        let releases_json = r#"[
            {
                "tag_name": "v2.2.0",
                "name": "Draft 2.2.0",
                "draft": true,
                "prerelease": false,
                "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.2.0",
                "assets": []
            },
            {
                "tag_name": "v2.1.0-rc.2",
                "name": "RC 2",
                "draft": false,
                "prerelease": true,
                "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0-rc.2",
                "body": "Release candidate 2",
                "assets": [
                    {
                        "name": "omenmon-gui.exe",
                        "browser_download_url": "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0-rc.2/omenmon-gui.exe",
                        "size": 102400
                    }
                ]
            },
            {
                "tag_name": "v2.0.1",
                "name": "Stable 2.0.1",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1",
                "body": "Bug fixes",
                "assets": [
                    {
                        "name": "omenmon-gui.exe",
                        "browser_download_url": "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/omenmon-gui.exe",
                        "size": 102400
                    }
                ]
            }
        ]"#;

        let latest_json = r#"{
            "tag_name": "v2.0.1",
            "name": "Stable 2.0.1",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1",
            "body": "Bug fixes",
            "assets": [
                {
                    "name": "omenmon-gui.exe",
                    "browser_download_url": "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/omenmon-gui.exe",
                    "size": 102400
                }
            ]
        }"#;

        let transport = MockTransport::new()
            .with_response(GITHUB_API_LATEST_URL, latest_json.as_bytes())
            .with_response(GITHUB_API_RELEASES_URL, releases_json.as_bytes());
        let svc = UpdaterService::new(transport);

        // Stable check from 2.0.0 picks v2.0.1 (ignoring draft 2.2.0 and prerelease 2.1.0-rc.2)
        let stable = svc
            .check_for_update("2.0.0", false, NetworkPolicy::ONLINE, &cancel)
            .unwrap();
        match stable {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.tag_name, "v2.0.1");
                assert!(!info.prerelease);
            }
            other => panic!("Expected UpdateAvailable(v2.0.1), got {:?}", other),
        }

        // Pre-release check from 2.0.0 picks v2.1.0-rc.2 (ignoring draft 2.2.0)
        let pre = svc
            .check_for_update("2.0.0", true, NetworkPolicy::ONLINE, &cancel)
            .unwrap();
        match pre {
            UpdateCheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.tag_name, "v2.1.0-rc.2");
                assert!(info.prerelease);
            }
            other => panic!("Expected UpdateAvailable(v2.1.0-rc.2), got {:?}", other),
        }

        // Already at 2.0.1 on stable channel -> UpToDate
        let up_to_date = svc
            .check_for_update("2.0.1", false, NetworkPolicy::ONLINE, &cancel)
            .unwrap();
        assert!(matches!(up_to_date, UpdateCheckOutcome::UpToDate { .. }));

        // Malicious asset download URL must be rejected
        let evil_json = r#"{
            "tag_name": "v2.9.9",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.9.9",
            "assets": [
                {
                    "name": "omenmon-gui.exe",
                    "browser_download_url": "https://evil.example.com/omenmon-gui.exe",
                    "size": 102400
                }
            ]
        }"#;
        let evil_svc = UpdaterService::new(
            MockTransport::new().with_response(GITHUB_API_LATEST_URL, evil_json.as_bytes()),
        );
        assert!(matches!(
            evil_svc.check_for_update("2.0.0", false, NetworkPolicy::ONLINE, &cancel),
            Err(UpdateError::HostNotAllowed(_))
        ));
    }

    #[test]
    fn test_download_rejects_one_bit_tamper_and_leaves_no_temp_or_modified_files() {
        let dir = TempDir::new().unwrap();
        let gui_exe = dir.path().join("omenmon-gui.exe");
        let original_gui = make_synthetic_pe(0x11, 1024);
        std::fs::write(&gui_exe, &original_gui).unwrap();

        let good_payload = make_synthetic_pe(0x22, 1024);
        let good_sha = sha256::sha256_hex(&good_payload).unwrap();

        // Flip exactly 1 bit in the downloaded payload
        let mut tampered_payload = good_payload.clone();
        tampered_payload[512] ^= 0x01;

        let sums_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/SHA256SUMS.txt";
        let gui_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/omenmon-gui.exe";
        let sums_content = format!("{}  omenmon-gui.exe\n", good_sha);

        let transport = MockTransport::new()
            .with_response(sums_url, sums_content.as_bytes())
            .with_response(gui_url, tampered_payload);
        let svc = UpdaterService::new(transport);

        let release = UpdateReleaseInfo {
            tag_name: "v2.0.1".into(),
            name: "v2.0.1".into(),
            version: SemVer::parse("2.0.1").unwrap(),
            prerelease: false,
            html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1".into(),
            published_at: String::new(),
            body: String::new(),
            assets: vec![
                ReleaseAsset {
                    name: CHECKSUMS_ASSET_NAME.into(),
                    download_url: sums_url.into(),
                    size: sums_content.len() as u64,
                },
                ReleaseAsset {
                    name: GUI_BINARY_ASSET_NAME.into(),
                    download_url: gui_url.into(),
                    size: 1024,
                },
            ],
        };

        let cancel = AtomicBool::new(false);
        let err = svc
            .download_verify_and_install_with_min_size(
                &release,
                &gui_exe,
                NetworkPolicy::ONLINE,
                &cancel,
                256,
                |_| {},
            )
            .unwrap_err();

        assert!(matches!(
            err,
            UpdateError::ChecksumMismatch { ref file, .. } if file == GUI_BINARY_ASSET_NAME
        ));

        // Existing binary MUST be completely untouched and zero temp files left behind
        assert_eq!(std::fs::read(&gui_exe).unwrap(), original_gui);
        let entries: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["omenmon-gui.exe".to_string()]);
    }

    #[test]
    fn test_atomic_swap_preserves_user_configs_updates_sibling_cli_and_cleans_old_artifacts() {
        let dir = TempDir::new().unwrap();
        let gui_exe = dir.path().join("omenmon-gui.exe");
        let cli_exe = dir.path().join("omenmon.exe");
        let config_xml = dir.path().join("OmenMon.xml");
        let autocal_xml = dir.path().join("OmenMon-AutoCal.xml");
        let fan_profile = dir.path().join("CustomCurve.xml");

        let old_gui = make_synthetic_pe(0x10, 1024);
        let old_cli = make_synthetic_pe(0x20, 1024);
        let new_gui = make_synthetic_pe(0xAA, 2048);
        let new_cli = make_synthetic_pe(0xBB, 1536);

        std::fs::write(&gui_exe, &old_gui).unwrap();
        std::fs::write(&cli_exe, &old_cli).unwrap();
        std::fs::write(
            &config_xml,
            b"<OmenMon><Config>USER_SETTINGS</Config></OmenMon>",
        )
        .unwrap();
        std::fs::write(
            &autocal_xml,
            b"<AutoCalibration>CALIBRATED</AutoCalibration>",
        )
        .unwrap();
        std::fs::write(
            &fan_profile,
            b"<OmenMonFanProfile>KEEP_ME</OmenMonFanProfile>",
        )
        .unwrap();

        let new_gui_sha = sha256::sha256_hex(&new_gui).unwrap();
        let new_cli_sha = sha256::sha256_hex(&new_cli).unwrap();

        let sums_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.1/SHA256SUMS.txt";
        let gui_url = "https://objects.githubusercontent.com/release/omenmon-gui.exe";
        let cli_url = "https://release-assets.githubusercontent.com/release/omenmon.exe";
        let sums_content = format!(
            "{}  omenmon-gui.exe\r\n{}  omenmon.exe\r\n",
            new_gui_sha, new_cli_sha
        );

        let transport = MockTransport::new()
            .with_response(sums_url, sums_content.as_bytes())
            .with_response(gui_url, new_gui.clone())
            .with_response(cli_url, new_cli.clone());
        let svc = UpdaterService::new(transport);

        let release = UpdateReleaseInfo {
            tag_name: "v2.0.1".into(),
            name: "v2.0.1".into(),
            version: SemVer::parse("2.0.1").unwrap(),
            prerelease: false,
            html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.1".into(),
            published_at: "2026-12-28T00:00:00Z".into(),
            body: "Release notes".into(),
            assets: vec![
                ReleaseAsset {
                    name: CHECKSUMS_ASSET_NAME.into(),
                    download_url: sums_url.into(),
                    size: sums_content.len() as u64,
                },
                ReleaseAsset {
                    name: GUI_BINARY_ASSET_NAME.into(),
                    download_url: gui_url.into(),
                    size: new_gui.len() as u64,
                },
                ReleaseAsset {
                    name: CLI_BINARY_ASSET_NAME.into(),
                    download_url: cli_url.into(),
                    size: new_cli.len() as u64,
                },
            ],
        };

        let cancel = AtomicBool::new(false);
        let mut stages = Vec::new();
        let result = svc
            .download_verify_and_install_with_min_size(
                &release,
                &gui_exe,
                NetworkPolicy::ONLINE,
                &cancel,
                256,
                |p| stages.push(p.stage),
            )
            .unwrap();

        assert_eq!(result.release_tag, "v2.0.1");
        assert_eq!(result.gui_sha256, new_gui_sha);
        assert_eq!(result.cli_sha256.as_deref(), Some(new_cli_sha.as_str()));
        assert!(stages.contains(&UpdateStage::DownloadingChecksums));
        assert!(stages.contains(&UpdateStage::VerifyingChecksum));
        assert!(stages.contains(&UpdateStage::Completed));

        // New binaries are active; old binaries backed up to .old
        assert_eq!(std::fs::read(&gui_exe).unwrap(), new_gui);
        assert_eq!(std::fs::read(&cli_exe).unwrap(), new_cli);
        assert_eq!(std::fs::read(&result.backup_gui_exe).unwrap(), old_gui);
        assert_eq!(
            std::fs::read(result.backup_cli_exe.as_ref().unwrap()).unwrap(),
            old_cli
        );

        // User config files MUST be byte-for-byte untouched
        assert_eq!(
            std::fs::read(&config_xml).unwrap(),
            b"<OmenMon><Config>USER_SETTINGS</Config></OmenMon>"
        );
        assert_eq!(
            std::fs::read(&autocal_xml).unwrap(),
            b"<AutoCalibration>CALIBRATED</AutoCalibration>"
        );
        assert_eq!(
            std::fs::read(&fan_profile).unwrap(),
            b"<OmenMonFanProfile>KEEP_ME</OmenMonFanProfile>"
        );

        // Leftover staging temp + .old cleanup removes ONLY update artifacts
        let stray_temp = dir.path().join(".omenmon-gui.exe.update.new");
        std::fs::write(&stray_temp, b"leftover").unwrap();
        cleanup_old_update_artifacts(dir.path());

        assert!(!result.backup_gui_exe.exists());
        assert!(!result.backup_cli_exe.as_ref().unwrap().exists());
        assert!(!stray_temp.exists());
        assert!(gui_exe.exists());
        assert!(cli_exe.exists());
        assert!(config_xml.exists());
        assert!(autocal_xml.exists());
        assert!(fan_profile.exists());
    }

    #[test]
    fn test_swap_staged_binaries_rolls_back_completely_on_failure() {
        let dir = TempDir::new().unwrap();
        let gui_cur = dir.path().join("omenmon-gui.exe");
        let gui_stage = dir.path().join(".omenmon-gui.exe.update.new");
        let gui_bak = dir.path().join("omenmon-gui.exe.old");
        let cli_cur = dir.path().join("omenmon.exe");
        let cli_stage = dir.path().join(".omenmon.exe.update.new");
        let cli_bak = dir.path().join("omenmon.exe.old");

        // Case 1: Fail on step 2 (gui_stage -> gui_cur) -> gui_cur restored from gui_bak
        std::fs::write(&gui_cur, b"OLD_GUI").unwrap();
        std::fs::write(&gui_stage, b"NEW_GUI").unwrap();
        let mut move_idx = 0usize;
        let err = swap_staged_binaries(&gui_cur, &gui_stage, &gui_bak, None, |src, dst| {
            move_idx += 1;
            if move_idx == 2 {
                return Err(UpdateError::Io("simulated step 2 failure".into()));
            }
            move_file_replace_win32(src, dst)
        })
        .unwrap_err();
        assert!(matches!(err, UpdateError::Io(_)));
        assert_eq!(std::fs::read(&gui_cur).unwrap(), b"OLD_GUI");
        assert!(!gui_bak.exists());

        // Case 2: Fail on step 4 (cli_stage -> cli_cur) -> BOTH gui_cur and cli_cur restored
        std::fs::write(&gui_cur, b"OLD_GUI_2").unwrap();
        std::fs::write(&gui_stage, b"NEW_GUI_2").unwrap();
        std::fs::write(&cli_cur, b"OLD_CLI_2").unwrap();
        std::fs::write(&cli_stage, b"NEW_CLI_2").unwrap();
        let mut move_idx2 = 0usize;
        let err2 = swap_staged_binaries(
            &gui_cur,
            &gui_stage,
            &gui_bak,
            Some((&cli_cur, &cli_stage, &cli_bak)),
            |src, dst| {
                move_idx2 += 1;
                if move_idx2 == 4 {
                    return Err(UpdateError::Io("simulated step 4 failure".into()));
                }
                move_file_replace_win32(src, dst)
            },
        )
        .unwrap_err();
        assert!(matches!(err2, UpdateError::Io(_)));
        assert_eq!(std::fs::read(&gui_cur).unwrap(), b"OLD_GUI_2");
        assert_eq!(std::fs::read(&cli_cur).unwrap(), b"OLD_CLI_2");
        assert!(!gui_bak.exists());
        assert!(!cli_bak.exists());
    }

    #[test]
    fn test_cli_binary_identity_updates_cli_and_optional_sibling_gui() {
        assert!(is_cli_binary_path(Path::new(r"C:\OmenMon\omenmon.exe")));
        assert!(is_cli_binary_path(Path::new(r"C:\OmenMon\OMENMON.EXE")));
        assert!(!is_cli_binary_path(Path::new(
            r"C:\OmenMon\omenmon-gui.exe"
        )));

        let make_fake_pe = |len: usize, fill: u8| -> Vec<u8> {
            let mut buf = vec![fill; len];
            buf[0] = b'M';
            buf[1] = b'Z';
            buf
        };

        let old_cli = make_fake_pe(512, 0x11);
        let new_cli = make_fake_pe(512, 0x22);
        let old_gui = make_fake_pe(512, 0x33);
        let new_gui = make_fake_pe(512, 0x44);
        let new_cli_sha = sha256::sha256_hex(&new_cli).unwrap();
        let new_gui_sha = sha256::sha256_hex(&new_gui).unwrap();

        let sums_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.0.2/SHA256SUMS.txt";
        let gui_url = "https://objects.githubusercontent.com/release/omenmon-gui.exe";
        let cli_url = "https://release-assets.githubusercontent.com/release/omenmon.exe";
        let sums_content = format!(
            "{}  omenmon-gui.exe\r\n{}  omenmon.exe\r\n",
            new_gui_sha, new_cli_sha
        );

        let release = UpdateReleaseInfo {
            tag_name: "v2.0.2".into(),
            name: "v2.0.2".into(),
            version: SemVer::parse("2.0.2").unwrap(),
            prerelease: false,
            html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.0.2".into(),
            published_at: "2026-12-29T00:00:00Z".into(),
            body: "CLI updater test".into(),
            assets: vec![
                ReleaseAsset {
                    name: CHECKSUMS_ASSET_NAME.into(),
                    download_url: sums_url.into(),
                    size: sums_content.len() as u64,
                },
                ReleaseAsset {
                    name: GUI_BINARY_ASSET_NAME.into(),
                    download_url: gui_url.into(),
                    size: new_gui.len() as u64,
                },
                ReleaseAsset {
                    name: CLI_BINARY_ASSET_NAME.into(),
                    download_url: cli_url.into(),
                    size: new_cli.len() as u64,
                },
            ],
        };

        // Case 1: Solo CLI (`omenmon.exe` without sibling GUI) -> updates CLI only, never writes GUI bytes to CLI.
        let solo_dir = TempDir::new().unwrap();
        let solo_cli = solo_dir.path().join("omenmon.exe");
        std::fs::write(&solo_cli, &old_cli).unwrap();
        let transport1 = MockTransport::new()
            .with_response(sums_url, sums_content.as_bytes())
            .with_response(gui_url, new_gui.clone())
            .with_response(cli_url, new_cli.clone());
        let svc1 = UpdaterService::new(transport1);
        let cancel = AtomicBool::new(false);
        let res1 = svc1
            .download_verify_and_install_with_min_size(
                &release,
                &solo_cli,
                NetworkPolicy::ONLINE,
                &cancel,
                256,
                |_| {},
            )
            .unwrap();
        assert_eq!(std::fs::read(&solo_cli).unwrap(), new_cli);
        assert_eq!(res1.cli_sha256.as_deref(), Some(new_cli_sha.as_str()));
        assert!(!solo_dir.path().join("omenmon-gui.exe").exists());
        assert!(
            std::fs::read_dir(solo_dir.path())
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().contains(".update.")),
            "No staging directory may remain after successful update"
        );

        // Case 2: CLI with sibling GUI -> updates BOTH binaries with their respective payloads.
        let pair_dir = TempDir::new().unwrap();
        let pair_cli = pair_dir.path().join("omenmon.exe");
        let pair_gui = pair_dir.path().join("omenmon-gui.exe");
        std::fs::write(&pair_cli, &old_cli).unwrap();
        std::fs::write(&pair_gui, &old_gui).unwrap();
        let transport2 = MockTransport::new()
            .with_response(sums_url, sums_content.as_bytes())
            .with_response(gui_url, new_gui.clone())
            .with_response(cli_url, new_cli.clone());
        let svc2 = UpdaterService::new(transport2);
        let res2 = svc2
            .download_verify_and_install_with_min_size(
                &release,
                &pair_cli,
                NetworkPolicy::ONLINE,
                &cancel,
                256,
                |_| {},
            )
            .unwrap();
        assert_eq!(std::fs::read(&pair_cli).unwrap(), new_cli);
        assert_eq!(std::fs::read(&pair_gui).unwrap(), new_gui);
        assert_eq!(res2.gui_sha256, new_gui_sha);
        assert_eq!(res2.cli_sha256.as_deref(), Some(new_cli_sha.as_str()));
    }

    #[test]
    fn test_authenticode_downgrade_policy_blocks_signed_to_unsigned_and_tamper() {
        // Signed current binary requires signed downloaded binary.
        assert!(
            verify_authenticode_downgrade_policy(
                AuthenticodeStatus::ValidSigned,
                AuthenticodeStatus::ValidSigned,
                "omenmon-gui.exe"
            )
            .is_ok()
        );
        assert!(matches!(
            verify_authenticode_downgrade_policy(
                AuthenticodeStatus::ValidSigned,
                AuthenticodeStatus::Unsigned,
                "omenmon-gui.exe"
            ),
            Err(UpdateError::SignatureVerificationFailed(_))
        ));
        assert!(matches!(
            verify_authenticode_downgrade_policy(
                AuthenticodeStatus::ValidSigned,
                AuthenticodeStatus::InvalidOrUntrusted(0x800B_0100),
                "omenmon-gui.exe"
            ),
            Err(UpdateError::SignatureVerificationFailed(_))
        ));

        // Unsigned community/dev build allows unsigned download (verified by SHA-256),
        // but rejects explicitly tampered / distrusted signatures.
        assert!(
            verify_authenticode_downgrade_policy(
                AuthenticodeStatus::Unsigned,
                AuthenticodeStatus::Unsigned,
                "omenmon-gui.exe"
            )
            .is_ok()
        );
        assert!(matches!(
            verify_authenticode_downgrade_policy(
                AuthenticodeStatus::Unsigned,
                AuthenticodeStatus::InvalidOrUntrusted(0x8009_6010),
                "omenmon-gui.exe"
            ),
            Err(UpdateError::SignatureVerificationFailed(_))
        ));
    }
}
