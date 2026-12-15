// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-dpkg-deb — `dpkg-deb(1)`-compatible `.deb` archive tool.
//!//! Operations mirror Debian `dpkg-deb` 1.22.x:
//!
//! - `-b/--build <dir> [<deb>]` — build a `.deb` from a package tree
//!   (`<dir>/DEBIAN/control` required; `conffiles`, maintainer scripts,
//!   and other `DEBIAN/` members land in `control.tar.*`; everything else
//!   becomes `data.tar.*`).
//! - `-c/--contents` — `tar tvf`-style listing of `data.tar.*`.
//! - `-I/--info [cfile…]` — archive header, control-member listing, and
//!   control-file contents (or selected control components).
//! - `-f/--field [cfield…]` — `Field: value` lines from `control`.
//! - `-W/--show [--showformat FMT]` — field-template output.
//! - `-e/--control`, `-x/--extract`, `-X/--vextract`, `-R/--raw-extract`.
//! - `--ctrl-tarfile`, `--fsys-tarfile` — decompressed tar streams.
//!
//! Archive handling reuses `sigmaos_dpkg::DebArchive` for `ar` parsing and
//! member decompression; tar walking/writing uses the `tar` crate.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sigmaos_dpkg::{DebArchive, DebError};

/// Errors produced by dpkg-deb operations.
#[derive(Debug)]
pub enum DebToolError {
    /// I/O failure (message already formatted for display).
    Io(String),
    /// `.deb` archive parse/decompress failure.
    Deb(DebError),
    /// Control-file parse/validation failure during `-b`.
    Control(String),
    /// Usage error (exit code 2 semantics live in the CLI layer).
    Usage(String),
    /// Fully-formatted diagnostic printed verbatim (multi-line, already
    /// carries `dpkg-deb:` prefixes).
    Raw(String),
}

impl fmt::Display for DebToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) | Self::Control(m) | Self::Usage(m) | Self::Raw(m) => write!(f, "{m}"),
            Self::Deb(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DebToolError {}

impl From<DebError> for DebToolError {
    fn from(e: DebError) -> Self {
        Self::Deb(e)
    }
}

impl From<io::Error> for DebToolError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// Read and parse a `.deb` file.
pub fn load_deb(path: &Path) -> Result<DebArchive, DebToolError> {
    let bytes = fs::read(path).map_err(|e| {
        DebToolError::Io(format!(
            "failed to read archive '{}': {}",
            path.display(),
            io_err_str(&e)
        ))
    })?;
    DebArchive::parse(&bytes).map_err(DebToolError::Deb)
}

/// strerror-style message without the "(os error N)" suffix.
fn io_err_str(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(2) => "No such file or directory".to_string(),
        Some(13) => "Permission denied".to_string(),
        Some(21) => "Is a directory".to_string(),
        Some(20) => "Not a directory".to_string(),
        _ => e.to_string(),
    }
}

// ---------------------------------------------------------------------------
// deb822 stanza parsing (ordered fields, multiline values preserved)
// ---------------------------------------------------------------------------

/// A parsed control stanza: ordered `(name, value)` pairs. Multiline field
/// values keep their embedded newlines (unlike `sigmaos_dpkg::Control`,
/// which unfolds them — `-f`/`-I` need the raw text).
#[derive(Debug, Clone, Default)]
pub struct Stanza {
    pub fields: Vec<(String, String)>,
    /// 1-based line number of the stanza's first field (for diagnostics).
    pub start_line: usize,
}

impl Stanza {
    /// First value for `name` (case-insensitive field lookup).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Canonical (first-seen) spelling of a field name.
    pub fn canonical(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(k, _)| k.as_str())
    }
}

/// Parse a deb822 document into stanzas (paragraph-separated).
pub fn parse_stanzas(text: &str) -> Vec<Stanza> {
    let mut out = Vec::new();
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut start_line = 1usize;
    let mut lineno = 0usize;
    for line in text.lines() {
        lineno += 1;
        if line.trim().is_empty() {
            if !fields.is_empty() {
                out.push(Stanza {
                    fields: std::mem::take(&mut fields),
                    start_line,
                });
            }
            start_line = lineno + 1;
            continue;
        }
        if fields.is_empty() {
            start_line = lineno;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, v)) = fields.last_mut() {
                v.push('\n');
                v.push_str(line.trim_start_matches([' ', '\t']));
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            fields.push((
                k.trim().to_string(),
                v.strip_prefix(' ').unwrap_or(v).to_string(),
            ));
        }
    }
    if !fields.is_empty() {
        out.push(Stanza { fields, start_line });
    }
    out
}

/// The `control` member of a `.deb`, parsed as a stanza.
pub fn control_stanza(deb: &DebArchive) -> Result<Stanza, DebToolError> {
    let tar = deb.control_tar_bytes()?;
    let (name, data) = tar_file_bytes(&tar, "control")
        .ok_or(DebToolError::Deb(DebError::MissingMember("control")))?;
    let _ = name;
    let text = String::from_utf8_lossy(&data).to_string();
    Ok(parse_stanzas(&text).into_iter().next().unwrap_or_default())
}

/// `(path, bytes)` of a regular file inside a decompressed tar stream.
fn tar_file_bytes(tar: &[u8], wanted: &str) -> Option<(String, Vec<u8>)> {
    let mut archive = tar::Archive::new(tar);
    for entry in archive.entries().ok()? {
        let mut entry = entry.ok()?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().ok()?.to_string_lossy().to_string();
        let normalized = path.trim_start_matches("./").to_string();
        if normalized == wanted || path == wanted {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf).ok()?;
            return Some((normalized, buf));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// tar metadata model + `tar tvf` listing
// ---------------------------------------------------------------------------

/// Kind of tar entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
    /// Symbolic link.
    Symlink,
    /// Hard link.
    Hardlink,
    /// Anything else (device, fifo, …).
    Other,
}

/// Metadata for one tar entry (no file data).
#[derive(Debug, Clone)]
pub struct TarMeta {
    /// Path as stored in the archive (keeps the `./` prefix).
    pub path: String,
    pub kind: TarKind,
    /// Permission bits (incl. setuid/setgid/sticky).
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub uname: String,
    pub gname: String,
    pub size: u64,
    /// Seconds since epoch.
    pub mtime: i64,
    /// Link target for symlinks/hardlinks.
    pub link_name: String,
}

/// Walk a decompressed tar stream and collect entry metadata.
pub fn tar_metas(tar: &[u8]) -> io::Result<Vec<TarMeta>> {
    let mut archive = tar::Archive::new(tar);
    let mut out = Vec::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let header = entry.header();
        let et = header.entry_type();
        let kind = if et.is_file() {
            TarKind::File
        } else if et.is_dir() {
            TarKind::Dir
        } else if et.is_symlink() {
            TarKind::Symlink
        } else if et.is_hard_link() {
            TarKind::Hardlink
        } else {
            TarKind::Other
        };
        let path = entry
            .path()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_string_lossy()
            .to_string();
        let (uname, gname) = owner_names(header);
        out.push(TarMeta {
            path,
            kind,
            mode: header.mode().unwrap_or(0),
            uid: header.uid().unwrap_or(0) as u32,
            gid: header.gid().unwrap_or(0) as u32,
            uname,
            gname,
            size: header.size().unwrap_or(0),
            mtime: header.mtime().unwrap_or(0) as i64,
            link_name: header
                .link_name()
                .ok()
                .flatten()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
        });
        // Skip entry data so the next header is reached quickly.
        let mut entry = entry;
        io::copy(&mut entry, &mut io::sink())?;
    }
    Ok(out)
}

/// Extract `uname`/`gname` strings from a tar header when present.
fn owner_names(header: &tar::Header) -> (String, String) {
    let bytes = header.as_bytes();
    let gnu_uname = &bytes[265..297];
    let gnu_gname = &bytes[297..329];
    (cstr(gnu_uname), cstr(gnu_gname))
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).to_string()
}

/// Owner display for `tar tvf`: `uname/gname` when names exist, else `uid/gid`.
pub fn owner_display(m: &TarMeta) -> String {
    if !m.uname.is_empty() || !m.gname.is_empty() {
        format!("{}/{}", m.uname, m.gname)
    } else {
        format!("{}/{}", m.uid, m.gid)
    }
}

/// 10-character mode string like `drwxr-xr-x` / `-rwxr-xr-x` / `lrwxrwxrwx`.
pub fn mode_string(kind: TarKind, mode: u32) -> String {
    let c = match kind {
        TarKind::File => '-',
        TarKind::Dir => 'd',
        TarKind::Symlink => 'l',
        TarKind::Hardlink => 'h',
        TarKind::Other => '?',
    };
    let mut s = String::with_capacity(10);
    s.push(c);
    let flags = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (bit, ch) in flags {
        s.push(if mode & bit != 0 { ch } else { '-' });
    }
    // setuid/setgid/sticky occupy the x positions of user/group/other.
    let mut out = s.into_bytes();
    if mode & 0o4000 != 0 {
        out[3] = if out[3] == b'x' { b's' } else { b'S' };
    }
    if mode & 0o2000 != 0 {
        out[6] = if out[6] == b'x' { b's' } else { b'S' };
    }
    if mode & 0o1000 != 0 {
        out[9] = if out[9] == b'x' { b't' } else { b'T' };
    }
    String::from_utf8(out).unwrap()
}

/// Format an mtime as `YYYY-MM-DD HH:MM` in local time (tar tvf style).
pub fn fmt_mtime(mtime: i64) -> String {
    let Some(dt) = chrono::DateTime::from_timestamp(mtime, 0) else {
        return " ".repeat(16);
    };
    dt.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// Escape a member name or link target the way GNU tar's default quoting
/// does for `tar -t`: backslash and control characters become C-style
/// escapes (`\n`, `\t`, `\ooo`), everything else stays literal.
fn tar_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'\\' => out.push_str("\\\\"),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03o}")),
        }
    }
    out
}

/// `tar tvf` listing for a sequence of entries, matching GNU tar 1.35's
/// `list.c`: the "user/group size" block is right-aligned to `ugswidth`
/// (starts at 19, grows to the widest block seen so far) and the timestamp
/// is left-aligned to `datewidth` (starts at 15, likewise grows).
fn tvf_listing(metas: &[TarMeta]) -> String {
    let mut ugswidth = 19usize;
    let mut datewidth = "YYYY-MM-DD HH:MM".len() - 1;
    let mut out = String::new();
    for m in metas {
        // user/group fall back to numeric ids independently.
        let user_owned;
        let user = if m.uname.is_empty() {
            user_owned = m.uid.to_string();
            user_owned.as_str()
        } else {
            m.uname.as_str()
        };
        let group_owned;
        let group = if m.gname.is_empty() {
            group_owned = m.gid.to_string();
            group_owned.as_str()
        } else {
            m.gname.as_str()
        };
        let size = m.size.to_string();
        let stamp = fmt_mtime(m.mtime);
        let pad = user.len() + 1 + group.len() + 1 + size.len();
        if pad > ugswidth {
            ugswidth = pad;
        }
        if stamp.len() > datewidth {
            datewidth = stamp.len();
        }
        let size_width = ugswidth - pad + size.len();
        out.push_str(&mode_string(m.kind, m.mode));
        out.push(' ');
        out.push_str(user);
        out.push('/');
        out.push_str(group);
        out.push(' ');
        out.push_str(&format!("{:>size_width$}", size));
        out.push(' ');
        out.push_str(&format!("{:<datewidth$}", stamp));
        out.push(' ');
        out.push_str(&tar_quote(&m.path));
        match m.kind {
            TarKind::Symlink => {
                out.push_str(" -> ");
                out.push_str(&tar_quote(&m.link_name));
            }
            TarKind::Hardlink => {
                out.push_str(" link to ");
                out.push_str(&tar_quote(&m.link_name));
            }
            _ => {}
        }
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// -c / --contents
// ---------------------------------------------------------------------------

/// `dpkg-deb -c`: `tar tvf` listing of `data.tar.*`.
pub fn contents(deb_path: &Path, deb: &DebArchive) -> Result<String, DebToolError> {
    let _ = deb_path;
    let tar = deb.data_tar_bytes()?;
    let metas = tar_metas(&tar)?;
    Ok(tvf_listing(&metas))
}

// ---------------------------------------------------------------------------
// -I / --info
// ---------------------------------------------------------------------------

/// `info_interpreter()` from dpkg-deb-info.c: returns the `#!…` string
/// when the file starts with a shebang. The line count is always the
/// total number of '\n' bytes (the interpreter scan cannot skip any).
fn info_interpreter(data: &[u8]) -> Option<String> {
    if data.len() < 2 || data[0] != b'#' || data[1] != b'!' {
        return None;
    }
    let mut i = 2;
    while i < data.len() && data[i] == b' ' {
        i += 1;
    }
    let mut raw = vec![b'#', b'!'];
    // il counts from 2; INTERPRETER_MAX is 1024.
    while raw.len() < 1024 && i < data.len() && !c_isspace(data[i]) {
        raw.push(data[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// One `-I` member line, matching info_list()'s two printf formats
/// (`%-20.127s` / `%.127s` truncate at 127 bytes).
fn info_member_line(
    size: u64,
    lines: usize,
    exec: bool,
    name: &str,
    interp: Option<&str>,
) -> String {
    let marker = if exec { "*" } else { " " };
    let trunc = |s: &str| -> String { s.chars().take(127).collect() };
    match interp {
        Some(it) => format!(
            "{size:>8} bytes, {lines:>5} lines   {marker}  {:<20} {}\n",
            trunc(name),
            trunc(it)
        ),
        None => format!(
            "{size:>8} bytes, {lines:>5} lines   {marker}  {}\n",
            trunc(name)
        ),
    }
}

/// `dpkg-deb -I deb` → archive header + member listing + control contents.
/// `dpkg-deb -I deb cfile…` → raw contents of the named control members.
pub fn info(
    deb_path: &Path,
    deb: &DebArchive,
    cfiles: &[String],
) -> Result<(String, bool), DebToolError> {
    if !cfiles.is_empty() {
        return info_components(&deb_path.display().to_string(), deb, cfiles);
    }
    let total_size = fs::metadata(deb_path).map(|m| m.len()).unwrap_or(0);
    let ctrl_member_size = deb
        .control_tar_name()
        .and_then(|n| deb.member(n))
        .map(|m| m.data.len() as u64)
        .unwrap_or(0);
    let mut out = String::new();
    out.push_str(" new Debian package, version 2.0.\n");
    out.push_str(&format!(
        " size {total_size} bytes: control archive={ctrl_member_size} bytes.\n"
    ));
    // Member listing: top-level entries of control.tar only. dpkg-deb stats
    // each extracted member (following symlinks): a regular file shows
    // size/line-count, anything else "not a plain file", and a stat failure
    // (e.g. dangling symlink) is reported on stderr and skipped.
    let tar = deb.control_tar_bytes()?;
    let entries = tar_entries_full(&tar)?;
    let cfs = control_fs(&entries);
    let metas = tar_metas(&tar)?;
    // scandir() + alphasort(): top-level members in byte-wise name order.
    let mut names: Vec<String> = metas
        .iter()
        .map(|m| {
            m.path
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string()
        })
        .filter(|n| !n.is_empty() && !n.contains('/'))
        .collect();
    names.sort();
    names.dedup();
    let mut list_failed = false;
    for name in &names {
        match resolve_cfile(name, &cfs.files, &cfs.dirs, &cfs.links) {
            VRes::File(e) => {
                let lines = e.data.iter().filter(|&&b| b == b'\n').count();
                let interp = info_interpreter(&e.data);
                out.push_str(&info_member_line(
                    e.data.len() as u64,
                    lines,
                    e.mode & 0o100 != 0,
                    name,
                    interp.as_deref(),
                ));
            }
            VRes::Dir => {
                out.push_str(&format!("     not a plain file          {name}\n"));
            }
            res @ (VRes::Missing | VRes::Enotdir | VRes::Eloop) => {
                let why = match res {
                    VRes::Eloop => "Too many levels of symbolic links",
                    VRes::Enotdir => "Not a directory",
                    _ => "No such file or directory",
                };
                eprintln!(
                    "dpkg-deb: error: cannot stat '{name}' (in '{}'): {why}",
                    fake_tmpdir()
                );
                list_failed = true;
                break;
            }
        }
    }
    // Then the control file itself, each line indented one space, bytes
    // verbatim; a stat failure above aborts before this point.
    if !list_failed {
        if let Some((_, data)) = tar_file_bytes(&tar, "control") {
            for chunk in data.split_inclusive(|&b| b == b'\n') {
                out.push(' ');
                out.push_str(&String::from_utf8_lossy(chunk));
            }
            if !data.ends_with(b"\n") && !data.is_empty() {
                out.push('\n');
            }
        }
    }
    Ok((out, list_failed))
}

/// Full tar entries incl. file data (for small control tarballs).
struct FullEntry {
    path: String,
    kind: TarKind,
    mode: u32,
    link_name: String,
    data: Vec<u8>,
}

fn tar_entries_full(tar: &[u8]) -> io::Result<Vec<FullEntry>> {
    let mut archive = tar::Archive::new(tar);
    let mut out = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let header = entry.header();
        let et = header.entry_type();
        let kind = if et.is_file() {
            TarKind::File
        } else if et.is_dir() {
            TarKind::Dir
        } else if et.is_symlink() {
            TarKind::Symlink
        } else if et.is_hard_link() {
            TarKind::Hardlink
        } else {
            TarKind::Other
        };
        let path = entry
            .path()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_string_lossy()
            .to_string();
        let mode = header.mode().unwrap_or(0);
        let link_name = header
            .link_name()
            .ok()
            .flatten()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut data = Vec::new();
        if kind == TarKind::File {
            entry.read_to_end(&mut data)?;
        } else {
            io::copy(&mut entry, &mut io::sink())?;
        }
        out.push(FullEntry {
            path,
            kind,
            mode,
            link_name,
            data,
        });
    }
    Ok(out)
}

/// Outcome of resolving a cfile path inside the virtual control.tar tree.
enum VRes<'a> {
    /// Regular file member.
    File(&'a FullEntry),
    /// Directory (or the archive root).
    Dir,
    /// A non-directory was used as a path component.
    Enotdir,
    /// Symlink loop.
    Eloop,
    /// Nothing exists at the resolved path.
    Missing,
}

/// Resolve `want` (a cfile path) against the virtual control.tar contents
/// with kernel-like semantics: `.`/`..` collapse lexically, symlinks are
/// followed component-wise, and paths may not escape the archive root.
fn resolve_cfile<'a>(
    want: &str,
    files: &BTreeMap<String, &'a FullEntry>,
    dirs: &std::collections::BTreeSet<String>,
    links: &BTreeMap<String, String>,
) -> VRes<'a> {
    let mut parts: Vec<String> = Vec::new();
    // Queue of remaining components; symlink splices push back onto it.
    let mut queue: std::collections::VecDeque<String> = want
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .map(str::to_string)
        .collect();
    let trailing_slash = want.ends_with('/');
    let mut guard = 0usize;
    while let Some(comp) = queue.pop_front() {
        if comp == ".." {
            if parts.is_empty() {
                continue;
            }
            // ".." requires the current path to be a directory: a regular
            // file gives ENOTDIR, a nonexistent one ENOENT.
            let prefix = parts.join("/");
            if files.contains_key(&prefix) {
                return VRes::Enotdir;
            }
            if !dirs.contains(&prefix) {
                return VRes::Missing;
            }
            parts.pop();
            continue;
        }
        // ENOTDIR: a regular file sits where a directory is required.
        let prefix = parts.join("/");
        if !prefix.is_empty() && files.contains_key(&prefix) {
            return VRes::Enotdir;
        }
        parts.push(comp);
        let path = parts.join("/");
        if let Some(target) = links.get(&path) {
            parts.pop();
            guard += 1;
            if guard > 40 {
                return VRes::Eloop;
            }
            // Splice the link target: absolute targets restart at the
            // archive root, relative ones resolve against the link's dir
            // (which is `parts` after the pop).
            if target.starts_with('/') {
                parts.clear();
            }
            let mut rest: std::collections::VecDeque<String> = target
                .split('/')
                .filter(|c| !c.is_empty() && *c != ".")
                .map(str::to_string)
                .collect();
            rest.extend(queue.drain(..));
            queue = rest;
        }
    }
    let path = parts.join("/");
    if path.is_empty() {
        return VRes::Dir;
    }
    if let Some(e) = files.get(&path) {
        // A trailing slash on a regular file is ENOTDIR to the kernel.
        return if trailing_slash {
            VRes::Enotdir
        } else {
            VRes::File(e)
        };
    }
    if dirs.contains(&path) {
        return VRes::Dir;
    }
    VRes::Missing
}

/// Virtual view of a control.tar's contents, used to emulate the
/// extract-then-stat behaviour of real dpkg-deb.
struct ControlFs<'a> {
    files: BTreeMap<String, &'a FullEntry>,
    dirs: std::collections::BTreeSet<String>,
    links: BTreeMap<String, String>,
}

/// Index tar entries into the virtual tree: files by path, dirs (explicit +
/// implied ancestors), links (symlinks/hardlinks) by path — all without the
/// leading "./".
fn control_fs<'a>(entries: &'a [FullEntry]) -> ControlFs<'a> {
    let mut fs = ControlFs {
        files: BTreeMap::new(),
        dirs: std::collections::BTreeSet::new(),
        links: BTreeMap::new(),
    };
    for e in entries {
        let name = e.path.trim_start_matches("./").trim_end_matches('/');
        if name.is_empty() {
            continue;
        }
        // Every ancestor prefix is an implied directory.
        let mut p = String::new();
        for comp in name.split('/') {
            if !p.is_empty() {
                p.push('/');
            }
            p.push_str(comp);
            if p != name {
                fs.dirs.insert(p.clone());
            }
        }
        match e.kind {
            TarKind::File => {
                fs.files.insert(name.to_string(), e);
            }
            TarKind::Dir => {
                fs.dirs.insert(name.to_string());
            }
            TarKind::Symlink | TarKind::Hardlink => {
                fs.links.insert(name.to_string(), e.link_name.clone());
            }
            _ => {}
        }
    }
    fs
}

/// Pseudo-random tempdir name matching dpkg-deb's `/tmp/dpkg-deb.XXXXXX`
/// diagnostics (the real suffix is random, so byte-identity is impossible;
/// the shape is preserved).
fn fake_tmpdir() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!(
        "{}/dpkg-deb.{:06X}",
        std::env::temp_dir().display(),
        (std::process::id() as u64) ^ nanos
    )
}

/// `dpkg-deb -I deb cfile…`: print raw contents of named control members.
/// Missing members are reported but do not stop output; a member that
/// exists but cannot be read as a file aborts the remaining cfiles.
pub fn info_components(
    deb_name: &str,
    deb: &DebArchive,
    cfiles: &[String],
) -> Result<(String, bool), DebToolError> {
    let tar = deb.control_tar_bytes()?;
    let entries = tar_entries_full(&tar)?;
    let fs = control_fs(&entries);
    let mut out = String::new();
    let mut missing = 0usize;
    let mut failed = false;
    for want in cfiles {
        match resolve_cfile(want, &fs.files, &fs.dirs, &fs.links) {
            VRes::File(e) => {
                out.push_str(&String::from_utf8_lossy(&e.data));
                if !e.data.ends_with(b"\n") {
                    out.push('\n');
                }
            }
            VRes::Missing => {
                missing += 1;
                eprintln!("dpkg-deb: '{deb_name}' contains no control component '{want}'");
            }
            res @ (VRes::Dir | VRes::Enotdir | VRes::Eloop) => {
                let tmp = fake_tmpdir();
                let why = match res {
                    VRes::Enotdir => format!(
                        "open component '{want}' (in {tmp}) failed in an unexpected way: Not a directory"
                    ),
                    VRes::Eloop => format!(
                        "cannot extract control file '{tmp}/{want}' from '{deb_name}': failed to read (Too many levels of symbolic links)"
                    ),
                    _ => format!(
                        "cannot extract control file '{tmp}/{want}' from '{deb_name}': failed to read (Is a directory)"
                    ),
                };
                eprintln!("dpkg-deb: error: {why}");
                failed = true;
                break;
            }
        }
    }
    if missing > 0 && !failed {
        eprintln!(
            "dpkg-deb: error: {missing} requested control component{} missing",
            if missing == 1 { " is" } else { "s are" }
        );
        failed = true;
    }
    Ok((out, failed))
}

// ---------------------------------------------------------------------------
// -f / --field and -W / --show
// ---------------------------------------------------------------------------

/// `dpkg-deb -f deb [fields…]`: `parsedb`-validated field output. No field
/// arguments dumps the raw control file without parsing.
pub fn field(deb: &DebArchive, fields: &[String]) -> Result<String, DebToolError> {
    let text = control_text(deb)?;
    if fields.is_empty() {
        return Ok(text);
    }
    let path = temp_control_path();
    let bin = parse_binary_control(&text, &path)?;
    emit_bin_warnings(&bin, &path);
    let single = fields.len() == 1;
    let mut out = String::new();
    for want in fields {
        let f = bin.fields.iter().find(|f| {
            if canonical_field(want).is_some() {
                f.known && f.canon.eq_ignore_ascii_case(want)
            } else {
                f.file_name.eq_ignore_ascii_case(want)
            }
        });
        let Some(f) = f else {
            if single {
                out.push('\n');
            }
            continue;
        };
        let value = bin.field_display(f);
        if single {
            out.push_str(&value);
            out.push('\n');
        } else {
            out.push_str(&f.canon);
            out.push_str(": ");
            out.push_str(&value);
            out.push('\n');
        }
    }
    Ok(out)
}

/// A `--showformat` node: literal text or `${field;width}`.
enum ShowNode {
    Str(String),
    Field { name: String, width: i64 },
}

/// `parsestring()`: `\n`, `\t`, `\r`, `\\` escapes; any other escaped char
/// is emitted literally (backslash dropped). A trailing backslash at the
/// end of the run consumes the following format char for output (the '$'
/// of a `${` boundary) without affecting parsing, or is dropped at EOF.
fn unescape_literal(run: &str, next: Option<u8>) -> String {
    let b = run.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 1;
            if i >= b.len() {
                // The escaped char is emitted; for '$' this is the field
                // delimiter — output it literally. At EOF it is dropped.
                if let Some(c) = next {
                    out.push(c as char);
                }
                break;
            }
            match b[i] {
                b'n' => out.push('\n'),
                b't' => out.push('\t'),
                b'r' => out.push('\r'),
                b'\\' => out.push('\\'),
                c => out.push(c as char),
            }
            i += 1;
        } else {
            // Copy the UTF-8 char verbatim.
            let ch_len = utf8_len(b[i]);
            out.push_str(&run[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b < 0xE0 {
        2
    } else if b < 0xF0 {
        3
    } else {
        4
    }
}

/// `strtol(base 0)` for field widths: skips blanks, optional sign,
/// 0x-hex / 0-octal / decimal. Returns (value, bytes consumed).
fn parse_width(spec: &str) -> Result<(i64, usize), String> {
    let b = spec.as_bytes();
    let mut i = 0usize;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        neg = b[i] == b'-';
        i += 1;
    }
    let digits_start = i;
    let mut val: i128 = 0;
    let mut overflow = false;
    if i + 1 < b.len() && b[i] == b'0' && (b[i + 1] == b'x' || b[i + 1] == b'X') {
        i += 2;
        let hs = i;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            val = val * 16 + (b[i] as char).to_digit(16).unwrap() as i128;
            if val > i64::MAX as i128 {
                overflow = true;
            }
            i += 1;
        }
        if i == hs {
            // "0x" with no hex digits: strtol consumes just the "0".
            val = 0;
            i = digits_start + 1;
        }
    } else if i < b.len() && b[i] == b'0' {
        i += 1;
        while i < b.len() && (b'0'..=b'7').contains(&b[i]) {
            val = val * 8 + (b[i] - b'0') as i128;
            if val > i64::MAX as i128 {
                overflow = true;
            }
            i += 1;
        }
    } else {
        while i < b.len() && b[i].is_ascii_digit() {
            val = val * 10 + (b[i] - b'0') as i128;
            if val > i64::MAX as i128 {
                overflow = true;
            }
            i += 1;
        }
    }
    if i == digits_start && !(i > 0 && b[digits_start - 1] == b'0') {
        // No digits consumed at all.
        if digits_start == i {
            return Ok((0, digits_start));
        }
    }
    if neg {
        val = -val;
    }
    if val < i32::MIN as i128 || val > i32::MAX as i128 || overflow {
        return Err("field width is out of range".into());
    }
    Ok((val as i64, i))
}

/// `pkg_format_parse()`: split a showformat into literal/field nodes.
fn parse_show_format(fmt: &str) -> Result<Vec<ShowNode>, String> {
    let b = fmt.as_bytes();
    let mut nodes = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        // Literal run: up to a '$' immediately followed by '{'.
        let start = i;
        let mut j = i;
        loop {
            while j < b.len() && b[j] != b'$' {
                j += utf8_len(b[j]);
            }
            if j >= b.len() {
                break;
            }
            if j + 1 < b.len() && b[j + 1] == b'{' {
                break;
            }
            j += 1;
        }
        if j > start {
            let next = if j < b.len() { Some(b[j]) } else { None };
            nodes.push(ShowNode::Str(unescape_literal(&fmt[start..j], next)));
        }
        if j >= b.len() {
            break;
        }
        // Field: '${' ... first '}'.
        i = j + 2;
        let Some(close) = fmt[i..].find('}') else {
            return Err("missing closing brace".into());
        };
        let inner = &fmt[i..i + close];
        i += close + 1;
        let (name, width) = if let Some(semi) = inner.find(';') {
            let wspec = &inner[semi + 1..];
            let (w, used) = parse_width(wspec)?;
            if used < wspec.len() {
                let bad = wspec.as_bytes()[used] as char;
                return Err(format!("invalid character '{bad}' in field width"));
            }
            (&inner[..semi], w)
        } else {
            (inner, 0)
        };
        nodes.push(ShowNode::Field {
            name: name.to_string(),
            width,
        });
    }
    if nodes.is_empty() {
        return Err("may not be empty string".into());
    }
    Ok(nodes)
}

/// Resolve a `${...}` spec to its value (`virtinfos` + fieldinfos + arbs).
fn show_field_value(bin: &ParsedBin, spec: &str) -> Result<String, DebToolError> {
    let lspec = spec.to_lowercase();
    if let Some(rest) = lspec.strip_prefix("binary:") {
        return Ok(match rest {
            "package" => bin.qual_name(),
            "synopsis" | "summary" => bin.synopsis(),
            _ => String::new(),
        });
    }
    if let Some(rest) = lspec.strip_prefix("source:") {
        return Ok(match rest {
            "package" => bin.source_name(),
            "version" => {
                let (v, _) = bin.source_version_detail().map_err(|(inner, raw)| {
                    DebToolError::Control(format!("version '{raw}' has bad syntax: {inner}"))
                })?;
                v.as_ref().map(dpkg_version_string).unwrap_or_default()
            }
            "upstream-version" => {
                let (v, _) = bin.source_version_detail().map_err(|(inner, raw)| {
                    DebToolError::Control(format!("version '{raw}' has bad syntax: {inner}"))
                })?;
                v.as_ref().map(dpkg_version_upstream).unwrap_or_default()
            }
            _ => String::new(),
        });
    }
    if lspec.starts_with("db:") || lspec.starts_with("db-fsys:") {
        return Ok(String::new());
    }
    Ok(bin.value(spec).unwrap_or_default())
}

/// `pkg_format_item()`: width-formatted field output — `%*s` alignment
/// (positive right, negative left) truncated to `abs(width)` bytes.
fn format_width(value: &str, width: i64) -> String {
    if width == 0 {
        return value.to_string();
    }
    let w = width.unsigned_abs() as usize;
    let mut s = value.as_bytes().to_vec();
    if s.len() > w {
        s.truncate(w);
    }
    let len = s.len();
    let mut out = String::new();
    if width > 0 && len < w {
        out.push_str(&" ".repeat(w - len));
    }
    out.push_str(&String::from_utf8_lossy(&s));
    if width < 0 && len < w {
        out.push_str(&" ".repeat(w - len));
    }
    out
}

/// `dpkg-deb -W deb [--showformat FMT]`. `format == None` selects the
/// default `${Package}\t${Version}\n`.
pub fn show(deb: &DebArchive, format: Option<&str>) -> Result<String, DebToolError> {
    let fmt = format.unwrap_or("${Package}\t${Version}\n");
    // Real dpkg-deb parses the format before touching the archive.
    let nodes = parse_show_format(fmt)
        .map_err(|m| DebToolError::Control(format!("error in show format: {m}")))?;
    let text = control_text(deb)?;
    let path = temp_control_path();
    let bin = parse_binary_control(&text, &path)?;
    emit_bin_warnings(&bin, &path);
    let mut out = String::new();
    for node in &nodes {
        match node {
            ShowNode::Str(s) => out.push_str(s),
            ShowNode::Field { name, width } => {
                let v = show_field_value(&bin, name)?;
                out.push_str(&format_width(&v, *width));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// extraction: -e / -x / -X / -R
// ---------------------------------------------------------------------------

/// Options shared by the extract-family commands.
#[derive(Debug, Clone, Default)]
pub struct ExtractOpts {
    /// Apply tar entry modes to extracted files/dirs.
    pub set_perms: bool,
    /// List each extracted path to stdout (vextract style, `./`-prefixed).
    pub verbose: bool,
}

/// Extract a decompressed tar stream into `dest`. Returns the list of
/// top-level names written (for `-X` output the raw `./`-paths are used).
pub fn extract_tar(
    tar: &[u8],
    dest: &Path,
    opts: &ExtractOpts,
) -> Result<Vec<String>, DebToolError> {
    fs::create_dir_all(dest)?;
    let mut archive = tar::Archive::new(tar);
    let mut names = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry
            .path()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .to_string_lossy()
            .to_string();
        let (et, mode, link) = {
            let header = entry.header();
            (
                header.entry_type(),
                header.mode().unwrap_or(0),
                header
                    .link_name()
                    .ok()
                    .flatten()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default(),
            )
        };
        names.push(raw_path.clone());
        // Strip leading "./" for filesystem placement.
        let rel = raw_path.trim_start_matches("./");
        if rel.is_empty() {
            continue;
        }
        let target = dest.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if et.is_dir() {
            fs::create_dir_all(&target)?;
            if opts.set_perms {
                set_mode(&target, if mode != 0 { mode } else { 0o755 })?;
            }
        } else if et.is_symlink() {
            if target.symlink_metadata().is_ok() {
                fs::remove_file(&target)?;
            }
            symlink(&link, &target)?;
        } else if et.is_file() {
            let mut f = fs::File::create(&target)?;
            io::copy(&mut entry, &mut f)?;
            if opts.set_perms {
                set_mode(&target, if mode != 0 { mode } else { 0o644 })?;
            }
        } else {
            // Hardlinks/devices/fifos: materialize hardlinks as copies,
            // skip exotic node types (dpkg-deb extracts them via tar;
            // device nodes need root anyway).
            if et.is_hard_link() {
                let src = dest.join(link.trim_start_matches("./"));
                if src.is_file() {
                    fs::copy(&src, &target)?;
                }
            }
            io::copy(&mut entry, &mut io::sink())?;
        }
    }
    Ok(names)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn symlink(src: &str, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(not(unix))]
fn symlink(_src: &str, _dst: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks unsupported on this platform",
    ))
}

/// `-e/--control`: extract `control.tar.*` into `dir` (default `.`).
pub fn extract_control(
    deb: &DebArchive,
    dir: &Path,
    opts: &ExtractOpts,
) -> Result<Vec<String>, DebToolError> {
    let tar = deb.control_tar_bytes()?;
    extract_tar(&tar, dir, opts)
}

/// `-x/--extract`: extract `data.tar.*` into `dir`.
pub fn extract_data(
    deb: &DebArchive,
    dir: &Path,
    opts: &ExtractOpts,
) -> Result<Vec<String>, DebToolError> {
    let tar = deb.data_tar_bytes()?;
    extract_tar(&tar, dir, opts)
}

/// `-X/--vextract`: extract `data.tar.*` and return raw `./`-paths for
/// stdout listing.
pub fn vextract(deb: &DebArchive, dir: &Path) -> Result<Vec<String>, DebToolError> {
    let opts = ExtractOpts {
        set_perms: true,
        verbose: true,
    };
    extract_data(deb, dir, &opts)
}

/// `-R/--raw-extract`: control → `<dir>/DEBIAN`, data → `<dir>`.
pub fn raw_extract(deb: &DebArchive, dir: &Path) -> Result<Vec<String>, DebToolError> {
    let opts = ExtractOpts {
        set_perms: true,
        verbose: false,
    };
    let debian = dir.join("DEBIAN");
    extract_control(deb, &debian, &opts)?;
    extract_data(deb, dir, &opts)
}

// ---------------------------------------------------------------------------
// --ctrl-tarfile / --fsys-tarfile
// ---------------------------------------------------------------------------

/// Decompressed tar bytes for `--ctrl-tarfile`/`--fsys-tarfile`.
pub fn tarfile_bytes(deb: &DebArchive, which: Tarball) -> Result<Vec<u8>, DebToolError> {
    match which {
        Tarball::Control => Ok(deb.control_tar_bytes()?),
        Tarball::Data => Ok(deb.data_tar_bytes()?),
    }
}

/// Which tarball `--*-tarfile` selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tarball {
    /// `control.tar.*`.
    Control,
    /// `data.tar.*`.
    Data,
}

// ---------------------------------------------------------------------------
// -b / --build
// ---------------------------------------------------------------------------

/// Compression selection for `-b` (`-Z`) and level (`-z`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compression {
    /// zstd (dpkg-deb 1.22 default).
    #[default]
    Zstd,
    /// gzip.
    Gzip,
    /// xz.
    Xz,
    /// none — plain `.tar`.
    None,
}

impl Compression {
    /// Archive member suffix for this compression.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Zstd => ".tar.zst",
            Self::Gzip => ".tar.gz",
            Self::Xz => ".tar.xz",
            Self::None => ".tar",
        }
    }
}

/// `.deb` archive format (`--deb-format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DebFormat {
    /// `2.0` — ar archive with `debian-binary`, `control.tar.*`, `data.tar.*`.
    #[default]
    V2,
    /// `0.939000` — legacy concatenated format.
    V0939,
}

impl DebFormat {
    /// `deb_version_parse()` + the known-version check from `set_deb_format`.
    /// `Ok(Some)` = known format, `Ok(None)` = valid syntax but unknown
    /// version, `Err` = the parse diagnostic.
    pub fn parse(s: &str) -> Result<Option<Self>, String> {
        let b = s.as_bytes();
        let divlimit = i32::MAX as u64 / 10;
        let modlimit = (i32::MAX % 10) as u64;
        let mut i = 0usize;
        let mut maj: u64 = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            let ord = (b[i] - b'0') as u64;
            if maj > divlimit || (maj == divlimit && ord > modlimit) {
                return Err("format version with too big major component".into());
            }
            maj = maj * 10 + ord;
            i += 1;
        }
        if i == 0 {
            return Err("format version with empty major component".into());
        }
        if i >= b.len() || b[i] != b'.' {
            return Err("format version has no dot".into());
        }
        i += 1;
        let min_start = i;
        let mut min: u64 = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            let ord = (b[i] - b'0') as u64;
            if min > divlimit || (min == divlimit && ord > modlimit) {
                return Err("format version with too big minor component".into());
            }
            min = min * 10 + ord;
            i += 1;
        }
        if i == min_start {
            return Err("format version with empty minor component".into());
        }
        if i < b.len() {
            return Err("format version followed by junk".into());
        }
        Ok(match (maj, min) {
            (2, 0) => Some(Self::V2),
            (0, 939000) => Some(Self::V0939),
            _ => None,
        })
    }
}

/// Options for `build`.
#[derive(Debug, Clone)]
pub struct BuildOpts {
    /// `-Z<type>` compression for the data member (and control when
    /// uniform compression is on).
    pub compression: Compression,
    /// `-z<N>` level 0-9 (best-effort mapping per codec).
    pub level: Option<u32>,
    /// `--deb-format`.
    pub deb_format: DebFormat,
    /// `--[no-]uniform-compression` (default on).
    pub uniform_compression: bool,
    /// `--root-owner-group`: force uid/gid 0 and root/root names.
    pub root_owner_group: bool,
    /// `--nocheck`: skip control-file validation.
    pub nocheck: bool,
}

/// uid→login / gid→group name maps from `/etc/passwd` and `/etc/group`.
struct OwnerMaps {
    users: BTreeMap<u32, String>,
    groups: BTreeMap<u32, String>,
}

impl OwnerMaps {
    fn load() -> Self {
        let mut users = BTreeMap::new();
        let mut groups = BTreeMap::new();
        if let Ok(txt) = fs::read_to_string("/etc/passwd") {
            for line in txt.lines() {
                let mut it = line.split(':');
                if let (Some(name), _, Some(uid), _, _, _, _) = (
                    it.next(),
                    it.next(),
                    it.next(),
                    it.next(),
                    it.next(),
                    it.next(),
                    it.next(),
                ) {
                    if let Ok(u) = uid.parse::<u32>() {
                        users.insert(u, name.to_string());
                    }
                }
            }
        }
        if let Ok(txt) = fs::read_to_string("/etc/group") {
            for line in txt.lines() {
                let mut it = line.split(':');
                if let (Some(name), _, Some(gid), _) = (it.next(), it.next(), it.next(), it.next())
                {
                    if let Ok(g) = gid.parse::<u32>() {
                        groups.insert(g, name.to_string());
                    }
                }
            }
        }
        Self { users, groups }
    }
}

/// Metadata captured for one payload file.
struct PayloadEntry {
    /// Path relative to package root, `./`-prefixed for the tar.
    tar_path: String,
    /// Absolute filesystem path.
    fs_path: PathBuf,
    /// symlink / dir / file.
    kind: PayloadKind,
    mode: u32,
    uid: u32,
    gid: u32,
    uname: String,
    gname: String,
    mtime: i64,
    /// symlink target.
    link_target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PayloadKind {
    File,
    Dir,
    Symlink,
}

/// `dpkg-deb -b <dir> [<deb>]` — returns `(output path, info message)`.
/// `dest == None` selects `<dir>.deb`; a `dest` that is an existing
/// directory selects `<dest>/<name>_<version>_<arch>.deb`.
pub fn build(
    dir: &Path,
    dest: Option<&Path>,
    opts: &BuildOpts,
) -> Result<(PathBuf, String), DebToolError> {
    let debian = dir.join("DEBIAN");
    let control_path = debian.join("control");
    let control_name = control_path.display().to_string();

    // gen_dest_pathname(dir, dest): dest given + is a directory → None
    // (deferred until the control file is parsed); dest absent → dir.deb.
    let debar_opt: Option<PathBuf> = match dest {
        None => Some(PathBuf::from(format!(
            "{}.deb",
            trim_slash_slashdot(&dir.to_string_lossy())
        ))),
        Some(d) => match fs::metadata(d) {
            Ok(m) if m.is_dir() => None,
            Ok(_) => Some(d.to_path_buf()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(d.to_path_buf()),
            Err(e) => {
                return Err(DebToolError::Control(format!(
                    "unable to check for existence of archive '{}': {}",
                    d.display(),
                    io_err_str(&e)
                )))
            }
        },
    };

    let (debar, msg) = if opts.nocheck {
        let Some(d) = debar_opt else {
            return Err(DebToolError::Control(
                "target is directory - cannot skip control file check".into(),
            ));
        };
        eprintln!("dpkg-deb: warning: not checking contents of control area");
        let m = format!(
            "dpkg-deb: building an unknown package in '{}'.",
            d.display()
        );
        (d, m)
    } else {
        // check_ctrl_control: parsedb + name/arch/priority checks.
        let bytes = fs::read(&control_path).map_err(|e| {
            DebToolError::Io(format!(
                "failed to open package info file '{}' for reading: {}",
                control_name,
                io_err_str(&e)
            ))
        })?;
        let text = String::from_utf8_lossy(&bytes);
        let bin = parse_binary_control(&text, &control_name)?;
        let mut warns = emit_bin_warnings(&bin, &control_name);

        // Package name charset (on the lowercased name).
        if bin
            .name
            .bytes()
            .any(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || b"+-.".contains(&c)))
        {
            return Err(DebToolError::Control(
                "package name has characters that aren't lowercase alphanums or '-+.'".into(),
            ));
        }
        if bin.arch.is_empty() {
            return Err(DebToolError::Control(
                "package architecture is missing or empty".into(),
            ));
        }
        if let Some(pv) = &bin.priority_other {
            eprintln!(
                "dpkg-deb: warning: '{control_name}' contains user-defined Priority value '{pv}'"
            );
            warns += 1;
        }

        // check_ctrl_perms then check_conffiles.
        check_ctrl_perms(&debian)?;
        warns += check_conffiles(&debian, dir)?;

        if warns > 0 {
            let word = if warns == 1 { "warning" } else { "warnings" };
            eprintln!("dpkg-deb: warning: ignoring {warns} {word} about the control file(s)");
        }

        let d = match debar_opt {
            Some(d) => d,
            // debar_opt is None only when dest named an existing directory.
            None => gen_dest_from_pkg(dest.unwrap_or(dir), &bin),
        };
        let m = format!(
            "dpkg-deb: building package '{}' in '{}'.",
            bin.name,
            d.display()
        );
        (d, m)
    };

    // SOURCE_DATE_EPOCH (or current time) stamps every tar member and the
    // ar member headers.
    let ts = source_date_epoch()?;

    // --- collect payload entries ---
    let maps = OwnerMaps::load();
    let mut payload = Vec::new();
    collect_payload(dir, dir, &debian, &maps, opts, ts, &mut payload)?;
    payload.sort_by(|a, b| a.tar_path.cmp(&b.tar_path));

    // --- build control.tar ---
    let mut control_tar = build_control_tar(&debian, ts)?;
    let mut data_tar = build_data_tar(dir, &payload, &maps, opts, ts)?;
    fix_tar_checksums(&mut control_tar);
    fix_tar_checksums(&mut data_tar);
    // GNU tar pads output to its default 20-record (10240-byte) blocking
    // factor; the `tar` crate emits only the two zero end blocks.
    for t in [&mut control_tar, &mut data_tar] {
        let pad = (10240 - t.len() % 10240) % 10240;
        t.resize(t.len() + pad, 0);
    }

    // --- compress: control uses uniform params or deb0 gzip; data uses
    // the selected compressor (forced to gzip deb0 params for 0.939000). ---
    let (ctrl_comp, data_comp) = match opts.deb_format {
        DebFormat::V0939 => (Compression::Gzip, Compression::Gzip),
        DebFormat::V2 if opts.uniform_compression => (opts.compression, opts.compression),
        DebFormat::V2 => (Compression::Gzip, opts.compression),
    };
    let ctrl_member = compress_tar(&control_tar, ctrl_comp, opts.level)?;
    let data_member = compress_tar(&data_tar, data_comp, opts.level)?;

    // --- write the archive ---
    let mut deb = Vec::new();
    match opts.deb_format {
        DebFormat::V2 => {
            deb.extend_from_slice(b"!<arch>\n");
            ar_member(&mut deb, "debian-binary", b"2.0\n", ts);
            let ctrl_name = format!("control{}", ctrl_comp.suffix());
            let data_name = format!("data{}", data_comp.suffix());
            ar_member(&mut deb, &ctrl_name, &ctrl_member, ts);
            ar_member(&mut deb, &data_name, &data_member, ts);
        }
        DebFormat::V0939 => {
            // Legacy format: "0.939000\n<size>\n" header, then the
            // compressed control tar, then the compressed data tar — no ar
            // member headers at all.
            // %-8s of "0.939000" is exactly 8 chars — no padding.
            let head = format!("0.939000\n{}\n", ctrl_member.len());
            deb.extend_from_slice(head.as_bytes());
            deb.extend_from_slice(&ctrl_member);
            deb.extend_from_slice(&data_member);
        }
    }

    if let Some(parent) = debar.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(&debar, &deb)?;
    Ok((debar, msg))
}

/// `path_trim_slash_slashdot`: strip trailing slashes and a trailing "/.".
fn trim_slash_slashdot(s: &str) -> String {
    let mut out = s.trim_end_matches('/').to_string();
    while out.ends_with("/.") {
        out.truncate(out.len() - 2);
        out = out.trim_end_matches('/').to_string();
    }
    out
}

/// `gen_dest_pathname_from_pkg`: `<dir>/<name>_<version>_<arch>.deb` with
/// the epoch suppressed (`vdew_never`).
fn gen_dest_from_pkg(dir: &Path, bin: &ParsedBin) -> PathBuf {
    let version = bin
        .version
        .as_ref()
        .map(|v| {
            let mut s = String::new();
            s.push_str(&v.version);
            if !v.revision.is_empty() {
                s.push('-');
                s.push_str(&v.revision);
            }
            s
        })
        .unwrap_or_default();
    dir.join(format!("{}_{}_{}.deb", bin.name, version, bin.arch))
}

/// `SOURCE_DATE_EPOCH` → build timestamp (seconds), else now.
fn source_date_epoch() -> Result<u64, DebToolError> {
    let Some(v) = std::env::var_os("SOURCE_DATE_EPOCH") else {
        return Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0));
    };
    let s = v.to_string_lossy().to_string();
    // strtoimax: skip leading blanks, optional sign, digits, then NUL.
    let t = s.trim_start_matches(|c: char| c.is_whitespace());
    match t.parse::<i64>() {
        Ok(n) if n >= 0 => Ok(n as u64),
        Ok(_) => Ok(0), // negative timestamps clamp like --clamp-mtime
        Err(_) => {
            // strtoimax sets errno only for ERANGE; a numeric-but-huge
            // value gets the strerror suffix, junk gets the plain form.
            let body = t.trim_start_matches(['+', '-']);
            let numeric = !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit());
            if numeric {
                Err(DebToolError::Control(format!(
                    "unable to parse timestamp '{s}': Numerical result out of range"
                )))
            } else {
                Err(DebToolError::Control(format!(
                    "unable to parse timestamp '{s}'"
                )))
            }
        }
    }
}

/// Recursively collect payload files, skipping the `DEBIAN/` directory.
fn collect_payload(
    root: &Path,
    dir: &Path,
    debian: &Path,
    maps: &OwnerMaps,
    opts: &BuildOpts,
    ts: u64,
    out: &mut Vec<PayloadEntry>,
) -> Result<(), DebToolError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        if path == *debian || path.starts_with(debian) {
            continue;
        }
        let ft = e.file_type()?;
        let rel = path.strip_prefix(root).unwrap_or(&path);
        // Directories carry a trailing '/' in their tar member name, matching
        // dpkg-deb's on-disk layout ("./etc/").
        let tar_path = if ft.is_dir() {
            format!("./{}/", rel.display())
        } else {
            format!("./{}", rel.display())
        };
        let meta = fs::symlink_metadata(&path)?;
        let (uid, gid, uname, gname) = if opts.root_owner_group {
            (0, 0, "root".to_string(), "root".to_string())
        } else {
            owner_of(&meta, maps)
        };
        // `--mtime @<SOURCE_DATE_EPOCH|now>` stamps every member.
        let mtime = ts as i64;
        if ft.is_symlink() {
            let target = fs::read_link(&path)?;
            out.push(PayloadEntry {
                tar_path,
                fs_path: path,
                kind: PayloadKind::Symlink,
                mode: 0o777,
                uid,
                gid,
                uname,
                gname,
                mtime,
                link_target: target.to_string_lossy().to_string(),
            });
        } else if ft.is_dir() {
            collect_payload(root, &path, debian, maps, opts, ts, out)?;
            out.push(PayloadEntry {
                tar_path,
                fs_path: path,
                kind: PayloadKind::Dir,
                mode: meta.permissions().mode_for_tar() & 0o7777,
                uid,
                gid,
                uname,
                gname,
                mtime,
                link_target: String::new(),
            });
        } else if ft.is_file() {
            out.push(PayloadEntry {
                tar_path,
                fs_path: path,
                kind: PayloadKind::File,
                mode: meta.permissions().mode_for_tar() & 0o7777,
                uid,
                gid,
                uname,
                gname,
                mtime,
                link_target: String::new(),
            });
        }
        // Other types (fifos, sockets, devices) are skipped like dpkg-deb.
    }
    Ok(())
}

#[cfg(unix)]
trait ModeExt {
    fn mode_for_tar(&self) -> u32;
}

#[cfg(unix)]
impl ModeExt for fs::Permissions {
    fn mode_for_tar(&self) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        self.mode()
    }
}

#[cfg(not(unix))]
impl ModeExt for fs::Permissions {
    fn mode_for_tar(&self) -> u32 {
        0o644
    }
}

/// uid/gid + names for a filesystem entry.
fn owner_of(meta: &fs::Metadata, maps: &OwnerMaps) -> (u32, u32, String, String) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = meta.uid();
        let gid = meta.gid();
        (
            uid,
            gid,
            maps.users
                .get(&uid)
                .cloned()
                .unwrap_or_else(|| uid.to_string()),
            maps.groups
                .get(&gid)
                .cloned()
                .unwrap_or_else(|| gid.to_string()),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, maps);
        (0, 0, "root".to_string(), "root".to_string())
    }
}

/// `check_ctrl_perms()`: DEBIAN dir must satisfy `(mode & 07757) == 0755`,
/// and maintainer scripts must be plain files/symlinks with
/// `(mode & 07557) == 0555`.
fn check_ctrl_perms(ctrldir: &Path) -> Result<(), DebToolError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(ctrldir).map_err(|e| {
            DebToolError::Io(format!(
                "unable to stat control directory: {}",
                io_err_str(&e)
            ))
        })?;
        if !meta.is_dir() {
            return Err(DebToolError::Control(
                "control directory is not a directory".into(),
            ));
        }
        let mode = meta.permissions().mode() & 0o7777;
        if mode & 0o7757 != 0o755 {
            return Err(DebToolError::Control(format!(
                "control directory has bad permissions {mode:03o} (must be >=0755 and <=0775)"
            )));
        }
        for script in ["preinst", "postinst", "prerm", "postrm", "config"] {
            let p = ctrldir.join(script);
            match fs::symlink_metadata(&p) {
                Ok(m) => {
                    let ft = m.file_type();
                    if ft.is_symlink() {
                        continue;
                    }
                    if !ft.is_file() {
                        return Err(DebToolError::Control(format!(
                            "maintainer script '{script}' is not a plain file or symlink"
                        )));
                    }
                    let smode = m.permissions().mode() & 0o7777;
                    if smode & 0o7557 != 0o0555 {
                        return Err(DebToolError::Control(format!(
                            "maintainer script '{script}' has bad permissions {smode:03o} (must be >=0555 and <=0775)"
                        )));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(DebToolError::Io(format!(
                        "maintainer script '{script}' is not stattable: {}",
                        io_err_str(&e)
                    )))
                }
            }
        }
    }
    Ok(())
}

/// C `c_isspace` on a byte.
fn c_isspace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `check_conffiles()`: validate `DEBIAN/conffiles` lines against the
/// package root. Returns the number of warnings emitted.
fn check_conffiles(ctrldir: &Path, rootdir: &Path) -> Result<usize, DebToolError> {
    let path = ctrldir.join("conffiles");
    let data = match fs::read(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => {
            return Err(DebToolError::Io(format!(
                "error opening conffiles file: {}",
                io_err_str(&e)
            )))
        }
    };
    let root = rootdir.to_string_lossy().to_string();
    let mut warns = 0usize;
    let mut seen: Vec<String> = Vec::new();

    // fgets(buf, MAXCONFFILENAME+1) chunking: each "line" is at most 1000
    // bytes including the newline; an overlong chunk errors out.
    let mut pos = 0usize;
    while pos < data.len() {
        let nl = data[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| pos + i + 1)
            .unwrap_or(data.len());
        let end = nl.min(pos + 1000);
        let chunk = &data[pos..end];
        pos = end;
        // The chunk must end with '\n' (fgets semantics).
        if chunk.last() != Some(&b'\n') {
            let shown = String::from_utf8_lossy(chunk);
            return Err(DebToolError::Control(format!(
                "conffile name '{shown}' is too long, or missing final newline"
            )));
        }
        let line = String::from_utf8_lossy(&chunk[..chunk.len() - 1]).into_owned();
        process_conffile_line(&line, &root, &mut seen, &mut warns)?;
    }
    Ok(warns)
}

fn process_conffile_line(
    mut name: &str,
    root: &str,
    seen: &mut Vec<String>,
    warns: &mut usize,
) -> Result<(), DebToolError> {
    let bytes = name.as_bytes();
    if !bytes.is_empty() && c_isspace(bytes[0]) {
        // Skip leading whitespace for the diagnostic.
        let trimmed = name.trim_start_matches(|c: char| c.is_ascii() && c_isspace(c as u8));
        if trimmed.is_empty() {
            return Err(DebToolError::Control(
                "empty and whitespace-only lines are not allowed in conffiles".into(),
            ));
        }
        return Err(DebToolError::Control(format!(
            "line with conffile filename '{trimmed}' has leading white spaces"
        )));
    }

    let mut remove_on_upgrade = false;
    if !name.starts_with('/') {
        // First space separates flag from pathname.
        if let Some(sp) = name.find(' ') {
            let flag = &name[..sp];
            let after = &name[sp + 1..];
            if !after.is_empty() && !after.starts_with('/') {
                return Err(DebToolError::Control(format!(
                    "conffile name '{after}' is not an absolute pathname"
                )));
            }
            if after.is_empty() {
                return Err(DebToolError::Control(format!(
                    "conffile name missing after flag '{flag}'"
                )));
            }
            name = after;
            if flag == "remove-on-upgrade" {
                remove_on_upgrade = true;
            } else {
                return Err(DebToolError::Control(format!(
                    "unknown flag '{flag}' for conffile '{name}'"
                )));
            }
        } else {
            return Err(DebToolError::Control(format!(
                "conffile name '{name}' is not an absolute pathname"
            )));
        }
    }

    // lstat(rootdir + conffilename) — plain string concatenation.
    let fs_path = PathBuf::from(format!("{root}{name}"));
    match fs::symlink_metadata(&fs_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let nb = name.as_bytes();
            if nb.len() > 1 && c_isspace(nb[nb.len() - 1]) {
                eprintln!(
                    "dpkg-deb: warning: conffile filename '{name}' contains trailing white spaces"
                );
                *warns += 1;
            }
            if !remove_on_upgrade {
                let shown: String = name.chars().take(250).collect();
                return Err(DebToolError::Control(format!(
                    "conffile '{shown}' does not appear in package"
                )));
            }
        }
        Err(e) => {
            let shown: String = name.chars().take(250).collect();
            return Err(DebToolError::Io(format!(
                "conffile '{shown}' is not stattable: {}",
                io_err_str(&e)
            )));
        }
        Ok(m) => {
            if remove_on_upgrade {
                return Err(DebToolError::Control(format!(
                    "conffile '{name}' is present but is requested to be removed"
                )));
            }
            if !m.file_type().is_file() {
                eprintln!("dpkg-deb: warning: conffile '{name}' is not a plain file");
                *warns += 1;
            }
        }
    }

    if seen.iter().any(|s| s == name) {
        eprintln!("dpkg-deb: warning: conffile name '{name}' is duplicated");
        *warns += 1;
    } else {
        seen.push(name.to_string());
    }
    Ok(())
}

/// Mode stored for a `control.tar` member: entries with any execute bit
/// become 0755, everything else 0644 (applied uniformly, symlinks included).
fn control_member_mode(mode: u32) -> u32 {
    if mode & 0o111 != 0 {
        0o755
    } else {
        0o644
    }
}

/// Fill a fixed-width tar header field, truncating over-long values.
fn write_raw_field(field: &mut [u8], data: &[u8]) {
    field.fill(0);
    let n = data.len().min(field.len());
    field[..n].copy_from_slice(&data[..n]);
}

/// Emit a GNU `./@LongLink` extension entry ('L' for names, 'K' for link
/// targets) carrying `payload` verbatim.
fn write_gnu_longlink(
    builder: &mut tar::Builder<Vec<u8>>,
    kind: tar::EntryType,
    payload: &[u8],
) -> io::Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(kind);
    h.set_size(payload.len() as u64);
    {
        let b = h.as_mut_bytes();
        write_raw_field(&mut b[0..100], b"././@LongLink");
    }
    h.set_cksum();
    builder.append(&h, &mut &payload[..])
}

/// Append a tar member with a verbatim member name. Unlike
/// `Builder::append_data`, the name is written into the header byte-for-byte
/// so a leading "./" survives (dpkg-deb member names are "./"-prefixed).
/// Names or link targets over 100 bytes get a GNU longlink extension entry.
fn tar_append<R: io::Read>(
    builder: &mut tar::Builder<Vec<u8>>,
    header: &mut tar::Header,
    name: &str,
    link_target: Option<&str>,
    data: R,
) -> io::Result<()> {
    let nb = name.as_bytes();
    if nb.len() > 100 {
        write_gnu_longlink(builder, tar::EntryType::GNULongName, nb)?;
    }
    if let Some(t) = link_target {
        let tb = t.as_bytes();
        if tb.len() > 100 {
            write_gnu_longlink(builder, tar::EntryType::GNULongLink, tb)?;
        }
    }
    {
        let bytes = header.as_mut_bytes();
        write_raw_field(&mut bytes[0..100], &nb[..nb.len().min(100)]);
        if let Some(t) = link_target {
            let tb = t.as_bytes();
            write_raw_field(&mut bytes[157..257], &tb[..tb.len().min(100)]);
        }
    }
    header.set_cksum();
    builder.append(header, data)
}

/// Build a tar header with root ownership for `control.tar` members.
fn control_header(kind: tar::EntryType, mode: u32, size: u64, mtime: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_size(size);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(mtime);
    let bytes = header.as_mut_bytes();
    write_cstr(&mut bytes[265..297], "root");
    write_cstr(&mut bytes[297..329], "root");
    header.set_cksum();
    header
}

/// One entry under `DEBIAN/` destined for `control.tar`.
struct ControlEntry {
    /// Tar member name, `./`-prefixed, directories with trailing `/`.
    tar_name: String,
    path: PathBuf,
    kind: PayloadKind,
}

/// Recursively list `DEBIAN/` contents; the caller sorts by tar name.
fn collect_control_entries(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<ControlEntry>,
) -> Result<(), DebToolError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        let ft = e.file_type()?;
        let name = e.file_name().to_string_lossy().to_string();
        let tar_name = format!("{prefix}{name}");
        if ft.is_symlink() {
            out.push(ControlEntry {
                tar_name,
                path,
                kind: PayloadKind::Symlink,
            });
        } else if ft.is_dir() {
            out.push(ControlEntry {
                tar_name: format!("{tar_name}/"),
                path: path.clone(),
                kind: PayloadKind::Dir,
            });
            collect_control_entries(&path, &format!("{tar_name}/"), out)?;
        } else if ft.is_file() {
            out.push(ControlEntry {
                tar_name,
                path,
                kind: PayloadKind::File,
            });
        }
    }
    Ok(())
}

/// Build `control.tar` bytes: a recursive tar of `DEBIAN/` — `./` root entry
/// plus `./<name>` members, all owned by root:root with normalized modes.
fn build_control_tar(debian: &Path, ts: u64) -> Result<Vec<u8>, DebToolError> {
    let mut builder = tar::Builder::new(Vec::new());

    // Root "./" entry mirrors the DEBIAN directory itself.
    let dmeta = fs::symlink_metadata(debian)?;
    let dmode = dmeta.permissions().mode_for_tar() & 0o7777;
    {
        let mut header =
            control_header(tar::EntryType::Directory, control_member_mode(dmode), 0, ts);
        tar_append(&mut builder, &mut header, "./", None, io::empty())?;
    }

    let mut entries = Vec::new();
    collect_control_entries(debian, "./", &mut entries)?;
    entries.sort_by(|a, b| a.tar_name.cmp(&b.tar_name));
    for e in entries {
        let meta = fs::symlink_metadata(&e.path)?;
        let fsmode = meta.permissions().mode_for_tar() & 0o7777;
        match e.kind {
            PayloadKind::Dir => {
                let mut header = control_header(
                    tar::EntryType::Directory,
                    control_member_mode(fsmode),
                    0,
                    ts,
                );
                tar_append(&mut builder, &mut header, &e.tar_name, None, io::empty())?;
            }
            PayloadKind::Symlink => {
                let target = fs::read_link(&e.path)?;
                let mut header =
                    control_header(tar::EntryType::Symlink, control_member_mode(fsmode), 0, ts);
                tar_append(
                    &mut builder,
                    &mut header,
                    &e.tar_name,
                    Some(&target.to_string_lossy()),
                    io::empty(),
                )?;
            }
            PayloadKind::File => {
                let data = fs::read(&e.path)?;
                let mut header = control_header(
                    tar::EntryType::Regular,
                    control_member_mode(fsmode),
                    data.len() as u64,
                    ts,
                );
                tar_append(&mut builder, &mut header, &e.tar_name, None, &data[..])?;
            }
        }
    }
    Ok(builder.into_inner()?)
}

/// Build `data.tar` bytes from collected payload entries. The package
/// directory itself becomes the `./` root entry.
fn build_data_tar(
    pkg_dir: &Path,
    payload: &[PayloadEntry],
    maps: &OwnerMaps,
    opts: &BuildOpts,
    ts: u64,
) -> Result<Vec<u8>, DebToolError> {
    let mut builder = tar::Builder::new(Vec::new());
    // "./" root entry mirrors the package directory's own metadata.
    let rmeta = fs::symlink_metadata(pkg_dir)?;
    let (ruid, rgid, runame, rgname) = if opts.root_owner_group {
        (0, 0, "root".to_string(), "root".to_string())
    } else {
        owner_of(&rmeta, maps)
    };
    append_dir_entry_full(
        &mut builder,
        "./",
        rmeta.permissions().mode_for_tar() & 0o7777,
        ruid,
        rgid,
        &runame,
        &rgname,
        ts as i64,
    )?;
    // dpkg-deb writes data.tar with symlinks deferred: all non-symlink
    // members sorted by name, then all symlinks sorted by name.
    for want_symlink in [false, true] {
        for p in payload {
            if matches!(p.kind, PayloadKind::Symlink) != want_symlink {
                continue;
            }
            match p.kind {
                PayloadKind::Dir => {
                    append_dir_entry_full(
                        &mut builder,
                        &p.tar_path,
                        p.mode,
                        p.uid,
                        p.gid,
                        &p.uname,
                        &p.gname,
                        p.mtime,
                    )?;
                }
                PayloadKind::Symlink => {
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_mode(0o777);
                    header.set_size(0);
                    set_owner_mtime(&mut header, p);
                    tar_append(
                        &mut builder,
                        &mut header,
                        &p.tar_path,
                        Some(&p.link_target),
                        io::empty(),
                    )?;
                }
                PayloadKind::File => {
                    let data = fs::read(&p.fs_path)?;
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_size(data.len() as u64);
                    header.set_mode(p.mode);
                    set_owner_mtime(&mut header, p);
                    tar_append(&mut builder, &mut header, &p.tar_path, None, &data[..])?;
                }
            }
        }
    }
    Ok(builder.into_inner()?)
}

fn set_owner_mtime(header: &mut tar::Header, p: &PayloadEntry) {
    header.set_uid(p.uid as u64);
    header.set_gid(p.gid as u64);
    header.set_mtime(p.mtime.max(0) as u64);
    // GNU header uname/gname fields.
    let bytes = header.as_mut_bytes();
    write_cstr(&mut bytes[265..297], &p.uname);
    write_cstr(&mut bytes[297..329], &p.gname);
    header.set_cksum();
}

fn write_cstr(field: &mut [u8], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(field.len() - 1);
    field.fill(0);
    field[..n].copy_from_slice(&bytes[..n]);
}

#[allow(clippy::too_many_arguments)]
fn append_dir_entry_full(
    builder: &mut tar::Builder<Vec<u8>>,
    path: &str,
    mode: u32,
    uid: u32,
    gid: u32,
    uname: &str,
    gname: &str,
    mtime: i64,
) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_mode(mode);
    header.set_size(0);
    header.set_uid(uid as u64);
    header.set_gid(gid as u64);
    header.set_mtime(mtime.max(0) as u64);
    let bytes = header.as_mut_bytes();
    write_cstr(&mut bytes[265..297], uname);
    write_cstr(&mut bytes[297..329], gname);
    header.set_cksum();
    tar_append(builder, &mut header, path, None, io::empty())
}

/// Rewrite every tar header checksum to the GNU format used by tar(1) and
/// dpkg-deb: six octal digits, NUL, space. The `tar` crate emits seven
/// digits + NUL, which is legal but not byte-identical.
fn fix_tar_checksums(tar: &mut [u8]) {
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let block = &tar[pos..pos + 512];
        if block.iter().all(|&b| b == 0) {
            break; // end-of-archive zero padding
        }
        // Size field: octal ASCII at [124..136].
        let size = parse_octal_field(&block[124..136]);
        // Chksum = sum of header bytes with the chksum field as spaces.
        let mut sum: u64 = 0;
        for (i, &b) in block.iter().enumerate() {
            sum += if (148..156).contains(&i) {
                b' ' as u64
            } else {
                b as u64
            };
        }
        let s = format!("{sum:06o}");
        let sb = s.as_bytes();
        tar[pos + 148..pos + 154].copy_from_slice(&sb[..6.min(sb.len())]);
        tar[pos + 154] = 0;
        tar[pos + 155] = b' ';
        let data_len = size.div_ceil(512) * 512;
        pos += 512 + data_len as usize;
    }
}

fn parse_octal_field(field: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in field {
        if b == 0 || b == b' ' {
            if v > 0 {
                break;
            }
            continue;
        }
        if !(b'0'..=b'7').contains(&b) {
            break;
        }
        v = v * 8 + (b - b'0') as u64;
    }
    v
}

/// Compress a tar stream per `-Z`/`-z` options.
fn compress_tar(
    tar: &[u8],
    compression: Compression,
    level: Option<u32>,
) -> Result<Vec<u8>, DebToolError> {
    match compression {
        Compression::None => Ok(tar.to_vec()),
        Compression::Gzip => {
            use std::io::Write;
            let lvl = level.unwrap_or(6).clamp(0, 9);
            let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(lvl));
            enc.write_all(tar)?;
            Ok(enc.finish()?)
        }
        Compression::Xz => {
            let lvl = level.unwrap_or(6).clamp(0, 9);
            let mut out = Vec::new();
            xz2::write::XzEncoder::new(&mut out, lvl)
                .write_all(tar)
                .map_err(|e| DebToolError::Io(e.to_string()))?;
            Ok(out)
        }
        Compression::Zstd => {
            // Match dpkg's zstd compressor: pledged source size (content
            // size field) + XXH64 frame checksum.
            let lvl = level.unwrap_or(3).clamp(0, 22) as i32;
            let mut raw = zstd::stream::raw::Encoder::new(lvl)
                .map_err(|e| DebToolError::Io(e.to_string()))?;
            use zstd::zstd_safe::CParameter;
            raw.set_parameter(CParameter::ContentSizeFlag(true))
                .and_then(|_| raw.set_parameter(CParameter::ChecksumFlag(true)))
                .and_then(|_| raw.set_pledged_src_size(Some(tar.len() as u64)))
                .map_err(|e| DebToolError::Io(e.to_string()))?;
            let mut enc = zstd::stream::write::Encoder::with_encoder(Vec::new(), raw);
            use std::io::Write as _;
            enc.write_all(tar)?;
            enc.finish().map_err(|e| DebToolError::Io(e.to_string()))
        }
    }
}

/// Write one `ar` member (60-byte header + data + pad).
fn ar_member(out: &mut Vec<u8>, name: &str, data: &[u8], mtime: u64) {
    let mut header = [0u8; 60];
    // dpkg-deb's ar writer space-pads the 16-byte name field (no '/' suffix)
    // and stamps members with the current time. All member names this tool
    // emits — debian-binary, control.tar.*, data.tar.* — fit in 16 bytes.
    let nb = name.as_bytes();
    header[..nb.len().min(16)].copy_from_slice(&nb[..nb.len().min(16)]);
    for b in &mut header[nb.len().min(16)..16] {
        *b = b' ';
    }
    write_dec(&mut header[16..28], mtime, 12);
    write_dec(&mut header[28..34], 0, 6); // uid
    write_dec(&mut header[34..40], 0, 6); // gid
                                          // Mode is written in octal like dpkg_ar's %-8lo format.
    let mode_s = format!("{:o}", 0o100644);
    let mb = mode_s.as_bytes();
    header[40..40 + mb.len()].copy_from_slice(mb);
    for b in &mut header[40 + mb.len()..48] {
        *b = b' ';
    }
    write_dec(&mut header[48..58], data.len() as u64, 10);
    header[58] = b'`';
    header[59] = b'\n';
    out.extend_from_slice(&header);
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

fn write_dec(field: &mut [u8], value: u64, width: usize) {
    let s = format!("{value:<width$}", width = width - 1);
    let bytes = s.as_bytes();
    let n = bytes.len().min(field.len());
    field[..n].copy_from_slice(&bytes[..n]);
    for b in &mut field[n..] {
        *b = b' ';
    }
}

// ==================== Debian control parser (parsedb subset) ====================
//
// Ports the semantics of dpkg's lib/dpkg/parse.c + parsehelp.c
// `parseversion()` for `pdb_parse_binary` control files: field scanning,
// duplicate detection, per-field validators, and verify-time warnings.

/// A Debian version split per `parseversion(3)`.
#[derive(Debug, Clone)]
pub struct DpkgVersion {
    pub epoch: u64,
    pub version: String,
    pub revision: String,
}

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn is_c_space_char(c: char) -> bool {
    c.is_ascii() && c_isspace(c as u8)
}

/// `pkg_name_is_illegal()` from parsehelp.c — package-name legality for
/// the `Package` field (and dependency names).
fn pkg_name_is_illegal(p: &str) -> Option<String> {
    let b = p.as_bytes();
    if b.is_empty() {
        return Some("may not be empty string".into());
    }
    if !b[0].is_ascii_alphanumeric() {
        return Some("must start with an alphanumeric character".into());
    }
    for &c in &b[1..] {
        if !(c.is_ascii_alphanumeric() || matches!(c, b'-' | b'+' | b'.' | b'_')) {
            return Some(format!(
                "character '{}' not allowed (only letters, digits and characters '-+._')",
                c as char
            ));
        }
    }
    None
}

/// A line starts a value continuation when its first char is c_isspace
/// (a '\n' cannot appear inside a `split('\n')` element).
fn starts_field_sep(s: &str) -> bool {
    s.chars().next().is_some_and(is_c_space_char)
}

/// `parseversion()` from dpkg parsehelp.c — returns the inner diagnostic
/// (without the `version '%s' has bad syntax:` wrapper).
fn parseversion(s: &str) -> Result<DpkgVersion, String> {
    let b = s.as_bytes();
    let mut start = 0usize;
    while start < b.len() && is_blank(b[start]) {
        start += 1;
    }
    let mut end = start;
    while end < b.len() && !is_blank(b[end]) {
        end += 1;
    }
    // Embedded-space check: only blanks may follow `end`.
    let mut p = end;
    while p < b.len() && is_blank(b[p]) {
        p += 1;
    }
    let trimmed = &s[start..end];
    if trimmed.is_empty() {
        return Err("version string is empty".into());
    }
    if p < b.len() {
        return Err("version string has embedded spaces".into());
    }

    // Epoch: strtol over the first ':'-containing prefix.
    let mut rest = trimmed;
    let mut epoch: u64 = 0;
    if let Some(colon) = rest.find(':') {
        // strtol: optional sign then digits.
        let cb = rest.as_bytes();
        let mut i = 0usize;
        if i < cb.len() && (cb[i] == b'+' || cb[i] == b'-') {
            i += 1;
        }
        let digits_start = i;
        let mut val: i128 = 0;
        let mut overflow = false;
        while i < cb.len() && cb[i].is_ascii_digit() {
            val = val * 10 + (cb[i] - b'0') as i128;
            if val > i64::MAX as i128 {
                overflow = true;
            }
            i += 1;
        }
        if i == digits_start {
            return Err("epoch in version is empty".into());
        }
        if colon != i {
            return Err("epoch in version is not number".into());
        }
        // sign handling: strtol consumed the sign as part of the number.
        let negative = cb[0] == b'-';
        if negative {
            val = -val;
        }
        if val < 0 {
            return Err("epoch in version is negative".into());
        }
        if val > i32::MAX as i128 || overflow {
            return Err("epoch in version is too big".into());
        }
        epoch = val as u64;
        rest = &rest[colon + 1..];
        if rest.is_empty() {
            return Err("nothing after colon in version number".into());
        }
    }

    // `end` in C points into the original string; after the epoch strip the
    // version spans up to the first blank — already handled by `trimmed`.
    let mut version = rest.to_string();
    let mut revision = String::new();
    if let Some(hyphen) = version.rfind('-') {
        revision = version[hyphen + 1..].to_string();
        version.truncate(hyphen);
        if revision.is_empty() {
            return Err("revision number is empty".into());
        }
    }
    if version.is_empty() {
        return Err("version number is empty".into());
    }
    let vb = version.as_bytes();
    if !vb[0].is_ascii_digit() {
        return Err("version number does not start with digit".into());
    }
    for &c in &vb[1..] {
        if !(c.is_ascii_alphanumeric() || b".-+~:".contains(&c)) {
            return Err("invalid character in version number".into());
        }
    }
    for &c in revision.as_bytes() {
        if !(c.is_ascii_alphanumeric() || b".+~".contains(&c)) {
            return Err("invalid character in revision number".into());
        }
    }
    Ok(DpkgVersion {
        epoch,
        version,
        revision,
    })
}

/// `varbufversion(vb, v, vdew_nonambig)`: epoch shown only when nonzero or
/// when version/revision contain ':' (disambiguation).
fn dpkg_version_string(v: &DpkgVersion) -> String {
    let mut out = String::new();
    if v.epoch != 0 || v.version.contains(':') || v.revision.contains(':') {
        out.push_str(&v.epoch.to_string());
        out.push(':');
    }
    out.push_str(&v.version);
    if !v.revision.is_empty() {
        out.push('-');
        out.push_str(&v.revision);
    }
    out
}

/// Upstream part only (for `source:Upstream-Version`).
fn dpkg_version_upstream(v: &DpkgVersion) -> String {
    v.version.clone()
}

/// Field names known to dpkg's `fieldinfos` table (binary control).
const KNOWN_FIELDS: &[&str] = &[
    "Package",
    "Essential",
    "Protected",
    "Status",
    "Priority",
    "Section",
    "Installed-Size",
    "Origin",
    "Maintainer",
    "Bugs",
    "Architecture",
    "Multi-Arch",
    "Source",
    "Version",
    "Config-Version",
    "Replaces",
    "Provides",
    "Depends",
    "Pre-Depends",
    "Recommends",
    "Suggests",
    "Breaks",
    "Conflicts",
    "Enhances",
    "Conffiles",
    "Filename",
    "Size",
    "MD5sum",
    "MSDOS-Filename",
    "Description",
    "Triggers-Pending",
    "Triggers-Awaited",
    "Recommended",
    "Optional",
    "Class",
    "Revision",
    "Package-Revision",
    "Package_Revision",
];

const DEP_FIELDS: &[&str] = &[
    "Replaces",
    "Provides",
    "Depends",
    "Pre-Depends",
    "Recommends",
    "Suggests",
    "Breaks",
    "Conflicts",
    "Enhances",
];

fn canonical_field(name: &str) -> Option<&'static str> {
    KNOWN_FIELDS
        .iter()
        .find(|n| n.eq_ignore_ascii_case(name))
        .copied()
}

/// Dependency fields validated per dpkg's f_dependency: each alternative's
/// `(relation version)` is checked with parseversion.
fn check_dependency_field(
    canon: &str,
    value: &str,
    filename: &str,
    lno: usize,
    pkg: &str,
) -> Result<(), DebToolError> {
    for dep in value.split(',') {
        for alt in dep.split('|') {
            let alt = alt.trim();
            if alt.is_empty() {
                continue;
            }
            // Dependency name: first token up to whitespace or '('.
            let name_end = alt
                .find(|c: char| c.is_whitespace() || c == '(')
                .unwrap_or(alt.len());
            let depname = &alt[..name_end];
            // Find "( relation version )" groups.
            let mut rest = alt;
            while let Some(open) = rest.find('(') {
                let after = &rest[open + 1..];
                let Some(close) = after.find(')') else {
                    break;
                };
                let inner = after[..close].trim();
                // Strip a leading relation operator.
                let ver = inner
                    .trim_start_matches("<<=")
                    .trim_start_matches('=')
                    .trim_start_matches(">>")
                    .trim_start_matches('>')
                    .trim_start_matches('<')
                    .trim();
                if !ver.is_empty() {
                    if let Err(inner_msg) = parseversion(ver) {
                        return Err(DebToolError::Control(format!(
                            "parsing file '{filename}' near line {lno} package '{pkg}':\n \
                             '{canon}' field, reference to '{depname}': \
                             version '{ver}': {inner_msg}"
                        )));
                    }
                }
                rest = &after[close + 1..];
            }
        }
    }
    Ok(())
}

/// Conffiles field validator (f_conffiles): every value line must start
/// with a space; entries are ` /path [md5] [obsolete|remove-on-upgrade]`.
fn check_conffiles_field(
    canon: &str,
    value: &str,
    filename: &str,
    lno: usize,
    pkg: &str,
) -> Result<(), DebToolError> {
    for line in value.split('\n') {
        if line.is_empty() {
            continue;
        }
        let mut chars = line.chars();
        let c = chars.next().unwrap();
        if c != ' ' {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {lno} package '{pkg}':\n \
                 value for '{canon}' field has line starting with non-space '{c}'"
            )));
        }
        let body = line[1..].trim_end();
        if body.is_empty() {
            continue;
        }
        // Last word may be a flag; the word before it may be an md5 hash.
        let mut words: Vec<&str> = body.split_whitespace().collect();
        while let Some(last) = words.last() {
            if *last == "obsolete" || *last == "remove-on-upgrade" {
                words.pop();
                continue;
            }
            break;
        }
        if let Some(last) = words.last() {
            if last.len() == 32 && last.bytes().all(|b| b.is_ascii_hexdigit()) {
                words.pop();
            }
        }
        let path = words.first().copied().unwrap_or("");
        if !path.starts_with('/') || path.len() < 2 {
            let shown = &line[..line.len().min(250)];
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {lno} package '{pkg}':\n \
                 value for '{canon}' field has malformed line '{shown}'"
            )));
        }
    }
    Ok(())
}

/// One parsed control field.
#[derive(Debug)]
pub struct BinField {
    /// Name as written in the file (first-seen spelling).
    pub file_name: String,
    /// dpkg-canonical name for known fields, else the file spelling.
    pub canon: String,
    /// Raw unfolded value (continuation lines keep leading whitespace).
    pub value: String,
    /// 1-based line where the value ends.
    pub end_line: usize,
    /// Whether this is a dpkg-known field.
    pub known: bool,
}

/// A parsed binary-package control file (`parsedb` with
/// `pdb_parse_binary | pdb_ignore_archives` semantics).
#[derive(Debug, Default)]
pub struct ParsedBin {
    pub fields: Vec<BinField>,
    /// Lowercased package name (`Package` field, normalized).
    pub name: String,
    /// Raw `Version` field value.
    pub version_raw: String,
    /// Parsed `Version` (None if absent).
    pub version: Option<DpkgVersion>,
    /// Raw `Architecture` value.
    pub arch: String,
    /// Raw `Multi-Arch` value.
    pub multiarch: String,
    /// User-defined `Priority` value when not a known priority.
    pub priority_other: Option<String>,
    /// Parse/verify warnings: (line, has-package-name, message).
    pub warnings: Vec<(usize, bool, String)>,
    /// Line number used for verify-time diagnostics.
    pub verify_line: usize,
}

impl ParsedBin {
    /// Field lookup (case-insensitive), returning the display value:
    /// `Package` is lowercased, `Version` is normalized, others raw.
    pub fn value(&self, name: &str) -> Option<String> {
        let canon = canonical_field(name);
        for f in &self.fields {
            if canon.is_some() {
                if f.known && f.canon.eq_ignore_ascii_case(name) {
                    return Some(self.field_display(f));
                }
            } else if f.file_name.eq_ignore_ascii_case(name) {
                return Some(f.value.clone());
            }
        }
        // Unknown requested name: match any field by file spelling.
        canon?;
        None
    }

    pub fn field_display(&self, f: &BinField) -> String {
        if f.canon.eq_ignore_ascii_case("Package") {
            self.name.clone()
        } else if f.canon.eq_ignore_ascii_case("Version") {
            self.version
                .as_ref()
                .map(dpkg_version_string)
                .unwrap_or_else(|| f.value.clone())
        } else {
            f.value.clone()
        }
    }

    fn raw_field(&self, canon: &str) -> Option<&BinField> {
        self.fields
            .iter()
            .find(|f| f.canon.eq_ignore_ascii_case(canon))
    }

    /// First line of `Description` (synopsis).
    pub fn synopsis(&self) -> String {
        self.raw_field("Description")
            .map(|f| f.value.split('\n').next().unwrap_or("").to_string())
            .unwrap_or_default()
    }

    /// `pkgbin_name(pnaw_nonambig)`: name + `:arch` when Multi-Arch: same.
    pub fn qual_name(&self) -> String {
        if self.multiarch == "same" && !self.arch.is_empty() {
            format!("{}:{}", self.name, self.arch)
        } else {
            self.name.clone()
        }
    }

    /// Source package name: `Source` up to first space, else package name.
    pub fn source_name(&self) -> String {
        if let Some(f) = self.raw_field("Source") {
            let v = f.value.trim();
            if !v.is_empty() {
                let end = v.find(' ').unwrap_or(v.len());
                return v[..end].to_string();
            }
        }
        self.name.clone()
    }

    /// Source version: first `(...)` group of `Source` validated via
    /// `parseversion` (normalized on success), else the binary `Version`.
    /// Returns `(version, raw_parens_text)`; `Err((inner, raw))` carries
    /// the parseversion diagnostic and the raw parens text for display.
    pub fn source_version_detail(&self) -> Result<(Option<DpkgVersion>, String), (String, String)> {
        if let Some(f) = self.raw_field("Source") {
            let v = f.value.trim();
            if let Some(open) = v.find('(') {
                let after = &v[open + 1..];
                if let Some(close) = after.find(')') {
                    let inner = &after[..close];
                    return match parseversion(inner) {
                        Ok(dv) => Ok((Some(dv), inner.to_string())),
                        Err(e) => Err((e, inner.to_string())),
                    };
                }
            }
        }
        Ok((self.version.clone(), String::new()))
    }
}

/// Diagnostic for the unterminated final line of a control file, mirroring
/// the EOF branches of `parse_stanza()` in lib/dpkg/parse.c. `k`-style
/// helpers reproduce the "consumed char leaves the parser at EOF" checks:
/// a single remaining byte is consumed by `parse_getc()` and then
/// `parse_at_eof()` is true.
fn eof_line_error(line: &str, filename: &str, i: usize, bin: &ParsedBin) -> DebToolError {
    let pkg = pkg_part(bin);
    let err = |msg: String| {
        DebToolError::Control(format!(
            "parsing file '{filename}' near line {i}{pkg}:\n {msg}"
        ))
    };
    let bytes = line.as_bytes();
    // Field-name scan: stops at c_isspace or ':'.
    let mut j = 0usize;
    while j < bytes.len() && !c_isspace(bytes[j]) && bytes[j] != b':' {
        j += 1;
    }
    if j == 0 {
        // First char is ':' (c_isspace would have made it a continuation).
        return err("empty field name".into());
    }
    if j == bytes.len() {
        // Pure name running into EOF: the unterminated terminator is not
        // counted, so the reported name loses its last byte.
        let name_raw = &line[..j];
        if name_raw.starts_with('-') {
            return err(format!("field name '{name_raw}' cannot start with hyphen"));
        }
        let shown = String::from_utf8_lossy(&bytes[..j.saturating_sub(1)]);
        return err(format!("end of file after field name '{shown}'"));
    }
    let name_raw = &line[..j];
    if name_raw.starts_with('-') {
        return err(format!("field name '{name_raw}' cannot start with hyphen"));
    }
    // Skip blanks before ':'; `k` lands on the first non-space byte.
    let mut k = j;
    while k < bytes.len() && c_isspace(bytes[k]) {
        k += 1;
    }
    // The byte at k (or its absence) is consumed by parse_getc(); EOF
    // follows when nothing or a single byte remains.
    if k >= bytes.len() || k == bytes.len() - 1 {
        return err(format!("end of file after field name '{name_raw}'"));
    }
    if bytes[k] != b':' {
        return err(format!("field name '{name_raw}' must be followed by colon"));
    }
    // After ':': skip blanks; EOF-before-value when ≤1 byte remains.
    let mut m = k + 1;
    while m < bytes.len() && c_isspace(bytes[m]) {
        m += 1;
    }
    if m >= bytes.len() || m == bytes.len() - 1 {
        err(format!(
            "end of file before value of field '{name_raw}' (missing final newline)"
        ))
    } else {
        err(format!(
            "end of file during value of field '{name_raw}' (missing final newline)"
        ))
    }
}

/// Parse a binary control file like `parsedb(pdb_parse_binary |
/// pdb_ignore_archives)`. `filename` is used verbatim in diagnostics.
pub fn parse_binary_control(text: &str, filename: &str) -> Result<ParsedBin, DebToolError> {
    let mut bin = ParsedBin::default();
    let lines: Vec<&str> = text.split('\n').collect();
    // `split('\n')` on a trailing-newline file yields a phantom empty last
    // element. `ps->lno` counts consumed '\n' characters; for content on
    // line index i that equals i, and after a field completes it equals
    // the index of its last line plus one. parse_stanza() counts the
    // final field's '\n' twice when the file ends right after it
    // (c == '\n' at stanza end).
    let nl = text.bytes().filter(|&b| b == b'\n').count();
    bin.verify_line = nl + usize::from(text.ends_with('\n') && !text.ends_with("\n\n"));
    // Index of the unterminated last line when the file lacks a final
    // newline; parse_stanza() reports EOF errors for it.
    let eof_idx = if text.is_empty() || text.ends_with('\n') {
        usize::MAX
    } else {
        lines.len() - 1
    };
    // Index of the last content line; consuming its terminating '\n' (or
    // hitting EOF on an unterminated line) leaves the parser at end of
    // file, which changes name-scanning diagnostics.
    let last_idx = if text.is_empty() {
        usize::MAX
    } else if text.ends_with('\n') {
        lines.len().saturating_sub(2)
    } else {
        lines.len() - 1
    };

    let mut i = 0usize;
    // Skip leading blank lines (only truly empty lines — a whitespace-only
    // line is a field-name error, not a separator).
    while i < lines.len() && lines[i].is_empty() {
        i += 1;
    }
    let mut seen_known: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_user: std::collections::HashSet<String> = std::collections::HashSet::new();

    while i < lines.len() {
        let line = lines[i];
        // ps->lno while scanning line i equals i (one '\n' per prior line).
        if line.is_empty() {
            break; // stanza separator
        }
        if i == eof_idx {
            // A lone trailing byte is consumed as the previous field's
            // break character; the EOF check then ends the stanza, so the
            // byte is silently ignored.
            if line.len() == 1 {
                break;
            }
            // Unterminated last line: parse_stanza() reports the EOF state
            // reached while scanning it.
            return Err(eof_line_error(line, filename, i, &bin));
        }
        if starts_field_sep(line) {
            // Continuation without a field — dpkg reports empty field name.
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {i}{}:\n empty field name",
                pkg_part(&bin)
            )));
        }
        // Field name: up to c_isspace or ':'.
        let bytes = line.as_bytes();
        let mut j = 0usize;
        while j < bytes.len() && !c_isspace(bytes[j]) && bytes[j] != b':' {
            j += 1;
        }
        let name_raw = &line[..j];
        if name_raw.is_empty() {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {i}{}:\n empty field name",
                pkg_part(&bin)
            )));
        }
        if name_raw.starts_with('-') {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {i}{}:\n \
                 field name '{name_raw}' cannot start with hyphen",
                pkg_part(&bin)
            )));
        }
        // Skip c_isspace before ':' (a '\n' cannot appear inside a line).
        let mut k = j;
        while k < bytes.len() && c_isspace(bytes[k]) {
            k += 1;
        }
        if k >= bytes.len() || bytes[k] != b':' {
            if k < bytes.len() {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {i}{}:\n \
                     field name '{name_raw}' must be followed by colon",
                    pkg_part(&bin)
                )));
            }
            // Name followed only by blanks, no colon. If this is the last
            // content line the terminating '\n' leaves the parser at EOF.
            if i == last_idx {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {i}{}:\n \
                     end of file after field name '{name_raw}'",
                    pkg_part(&bin)
                )));
            }
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {i}{}:\n \
                 newline in field name '{name_raw}'",
                pkg_part(&bin)
            )));
        }
        // Skip c_isspace after ':' on the same line.
        let mut vstart = k + 1;
        while vstart < bytes.len() && c_isspace(bytes[vstart]) {
            vstart += 1;
        }
        // A final `Field:` line leaves the parser at EOF right after the
        // value-skip loop — "end of file before value".
        if i == last_idx && vstart >= bytes.len() {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {i}{}:\n \
                 end of file before value of field '{name_raw}' \
                 (missing final newline)",
                pkg_part(&bin)
            )));
        }
        // Collect value: same-line remainder + verbatim continuation lines.
        let mut value = String::new();
        let mut end_line = i + 1;
        let first_has_content = vstart < bytes.len();
        if first_has_content {
            value.push_str(&line[vstart..]);
        } else {
            value.push('\n');
        }
        i += 1;
        while i < lines.len() {
            let cl = lines[i];
            if starts_field_sep(cl) {
                if i == eof_idx {
                    if cl.len() == 1 {
                        // Lone trailing byte: consumed as the break char,
                        // EOF ends the value and the stanza.
                        break;
                    }
                    return Err(DebToolError::Control(format!(
                        "parsing file '{filename}' near line {i}{}:\n \
                         end of file during value of field '{name_raw}' \
                         (missing final newline)",
                        pkg_part(&bin)
                    )));
                }
                if cl.chars().all(is_c_space_char) {
                    // Whitespace-only continuation line: blank_line stays
                    // set when its '\n' is reached.
                    return Err(DebToolError::Control(format!(
                        "parsing file '{filename}' near line {i}{}:\n \
                         blank line in value of field '{name_raw}'",
                        pkg_part(&bin)
                    )));
                }
                value.push('\n');
                value.push_str(cl);
                end_line = i + 1;
                i += 1;
            } else {
                break;
            }
        }
        // Trim trailing c_isspace (the final '\n' and trailing blanks).
        while value.ends_with(is_c_space_char) {
            value.pop();
        }
        if !first_has_content && value.starts_with('\n') && value.len() == 1 {
            value.clear();
        }
        // If the first line was empty and there were no continuations the
        // value is just "\n" → trimmed to empty already.

        // Duplicate detection.
        let canon = canonical_field(name_raw);
        let known = canon.is_some();
        let canon_name = canon.unwrap_or(name_raw).to_string();
        let dup_key = name_raw.to_lowercase();
        if known {
            if !seen_known.insert(canon_name.to_lowercase()) {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {end_line}{}:\n \
                     duplicate value for '{canon_name}' field",
                    pkg_part(&bin)
                )));
            }
        } else {
            if name_raw.len() < 2 {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {end_line}{}:\n \
                     user-defined field name '{name_raw}' too short",
                    pkg_part(&bin)
                )));
            }
            if !seen_user.insert(dup_key) {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {end_line}{}:\n \
                     duplicate value for user-defined field '{name_raw}'",
                    pkg_part(&bin)
                )));
            }
        }

        // Field validators.
        if canon_name.eq_ignore_ascii_case("Package") {
            // f_name(): pkg_name_is_illegal() before the name is recorded,
            // so diagnostics carry no `package '…'` part yet.
            if let Some(reason) = pkg_name_is_illegal(&value) {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {end_line}:\n \
                     invalid package name in '{canon_name}' field: {reason}"
                )));
            }
            bin.name = value.to_lowercase();
        } else if canon_name.eq_ignore_ascii_case("Version") {
            match parseversion(&value) {
                Ok(v) => bin.version = Some(v),
                Err(inner) => {
                    let vshow: String = value.chars().take(250).collect();
                    return Err(DebToolError::Control(format!(
                        "parsing file '{filename}' near line {end_line}{}:\n \
                         '{canon_name}' field value '{vshow}': {inner}",
                        pkg_part(&bin)
                    )));
                }
            }
            bin.version_raw = value.clone();
        } else if canon_name.eq_ignore_ascii_case("Architecture") {
            bin.arch = value.clone();
        } else if canon_name.eq_ignore_ascii_case("Multi-Arch") {
            bin.multiarch = value.clone();
        } else if canon_name.eq_ignore_ascii_case("Priority") {
            let lv = value.to_lowercase();
            if !["required", "important", "optional", "extra"].contains(&lv.as_str()) {
                bin.priority_other = Some(value.clone());
            }
        } else if DEP_FIELDS
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&canon_name))
        {
            check_dependency_field(&canon_name, &value, filename, end_line, &bin.qual_name())?;
        } else if canon_name.eq_ignore_ascii_case("Conffiles") {
            check_conffiles_field(&canon_name, &value, filename, end_line, &bin.qual_name())?;
        }

        bin.fields.push(BinField {
            file_name: name_raw.to_string(),
            canon: canon_name,
            value,
            end_line,
            known,
        });
    }

    // ---- verify phase (pkg_parse_verify subset for binary packages) ----
    let vl = bin.verify_line;
    let pkg_display = if bin.name.is_empty() {
        String::new()
    } else {
        format!(" package '{}'", bin.qual_name())
    };
    // Package: must have.
    let pkg_field = bin.raw_field("Package");
    match pkg_field {
        None => {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {vl}:\n missing 'Package' field"
            )));
        }
        Some(f) if f.value.is_empty() => {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {vl}{}:\n \
                 empty value for 'Package' field",
                pkg_display
            )));
        }
        _ => {}
    }
    // Description / Maintainer: ensure (warnings).
    for field in ["Description", "Maintainer"] {
        match bin.raw_field(field) {
            None => {
                bin.warnings
                    .push((vl, !bin.name.is_empty(), format!("missing '{field}' field")))
            }
            Some(f) if f.value.is_empty() => bin.warnings.push((
                vl,
                !bin.name.is_empty(),
                format!("empty value for '{field}' field"),
            )),
            _ => {}
        }
    }
    // Version: must have.
    match bin.raw_field("Version") {
        None => {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {vl}{pkg_display}:\n \
                 missing 'Version' field"
            )));
        }
        Some(f) if f.value.is_empty() => {
            return Err(DebToolError::Control(format!(
                "parsing file '{filename}' near line {vl}{pkg_display}:\n \
                 empty value for 'Version' field"
            )));
        }
        _ => {}
    }
    // Architecture: warnings only.
    match bin.raw_field("Architecture") {
        None => bin.warnings.push((
            vl,
            !bin.name.is_empty(),
            "missing 'Architecture' field".into(),
        )),
        Some(f) if f.value.is_empty() => bin.warnings.push((
            vl,
            !bin.name.is_empty(),
            "empty value for 'Architecture' field".into(),
        )),
        _ => {}
    }
    // Multi-Arch: same requires a real architecture.
    if bin.multiarch == "same" {
        let arch_state = bin.raw_field("Architecture").map(|f| f.value.as_str());
        match arch_state {
            None | Some("") => {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {vl}{pkg_display}:\n \
                     package has 'Multi-Arch: same' field but is missing architecture"
                )));
            }
            Some("all") => {
                return Err(DebToolError::Control(format!(
                    "parsing file '{filename}' near line {vl}{pkg_display}:\n \
                     package has 'Multi-Arch: same' field but is architecture 'all'"
                )));
            }
            _ => {}
        }
    }
    Ok(bin)
}

/// ` package '{name}'` fragment for parse diagnostics (empty when the
/// package name is not yet known).
fn pkg_part(bin: &ParsedBin) -> String {
    if bin.name.is_empty() {
        String::new()
    } else {
        format!(" package '{}'", bin.qual_name())
    }
}

/// Emit collected parse warnings to stderr; returns the count.
pub fn emit_bin_warnings(bin: &ParsedBin, filename: &str) -> usize {
    let mut n = 0usize;
    for (lno, has_pkg, msg) in &bin.warnings {
        let pkg = if *has_pkg {
            format!(" package '{}'", bin.qual_name())
        } else {
            String::new()
        };
        eprintln!("dpkg-deb: warning: parsing file '{filename}' near line {lno}{pkg}:\n {msg}");
        n += 1;
    }
    n
}

/// Control-file text of a `.deb` for parsedb consumers.
pub fn control_text(deb: &DebArchive) -> Result<String, DebToolError> {
    let tar = deb.control_tar_bytes()?;
    let (_, data) = tar_file_bytes(&tar, "control")
        .ok_or(DebToolError::Deb(DebError::MissingMember("control")))?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// Tempdir-style control path used in `-f`/`-W` diagnostics.
fn temp_control_path() -> String {
    format!("{}/control", fake_tmpdir())
}
