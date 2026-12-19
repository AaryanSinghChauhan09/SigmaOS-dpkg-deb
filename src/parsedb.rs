//! Faithful port of dpkg 1.22.6 `lib/dpkg/parse.c` + `fields.c` +
//! `parsehelp.c` + `dump.c` writers for
//! `pdb_parse_binary | pdb_ignore_archives`
//! (`pdb_recordavailable | pdb_rejectstatus | pdb_single_stanza`).
//!
//! The parser is byte-oriented like the C original: field values keep
//! their embedded newlines and continuation-line whitespace, diagnostics
//! carry `ps->lno` line numbers, and warnings are collected in order so
//! they can be flushed before any fatal diagnostic (the C code prints
//! each warning as it is generated).

use crate::{dpkg_version_string, parseversion, DpkgVersion};

// ---------------------------------------------------------------------------
// c-ctype.h — ASCII-only character classes
// ---------------------------------------------------------------------------

fn c_isspace(c: u8) -> bool {
    matches!(c, b' ' | 0x0b | b'\t' | 0x0c | b'\r' | b'\n')
}
fn c_isalnum(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}
fn c_tolower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

const MSDOS_EOF: u8 = 0x1a;

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

/// One collected `parse_warn` diagnostic: (line, package-fragment, body).
/// `package-fragment` is `" package '<qualname>'"` or `""`; `body` is the
/// raw `parse_warn` message text (which may itself contain newlines).
pub type Warn = (usize, String, String);

fn ascii_case_eq(a: &[u8], b: &str) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.bytes())
            .all(|(x, y)| c_tolower(*x) == c_tolower(y))
}

/// `%.255s` — first 255 bytes, lossy-decoded.
fn trunc255(b: &[u8]) -> String {
    String::from_utf8_lossy(&b[..b.len().min(255)]).into_owned()
}

// ---------------------------------------------------------------------------
// dpkg_arch (arch.c)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchType {
    None,
    Empty,
    Wildcard,
    All,
    Native,
    Illegal,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct ArchRef {
    pub name: String,
    pub ty: ArchType,
}

impl ArchRef {
    fn none() -> Self {
        Self {
            name: String::new(),
            ty: ArchType::None,
        }
    }
}

/// Host architecture name, matching the C `ARCHITECTURE` define.
fn host_arch() -> &'static str {
    "amd64"
}

/// `dpkg_arch_name_is_illegal()` — None when valid.
fn arch_name_is_illegal(name: &str) -> Option<String> {
    let b = name.as_bytes();
    if b.is_empty() {
        return Some("may not be empty string".into());
    }
    if !c_isalnum(b[0]) {
        return Some("must start with an alphanumeric".into());
    }
    for &c in &b[1..] {
        if !c_isalnum(c) && c != b'-' {
            return Some(format!(
                "character '{}' not allowed (only letters, digits and characters '-')",
                c as char
            ));
        }
    }
    None
}

/// `dpkg_arch_find()` for the builtin list [native, all, any].
fn arch_find(name: &str) -> ArchRef {
    if name.is_empty() {
        return ArchRef {
            name: String::new(),
            ty: ArchType::Empty,
        };
    }
    let ty = if name == host_arch() {
        ArchType::Native
    } else if name == "all" {
        ArchType::All
    } else if name == "any" {
        ArchType::Wildcard
    } else if arch_name_is_illegal(name).is_some() {
        ArchType::Illegal
    } else {
        ArchType::Unknown
    };
    ArchRef {
        name: name.to_string(),
        ty,
    }
}

// ---------------------------------------------------------------------------
// namevalue tables (pkg-namevalue.c)
// ---------------------------------------------------------------------------

/// `namevalue_find_by_name`: first table entry that is a case-insensitive
/// prefix of `s`.
fn nv_find<'a>(table: &'a [(&'static str, i32)], s: &[u8]) -> Option<&'a (&'static str, i32)> {
    table.iter().find(|(name, _)| {
        let nb = name.as_bytes();
        s.len() >= nb.len()
            && s[..nb.len()]
                .iter()
                .zip(nb.iter())
                .all(|(a, b)| c_tolower(*a) == c_tolower(*b))
    })
}

const BOOLEAN_INFOS: &[(&str, i32)] = &[("no", 0), ("yes", 1)];
const MULTIARCH_INFOS: &[(&str, i32)] = &[("no", 0), ("same", 1), ("allowed", 2), ("foreign", 3)];
pub const MULTIARCH_NAMES: &[&str] = &["no", "same", "allowed", "foreign"];
const PRIORITY_INFOS: &[(&str, i32)] = &[
    ("required", 0),
    ("important", 1),
    ("standard", 2),
    ("optional", 3),
    ("extra", 4),
    ("unknown", 6),
];
const PRIORITY_NAMES: &[&str] = &[
    "required",
    "important",
    "standard",
    "optional",
    "extra",
    "unknown",
];

const PKG_PRIO_UNKNOWN: i32 = 6;
const PKG_PRIO_OTHER: i32 = 5;
const PKG_MULTIARCH_NO: i32 = 0;
const PKG_MULTIARCH_SAME: i32 = 1;

/// `parse_nv` modes.
#[derive(PartialEq)]
enum NvMode {
    Last,
    #[allow(dead_code)]
    Next,
    Fallback,
}

/// `parse_nv()` — returns (value, rest-after-match). On no-match with
/// FALLBACK returns (-1, ""). Errors are `ps->err.str` contents.
fn parse_nv<'a>(
    mode: NvMode,
    s: &'a [u8],
    table: &[(&'static str, i32)],
) -> Result<(i32, &'a [u8]), String> {
    if s.is_empty() {
        return Err("is missing a value".into());
    }
    match nv_find(table, s) {
        None => {
            if mode != NvMode::Fallback {
                let show: String = s.iter().take(50).map(|&c| c as char).collect();
                return Err(format!("has invalid value '{show}'"));
            }
            Ok((-1, b""))
        }
        Some((name, value)) => {
            let mut end = name.len();
            while end < s.len() && c_isspace(s[end]) {
                end += 1;
            }
            let rest = &s[end..];
            if mode != NvMode::Next && !rest.is_empty() {
                return Err("has trailing junk".into());
            }
            Ok((*value, rest))
        }
    }
}

// ---------------------------------------------------------------------------
// Dependency structures (fields.c f_dependency + dump.c varbufdependency)
// ---------------------------------------------------------------------------

/// `struct dependency` type — `fieldinfo.integer` dep_* values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind {
    Replaces,
    Provides,
    Depends,
    PreDepends,
    Recommends,
    Suggests,
    Breaks,
    Conflicts,
    Enhances,
}

impl DepKind {
    fn from_fip(fip: usize) -> Option<Self> {
        Some(match fip {
            FIP_REPLACES => Self::Replaces,
            FIP_PROVIDES => Self::Provides,
            FIP_DEPENDS => Self::Depends,
            FIP_PRE_DEPENDS => Self::PreDepends,
            FIP_RECOMMENDS => Self::Recommends,
            FIP_SUGGESTS => Self::Suggests,
            FIP_BREAKS => Self::Breaks,
            FIP_CONFLICTS => Self::Conflicts,
            FIP_ENHANCES => Self::Enhances,
            _ => return None,
        })
    }
    fn bans_alternatives(self) -> bool {
        matches!(
            self,
            Self::Conflicts | Self::Breaks | Self::Provides | Self::Replaces
        )
    }
    fn field_name(self) -> &'static str {
        FIELDINFOS[dep_fip(self)]
    }
    fn slot(self) -> usize {
        dep_slot(self)
    }
}

const fn dep_fip(kind: DepKind) -> usize {
    match kind {
        DepKind::Replaces => FIP_REPLACES,
        DepKind::Provides => FIP_PROVIDES,
        DepKind::Depends => FIP_DEPENDS,
        DepKind::PreDepends => FIP_PRE_DEPENDS,
        DepKind::Recommends => FIP_RECOMMENDS,
        DepKind::Suggests => FIP_SUGGESTS,
        DepKind::Breaks => FIP_BREAKS,
        DepKind::Conflicts => FIP_CONFLICTS,
        DepKind::Enhances => FIP_ENHANCES,
    }
}

const fn dep_slot(kind: DepKind) -> usize {
    match kind {
        DepKind::Replaces => 0,
        DepKind::Provides => 1,
        DepKind::Depends => 2,
        DepKind::PreDepends => 3,
        DepKind::Recommends => 4,
        DepKind::Suggests => 5,
        DepKind::Breaks => 6,
        DepKind::Conflicts => 7,
        DepKind::Enhances => 8,
    }
}

// dpkg_relation bit values (version.h).
const REL_EQ: u8 = 1;
const REL_LT: u8 = 2;
const REL_GT: u8 = 4;

/// `struct deppossi` — one package possibility inside a dependency group.
#[derive(Debug, Clone)]
pub struct DepPoss {
    /// Lowercased package name (`pkg_hash_find_set`).
    pub name: String,
    /// Explicit `:arch` qualifier as written (None = implicit).
    pub arch_qual: Option<String>,
    /// verrel bitmask; 0 = DPKG_RELATION_NONE.
    pub verrel: u8,
    pub version: Option<DpkgVersion>,
}

/// `struct dependency` — comma-separated group of `|` alternatives.
#[derive(Debug, Clone)]
pub struct DepGroup {
    pub poss: Vec<DepPoss>,
}

impl DepGroup {
    /// `varbufdependency()`.
    pub fn output(&self) -> String {
        let mut out = String::new();
        for (i, d) in self.poss.iter().enumerate() {
            if i > 0 {
                out.push_str(" | ");
            }
            out.push_str(&d.name);
            if let Some(a) = &d.arch_qual {
                out.push(':');
                out.push_str(a);
            }
            if d.verrel != 0 {
                out.push_str(" (");
                // DPKG_RELATION_* bit values: EQ=1, LT=2, GT=4,
                // LE=LT|EQ=3, GE=GT|EQ=5.
                out.push_str(match d.verrel {
                    REL_EQ => "=",
                    3 => "<=",
                    REL_LT => "<<",
                    5 => ">=",
                    REL_GT => ">>",
                    _ => "?",
                });
                out.push(' ');
                if let Some(v) = &d.version {
                    out.push_str(&dpkg_version_string(v));
                }
                out.push(')');
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Conffiles / archives / arbitrary fields
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Conffile {
    pub name: String,
    pub hash: String,
    pub obsolete: bool,
    pub remove_on_upgrade: bool,
}

#[derive(Debug, Default, Clone)]
pub struct ArchiveSlot {
    pub filename: Option<String>,
    pub size: Option<String>,
    pub md5sum: Option<String>,
    pub msdosname: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ArbField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct RawField {
    pub file_name: String,
    pub canon: String,
    pub value: String,
    pub end_line: usize,
    pub fip: usize,
}

// fieldinfos table indices (parse.c order).
pub const FIP_PACKAGE: usize = 0;
pub const FIP_ESSENTIAL: usize = 1;
pub const FIP_PROTECTED: usize = 2;
pub const FIP_STATUS: usize = 3;
pub const FIP_PRIORITY: usize = 4;
pub const FIP_SECTION: usize = 5;
pub const FIP_INSTALLED_SIZE: usize = 6;
pub const FIP_ORIGIN: usize = 7;
pub const FIP_MAINTAINER: usize = 8;
pub const FIP_BUGS: usize = 9;
pub const FIP_ARCHITECTURE: usize = 10;
pub const FIP_MULTIARCH: usize = 11;
pub const FIP_SOURCE: usize = 12;
pub const FIP_VERSION: usize = 13;
pub const FIP_CONFIG_VERSION: usize = 14;
pub const FIP_REPLACES: usize = 15;
pub const FIP_PROVIDES: usize = 16;
pub const FIP_DEPENDS: usize = 17;
pub const FIP_PRE_DEPENDS: usize = 18;
pub const FIP_RECOMMENDS: usize = 19;
pub const FIP_SUGGESTS: usize = 20;
pub const FIP_BREAKS: usize = 21;
pub const FIP_CONFLICTS: usize = 22;
pub const FIP_ENHANCES: usize = 23;
pub const FIP_CONFFILES: usize = 24;
pub const FIP_FILENAME: usize = 25;
pub const FIP_SIZE: usize = 26;
pub const FIP_MD5SUM: usize = 27;
pub const FIP_MSDOS_FILENAME: usize = 28;
pub const FIP_DESCRIPTION: usize = 29;
pub const FIP_TRIG_PEND: usize = 30;
pub const FIP_TRIG_AW: usize = 31;
pub const FIP_OBS_RECOMMENDED: usize = 32;
pub const FIP_OBS_OPTIONAL: usize = 33;
pub const FIP_OBS_CLASS: usize = 34;
pub const FIP_OBS_REVISION: usize = 35;
pub const FIP_OBS_PKG_REVISION: usize = 36;
pub const FIP_OBS_PKG_UNDERSCORE: usize = 37;

/// Canonical fieldinfo names (parse.c capitalization).
pub const FIELDINFOS: &[&str] = &[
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

// ---------------------------------------------------------------------------
// Parsed package
// ---------------------------------------------------------------------------

/// The parsed binary control stanza (pkginfo + available pkgbin subset).
#[derive(Debug)]
pub struct ParsedPkg {
    /// Lowercased package name (`pkg->set->name`).
    pub name: Option<String>,
    pub section: Option<String>,
    /// PKG_PRIO_* value; PKG_PRIO_UNKNOWN when absent.
    pub priority: i32,
    pub otherpriority: Option<String>,
    // pkgbin charfields (stored only when non-empty).
    pub maintainer: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
    pub origin: Option<String>,
    pub bugs: Option<String>,
    pub installed_size: Option<String>,
    pub version: Option<DpkgVersion>,
    pub arch: ArchRef,
    /// PKG_MULTIARCH_* value.
    pub multiarch: i32,
    pub essential: bool,
    pub is_protected: bool,
    /// Dependency groups keyed by DepKind::slot.
    pub deps: [Vec<DepGroup>; 9],
    pub conffiles: Vec<Conffile>,
    pub arbs: Vec<ArbField>,
    /// Kept for API compatibility; archives are validated but the
    /// `pdb_ignore_archives` copy drops them before output.
    pub archives: Vec<ArchiveSlot>,
    /// Raw field list in file order.
    pub fields: Vec<RawField>,
}

impl ParsedPkg {
    /// `pkgbin_name_needs_arch(pnaw_nonambig)`: qualify `:arch` when
    /// Multi-Arch is `same`, or when the architecture is neither the
    /// native arch nor `all`.
    pub fn needs_arch_qual(&self) -> bool {
        if matches!(self.arch.ty, ArchType::None | ArchType::Empty) {
            return false;
        }
        if self.multiarch == PKG_MULTIARCH_SAME {
            return true;
        }
        !matches!(self.arch.ty, ArchType::Native | ArchType::All)
    }

    /// `pkgbin_name(pnaw_nonambig)`.
    pub fn qual_name(&self) -> String {
        let name = self.name.clone().unwrap_or_default();
        if self.needs_arch_qual() {
            format!("{name}:{}", self.arch.name)
        } else {
            name
        }
    }
}

impl Default for ParsedPkg {
    fn default() -> Self {
        Self {
            name: None,
            section: None,
            priority: PKG_PRIO_UNKNOWN,
            otherpriority: None,
            maintainer: None,
            description: None,
            source: None,
            origin: None,
            bugs: None,
            installed_size: None,
            version: None,
            arch: ArchRef::none(),
            multiarch: PKG_MULTIARCH_NO,
            essential: false,
            is_protected: false,
            deps: std::array::from_fn(|_| Vec::new()),
            conffiles: Vec::new(),
            arbs: Vec::new(),
            archives: Vec::new(),
            fields: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Parser state (struct parsedb_state + field_state)
// ---------------------------------------------------------------------------

pub struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
    lno: usize,
    filename: &'a str,
    pkg: ParsedPkg,
    /// fieldencountered flags for known fields.
    encountered: Vec<bool>,
    /// All collected warnings in emission order (across stanzas).
    warns: Vec<Warn>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, filename: &'a str) -> Self {
        Self {
            data: text.as_bytes(),
            pos: 0,
            end: text.len(),
            lno: 0,
            filename,
            pkg: ParsedPkg::default(),
            encountered: vec![false; FIELDINFOS.len()],
            warns: Vec::new(),
        }
    }

    #[inline]
    fn eof(&self) -> bool {
        self.pos >= self.end
    }
    #[inline]
    fn getc(&mut self) -> u8 {
        let c = self.data[self.pos];
        self.pos += 1;
        c
    }
    #[inline]
    fn ungetc(&mut self) {
        self.pos -= 1;
    }

    /// `pkgbin_name(pnaw_nonambig)` for diagnostics.
    fn qual_name(&self) -> String {
        self.pkg.qual_name()
    }

    /// `parse_error_msg` body + `ohshit`.
    fn perr(&self, body: &str) -> String {
        if self.pkg.name.is_some() {
            format!(
                "parsing file '{}' near line {} package '{}':\n {}",
                self.filename,
                self.lno,
                self.qual_name(),
                body
            )
        } else {
            format!(
                "parsing file '{}' near line {}:\n {}",
                self.filename, self.lno, body
            )
        }
    }

    /// `parse_warn` → collected warning. The C code prints immediately;
    /// we store (line, pkg-fragment, body) so callers can reproduce the
    /// exact `dpkg-deb: warning: parsing file ...` line later.
    fn pwarn(&mut self, body: String) {
        let frag = if self.pkg.name.is_some() {
            format!(" package '{}'", self.qual_name())
        } else {
            String::new()
        };
        self.warns.push((self.lno, frag, body));
    }

    // -- parse_stanza -----------------------------------------------------

    /// `parse_stanza()` — Ok(true) when a stanza was parsed.
    fn parse_stanza(&mut self) -> Result<bool, String> {
        let mut c: u8 = 0;

        // Skip adjacent new lines.
        while !self.eof() {
            c = self.getc();
            if c != b'\n' && c != MSDOS_EOF {
                break;
            }
            self.lno += 1;
        }
        if self.eof() {
            return Ok(false);
        }

        // Loop per field.
        loop {
            // Scan field name.
            let fieldstart = self.pos - 1;
            while !self.eof() && !c_isspace(c) && c != b':' && c != MSDOS_EOF {
                c = self.getc();
            }
            let fieldlen = self.pos - fieldstart - 1;
            if fieldlen == 0 {
                return Err(self.perr("empty field name"));
            }
            if self.data[fieldstart] == b'-' {
                let name = String::from_utf8_lossy(&self.data[fieldstart..fieldstart + fieldlen]);
                return Err(self.perr(&format!("field name '{name}' cannot start with hyphen")));
            }
            let fname = || {
                String::from_utf8_lossy(&self.data[fieldstart..fieldstart + fieldlen]).into_owned()
            };

            // Skip spaces before ':'.
            while !self.eof() && c != b'\n' && c_isspace(c) {
                c = self.getc();
            }

            // Validate ':'.
            if self.eof() {
                return Err(self.perr(&format!("end of file after field name '{}'", fname())));
            }
            if c == b'\n' {
                return Err(self.perr(&format!("newline in field name '{}'", fname())));
            }
            if c == MSDOS_EOF {
                return Err(self.perr(&format!(
                    "MSDOS end of file (^Z) in field name '{}'",
                    fname()
                )));
            }
            if c != b':' {
                return Err(self.perr(&format!(
                    "field name '{}' must be followed by colon",
                    fname()
                )));
            }

            // Skip space after ':' but before value and EOL.
            while !self.eof() {
                c = self.getc();
                if c == b'\n' || !c_isspace(c) {
                    break;
                }
            }
            if self.eof() {
                return Err(self.perr(&format!(
                    "end of file before value of field '{}' (missing final newline)",
                    fname()
                )));
            }
            if c == MSDOS_EOF {
                return Err(self.perr(&format!(
                    "MSDOS end of file (^Z) in value of field '{}' (missing newline?)",
                    fname()
                )));
            }

            let mut blank_line = false;

            // Scan field value.
            let valuestart = self.pos - 1;
            loop {
                if c == b'\n' || c == MSDOS_EOF {
                    if blank_line {
                        return Err(
                            self.perr(&format!("blank line in value of field '{}'", fname()))
                        );
                    }
                    self.lno += 1;
                    if self.eof() {
                        break;
                    }
                    c = self.getc();
                    // Found double EOL, or start of new field.
                    if self.eof() || c == b'\n' || !c_isspace(c) {
                        break;
                    }
                    self.ungetc();
                    blank_line = true;
                } else if blank_line && !c_isspace(c) {
                    blank_line = false;
                }

                if self.eof() {
                    return Err(self.perr(&format!(
                        "end of file during value of field '{}' (missing final newline)",
                        fname()
                    )));
                }
                c = self.getc();
            }
            let mut valuelen = self.pos - valuestart - 1;
            // Trim ending space on value.
            while valuelen > 0 && c_isspace(self.data[valuestart + valuelen - 1]) {
                valuelen -= 1;
            }
            let value = self.data[valuestart..valuestart + valuelen].to_vec();
            let name_bytes = self.data[fieldstart..fieldstart + fieldlen].to_vec();
            let end_line = self.lno + 1;

            self.parse_field(&name_bytes, &value, end_line)?;

            if self.eof() || c == b'\n' || c == MSDOS_EOF {
                break;
            }
        }

        if c == b'\n' {
            self.lno += 1;
        }
        Ok(true)
    }

    // -- pkg_parse_field --------------------------------------------------

    fn parse_field(&mut self, name: &[u8], value: &[u8], end_line: usize) -> Result<(), String> {
        // find_field_info over fieldinfos (length-bound case-insensitive).
        let mut fip_idx = None;
        for (i, fname) in FIELDINFOS.iter().enumerate() {
            if fname.len() == name.len() && ascii_case_eq(name, fname) {
                fip_idx = Some(i);
                break;
            }
        }
        let value_str = String::from_utf8_lossy(value).into_owned();
        if let Some(i) = fip_idx {
            if self.encountered[i] {
                return Err(self.perr(&format!("duplicate value for '{}' field", FIELDINFOS[i])));
            }
            self.encountered[i] = true;
            self.dispatch_known(i, &value_str, end_line)?;
            self.pkg.fields.push(RawField {
                file_name: String::from_utf8_lossy(name).into_owned(),
                canon: FIELDINFOS[i].to_string(),
                value: value_str,
                end_line,
                fip: i,
            });
        } else {
            // Arbitrary field.
            if name.len() < 2 {
                let n = String::from_utf8_lossy(name);
                return Err(self.perr(&format!("user-defined field name '{n}' too short")));
            }
            let aname = String::from_utf8_lossy(name).into_owned();
            for arb in &self.pkg.arbs {
                if arb.name.len() == name.len() && ascii_case_eq(name, arb.name.as_str()) {
                    return Err(
                        self.perr(&format!("duplicate value for user-defined field '{aname}'"))
                    );
                }
            }
            self.pkg.arbs.push(ArbField {
                name: aname.clone(),
                value: value_str.clone(),
            });
            self.pkg.fields.push(RawField {
                file_name: aname.clone(),
                canon: aname,
                value: value_str,
                end_line,
                fip: usize::MAX,
            });
        }
        Ok(())
    }

    // -- field validators (f_*) -------------------------------------------

    fn dispatch_known(&mut self, fip: usize, value: &str, lno: usize) -> Result<(), String> {
        let _ = lno;
        match fip {
            FIP_PACKAGE => self.f_name(value),
            FIP_ESSENTIAL | FIP_PROTECTED => {
                let canon = FIELDINFOS[fip];
                if value.is_empty() {
                    return Ok(());
                }
                match parse_nv(NvMode::Last, value.as_bytes(), BOOLEAN_INFOS) {
                    Ok((v, _)) => {
                        if fip == FIP_ESSENTIAL {
                            self.pkg.essential = v != 0;
                        } else {
                            self.pkg.is_protected = v != 0;
                        }
                        Ok(())
                    }
                    Err(e) => Err(self.perr(&format!("boolean (yes/no) '{canon}' field: {e}"))),
                }
            }
            FIP_STATUS | FIP_CONFIG_VERSION | FIP_TRIG_PEND | FIP_TRIG_AW => {
                Err(self.perr(&format!(
                    "value for '{}' field not allowed in this context",
                    FIELDINFOS[fip]
                )))
            }
            FIP_PRIORITY => self.f_priority(value, FIELDINFOS[fip]),
            FIP_OBS_CLASS => {
                self.pwarn(format!("obsolete '{}' field used", FIELDINFOS[fip]));
                self.f_priority(value, FIELDINFOS[fip])
            }
            FIP_SECTION => {
                if !value.is_empty() {
                    self.pkg.section = Some(value.to_string());
                }
                Ok(())
            }
            FIP_ARCHITECTURE => {
                let arch = arch_find(value);
                if arch.ty == ArchType::Illegal {
                    let reason = arch_name_is_illegal(value).unwrap_or_default();
                    self.pwarn(format!(
                        "'{}' is not a valid architecture name in '{}' field: {}",
                        value, FIELDINFOS[fip], reason
                    ));
                }
                self.pkg.arch = arch;
                Ok(())
            }
            FIP_MULTIARCH => {
                if value.is_empty() {
                    return Ok(());
                }
                match parse_nv(NvMode::Last, value.as_bytes(), MULTIARCH_INFOS) {
                    Ok((v, _)) => {
                        self.pkg.multiarch = v;
                        Ok(())
                    }
                    Err(e) => Err(self.perr(&format!(
                        "quadstate (foreign/allowed/same/no) '{}' field: {}",
                        FIELDINFOS[fip], e
                    ))),
                }
            }
            FIP_VERSION => match parseversion(value) {
                Ok(v) => {
                    self.pkg.version = Some(v);
                    Ok(())
                }
                Err(e) => {
                    // '%.250s' — first 250 bytes.
                    let vb = value.as_bytes();
                    let shown = String::from_utf8_lossy(&vb[..vb.len().min(250)]);
                    Err(self.perr(&format!(
                        "'{}' field value '{}': {}",
                        FIELDINFOS[fip], shown, e
                    )))
                }
            },
            FIP_OBS_REVISION | FIP_OBS_PKG_REVISION | FIP_OBS_PKG_UNDERSCORE => {
                self.pwarn(format!("obsolete '{}' field used", FIELDINFOS[fip]));
                self.f_obs_revision(value)
            }
            FIP_OBS_RECOMMENDED | FIP_OBS_OPTIONAL => {
                self.pwarn(format!("obsolete '{}' field used", FIELDINFOS[fip]));
                let kind = if fip == FIP_OBS_RECOMMENDED {
                    DepKind::Recommends
                } else {
                    DepKind::Suggests
                };
                self.f_dependency(value, kind)
            }
            _ => {
                if let Some(kind) = DepKind::from_fip(fip) {
                    self.f_dependency(value, kind)
                } else if fip == FIP_CONFFILES {
                    self.f_conffiles(value)
                } else if matches!(
                    fip,
                    FIP_FILENAME | FIP_SIZE | FIP_MD5SUM | FIP_MSDOS_FILENAME
                ) {
                    self.f_archives(fip, value)
                } else {
                    // f_charfield.
                    if !value.is_empty() {
                        let slot = match fip {
                            FIP_INSTALLED_SIZE => &mut self.pkg.installed_size,
                            FIP_ORIGIN => &mut self.pkg.origin,
                            FIP_MAINTAINER => &mut self.pkg.maintainer,
                            FIP_BUGS => &mut self.pkg.bugs,
                            FIP_SOURCE => &mut self.pkg.source,
                            FIP_DESCRIPTION => &mut self.pkg.description,
                            _ => unreachable!(),
                        };
                        *slot = Some(value.to_string());
                    }
                    Ok(())
                }
            }
        }
    }

    fn f_name(&mut self, value: &str) -> Result<(), String> {
        if let Some(e) = pkg_name_is_illegal(value.as_bytes()) {
            return Err(self.perr(&format!(
                "invalid package name in '{}' field: {}",
                FIELDINFOS[FIP_PACKAGE], e
            )));
        }
        // pkg_hash_find_set: ASCII-lowercase the whole name.
        self.pkg.name = Some(
            value
                .bytes()
                .map(|c| c_tolower(c) as char)
                .collect::<String>(),
        );
        Ok(())
    }

    fn f_priority(&mut self, value: &str, canon: &str) -> Result<(), String> {
        if value.is_empty() {
            return Ok(());
        }
        match parse_nv(NvMode::Fallback, value.as_bytes(), PRIORITY_INFOS) {
            Ok((v, _)) => {
                if v == -1 {
                    self.pkg.priority = PKG_PRIO_OTHER;
                    self.pkg.otherpriority = Some(value.to_string());
                } else {
                    self.pkg.priority = v;
                }
                Ok(())
            }
            Err(e) => Err(self.perr(&format!("word in '{canon}' field: {e}"))),
        }
    }

    fn f_obs_revision(&mut self, value: &str) -> Result<(), String> {
        if value.is_empty() {
            return Ok(());
        }
        if let Some(ver) = &mut self.pkg.version {
            if !ver.revision.is_empty() {
                let merged = format!("{}-{}", ver.version, ver.revision);
                ver.version = merged;
            }
            ver.revision = value.to_string();
        }
        // Version absent: C stores into the blank version struct which a
        // later Version field overwrites — the value is lost.
        Ok(())
    }

    // -- f_dependency -----------------------------------------------------

    fn f_dependency(&mut self, value: &str, kind: DepKind) -> Result<(), String> {
        if value.is_empty() {
            return Ok(());
        }
        let canon = kind.field_name();
        let b = value.as_bytes();
        let n = b.len();
        let mut p = 0usize;
        let mut groups: Vec<DepGroup> = Vec::new();

        // Outer loop: ','-separated dependency groups.
        loop {
            let mut poss: Vec<DepPoss> = Vec::new();
            // Inner loop: '|' alternatives.
            loop {
                // Package name characters.
                let start = p;
                while p < n
                    && !c_isspace(b[p])
                    && b[p] != b':'
                    && b[p] != b'('
                    && b[p] != b','
                    && b[p] != b'|'
                {
                    p += 1;
                }
                if p == start {
                    return Err(self.perr(&format!(
                        "'{canon}' field, missing package name, or garbage where package name expected"
                    )));
                }
                let depname = &b[start..p];
                if let Some(reason) = pkg_name_is_illegal(depname) {
                    let shown = trunc255(depname);
                    return Err(self.perr(&format!(
                        "'{canon}' field, invalid package name '{shown}': {reason}"
                    )));
                }
                let depname_s = String::from_utf8_lossy(depname).into_owned();
                // pkg_hash_find_set lowercases.
                let lname: String = depname_s.bytes().map(|c| c_tolower(c) as char).collect();

                // Architecture qualifier.
                let mut arch_qual: Option<String> = None;
                if p < n && b[p] == b':' {
                    p += 1;
                    let astart = p;
                    while p < n && !c_isspace(b[p]) && b[p] != b'(' && b[p] != b',' && b[p] != b'|'
                    {
                        p += 1;
                    }
                    if p == astart {
                        return Err(self.perr(&format!(
                            "'{canon}' field, missing architecture name, or garbage where architecture name expected"
                        )));
                    }
                    let aname = String::from_utf8_lossy(&b[astart..p]).into_owned();
                    let arch = arch_find(&aname);
                    if arch.ty == ArchType::Illegal {
                        let reason = arch_name_is_illegal(&aname).unwrap_or_default();
                        let shown: String = trunc255(depname);
                        let ashow = trunc255(aname.as_bytes());
                        return Err(self.perr(&format!(
                            "'{canon}' field, reference to '{shown}': invalid architecture name '{ashow}': {reason}"
                        )));
                    }
                    arch_qual = Some(aname);
                }

                // Skip whitespace after package name.
                while p < n && c_isspace(b[p]) {
                    p += 1;
                }

                // Versioned relation.
                let mut verrel: u8 = 0;
                let mut version: Option<DpkgVersion> = None;
                if p < n && b[p] == b'(' {
                    p += 1;
                    while p < n && c_isspace(b[p]) {
                        p += 1;
                    }
                    let c1 = if p < n { b[p] } else { 0 };
                    if c1 == b'<' || c1 == b'>' {
                        p += 1;
                        verrel = if c1 == b'<' { REL_LT } else { REL_GT };
                        let c2 = if p < n { b[p] } else { 0 };
                        if c2 == b'=' {
                            verrel |= REL_EQ;
                            p += 1;
                        } else if c2 == c1 && c2 != 0 {
                            // '<<' or '>>'.
                            p += 1;
                        } else if c2 == b'<' || c2 == b'>' {
                            let shown: String = trunc255(depname);
                            return Err(self.perr(&format!(
                                "'{canon}' field, reference to '{shown}':\n bad version relationship {}{}",
                                c1 as char, c2 as char
                            )));
                        } else {
                            self.pwarn(format!(
                                "'{canon}' field, reference to '{}':\n '{}' is obsolete, use '{}=' or '{}{}' instead",
                                trunc255(depname),
                                c1 as char,
                                c1 as char,
                                c1 as char,
                                c1 as char
                            ));
                            verrel |= REL_EQ;
                        }
                    } else if c1 == b'=' {
                        verrel = REL_EQ;
                        p += 1;
                    } else {
                        self.pwarn(format!(
                            "'{canon}' field, reference to '{}':\n implicit exact match on version number, suggest using '=' instead",
                            trunc255(depname)
                        ));
                        verrel = REL_EQ;
                    }

                    // Provides: only exact versions (1.22.6 parse_warn).
                    if verrel != REL_EQ && kind == DepKind::Provides {
                        self.pwarn(format!(
                            "only exact versions may be used for '{canon}' field"
                        ));
                    }

                    // Non-alphanumeric version-start warning.
                    let pc = if p < n { b[p] } else { 0 };
                    if pc != 0 && !c_isspace(pc) && !c_isalnum(pc) {
                        self.pwarn(format!(
                            "'{canon}' field, reference to '{}':\n version value starts with non-alphanumeric, suggest adding a space",
                            trunc255(depname)
                        ));
                    }
                    // Skip spaces between relation and version.
                    while p < n && c_isspace(b[p]) {
                        p += 1;
                    }

                    let vstart = p;
                    while p < n && b[p] != b')' && b[p] != b'(' {
                        if c_isspace(b[p]) {
                            break;
                        }
                        p += 1;
                    }
                    let vlen = p - vstart;
                    while p < n && c_isspace(b[p]) {
                        p += 1;
                    }
                    let shown: String = trunc255(depname);
                    if p >= n {
                        return Err(self.perr(&format!(
                            "'{canon}' field, reference to '{shown}': version unterminated"
                        )));
                    }
                    if b[p] != b')' {
                        return Err(self.perr(&format!(
                            "'{canon}' field, reference to '{shown}': version contains '{}' instead of ')'",
                            b[p] as char
                        )));
                    }
                    let vstr = String::from_utf8_lossy(&b[vstart..vstart + vlen]).into_owned();
                    match parseversion(&vstr) {
                        Ok(v) => version = Some(v),
                        Err(e) => {
                            return Err(self.perr(&format!(
                                "'{canon}' field, reference to '{shown}': version '{vstr}': {e}"
                            )))
                        }
                    }
                    p += 1; // consume ')'
                    while p < n && c_isspace(b[p]) {
                        p += 1;
                    }
                }

                // This deppossi is complete — link it (C links at creation;
                // equivalent since errors abort the whole parse).
                poss.push(DepPoss {
                    name: lname.clone(),
                    arch_qual: arch_qual.clone(),
                    verrel,
                    version: version.clone(),
                });

                // Alternative/group separators.
                if p >= n || b[p] == b',' {
                    break;
                }
                if b[p] != b'|' {
                    // syntax error uses the interned (lowercased) name.
                    return Err(self.perr(&format!(
                        "'{canon}' field, syntax error after reference to package '{lname}'"
                    )));
                }
                if kind.bans_alternatives() {
                    return Err(self.perr(&format!(
                        "alternatives ('|') not allowed in '{canon}' field"
                    )));
                }
                p += 1;
                while p < n && c_isspace(b[p]) {
                    p += 1;
                }
            }
            groups.push(DepGroup { poss });
            if p >= n {
                break;
            }
            p += 1; // consume ','
            while p < n && c_isspace(b[p]) {
                p += 1;
            }
        }

        self.pkg.deps[kind.slot()].extend(groups);
        Ok(())
    }

    // -- f_conffiles ------------------------------------------------------

    /// `conffvalue_lastword`: last space-separated word before `from`
    /// within the line `b[v0..endent)`. `v0` is the line-content start
    /// (the byte before it is the consumed ' '). Returns absolute
    /// (word_start, word_len, new_from) or the malformed error.
    fn conff_lastword(
        &self,
        b: &[u8],
        v0: usize,
        from: usize,
        endent: usize,
    ) -> Result<(usize, usize, usize), String> {
        if from <= v0 + 1 {
            return Err(self.conff_malformed(b, v0, endent));
        }
        // Scan back from `from - 1` for a space; may reach v0 - 1 (' ').
        let mut lastspc = from - 1;
        loop {
            if b[lastspc] == b' ' {
                break;
            }
            if lastspc == 0 {
                // Ran off the front — cannot happen in practice because
                // b[v0-1] is ' ', but guard anyway.
                return Err(self.conff_malformed(b, v0, endent));
            }
            lastspc -= 1;
        }
        if lastspc <= v0 + 1 || lastspc >= endent - 1 {
            return Err(self.conff_malformed(b, v0, endent));
        }
        Ok((lastspc + 1, from - (lastspc + 1), lastspc))
    }

    fn conff_malformed(&self, b: &[u8], v0: usize, endent: usize) -> String {
        let len = (endent - v0).min(250);
        let shown = String::from_utf8_lossy(&b[v0..v0 + len]);
        self.perr(&format!(
            "value for '{}' field has malformed line '{}'",
            "Conffiles", shown
        ))
    }

    /// `path_skip_slash_dotslash`: skip leading '/' and '/.' pairs.
    fn skip_slash_dotslash(b: &[u8], mut i: usize, end: usize) -> usize {
        while i < end {
            if b[i] == b'/' || (b[i] == b'.' && i + 1 < end && b[i + 1] == b'/') {
                i += 1;
            } else {
                break;
            }
        }
        i
    }

    /// `f_conffiles` (1.22.6 bool-flags variant).
    fn f_conffiles(&mut self, value: &str) -> Result<(), String> {
        let b = value.as_bytes();
        let len = b.len();
        let mut i = 0usize;
        while i < len {
            let c = b[i];
            i += 1;
            if c == b'\n' {
                continue;
            }
            if c != b' ' {
                return Err(self.perr(&format!(
                    "value for '{}' field has line starting with non-space '{}'",
                    "Conffiles", c as char
                )));
            }
            // endent: next '\n' or end of value.
            let mut endent = i;
            while endent < len && b[endent] != b'\n' {
                endent += 1;
            }
            let v0 = i; // line content start; b[v0-1] == ' '

            // Last word = hash candidate (or trailing flag).
            let (mut hstart, mut hlen, mut endfn) = self.conff_lastword(b, v0, endent, endent)?;
            let word_is =
                |st: usize, ln: usize, s: &str| ln == s.len() && &b[st..st + ln] == s.as_bytes();
            let remove_on_upgrade = word_is(hstart, hlen, "remove-on-upgrade");
            if remove_on_upgrade {
                let r = self.conff_lastword(b, v0, endfn, endent)?;
                hstart = r.0;
                hlen = r.1;
                endfn = r.2;
            }
            let obsolete = word_is(hstart, hlen, "obsolete");
            if obsolete {
                let r = self.conff_lastword(b, v0, endfn, endent)?;
                hstart = r.0;
                hlen = r.1;
                endfn = r.2;
            }

            // Name: skip slash/dot-slash then take up to endfn.
            let v2 = Self::skip_slash_dotslash(b, v0, endent);
            // namelen = endfn - v2 as a signed quantity (C pointer diff).
            if endfn <= v2 {
                return Err(self.perr(&format!(
                    "root or empty directory listed as a conffile in '{}' field",
                    "Conffiles"
                )));
            }
            let namelen = endfn - v2;
            let mut name = String::from("/");
            name.push_str(&String::from_utf8_lossy(&b[v2..v2 + namelen]));
            let hash = String::from_utf8_lossy(&b[hstart..hstart + hlen]).into_owned();
            self.pkg.conffiles.push(Conffile {
                name,
                hash,
                obsolete,
                remove_on_upgrade,
            });
            i = endent;
        }
        Ok(())
    }

    // -- f_archives -------------------------------------------------------

    /// `f_archives`: whitespace-separated words fill archive slots
    /// positionally; every archives field must have the same word count.
    fn f_archives(&mut self, fip: usize, value: &str) -> Result<(), String> {
        let canon = FIELDINFOS[fip];
        let b = value.as_bytes();
        if b.is_empty() {
            return Err(self.perr(&format!("empty archive details '{canon}' field")));
        }
        let allowextend = self.pkg.archives.is_empty();
        // C scans `while (*cpos)`: each iteration assigns one word —
        // delimited by the next whitespace — then skips whitespace. A
        // leading whitespace byte therefore yields an EMPTY first word;
        // later words are never empty.
        let mut words: Vec<&[u8]> = Vec::new();
        let mut i = 0usize;
        while i < b.len() {
            let s = i;
            while i < b.len() && !c_isspace(b[i]) {
                i += 1;
            }
            words.push(&b[s..i]);
            while i < b.len() && c_isspace(b[i]) {
                i += 1;
            }
        }
        let mut idx = 0usize;
        for w in words {
            if idx >= self.pkg.archives.len() {
                if !allowextend {
                    return Err(self.perr(&format!(
                        "too many values in archive details '{canon}' field (compared to others)"
                    )));
                }
                self.pkg.archives.push(ArchiveSlot::default());
            }
            let slot = &mut self.pkg.archives[idx];
            let ws = String::from_utf8_lossy(w).into_owned();
            match fip {
                FIP_FILENAME => slot.filename = Some(ws),
                FIP_SIZE => slot.size = Some(ws),
                FIP_MD5SUM => slot.md5sum = Some(ws),
                FIP_MSDOS_FILENAME => slot.msdosname = Some(ws),
                _ => unreachable!(),
            }
            idx += 1;
        }
        if idx < self.pkg.archives.len() {
            return Err(self.perr(&format!(
                "too few values in archive details '{canon}' field (compared to others)"
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// pkg_parse_verify (parse.c) — pdb_recordavailable path
// ---------------------------------------------------------------------------

fn verify(ps: &mut Parser) -> Result<(), String> {
    // parse_must_have_field(Package).
    match &ps.pkg.name {
        None => return Err(ps.perr("missing 'Package' field")),
        Some(n) if n.is_empty() => return Err(ps.perr("empty value for 'Package' field")),
        _ => {}
    }
    // recordavailable: ensure Description + Maintainer, must Version.
    for field in ["Description", "Maintainer"] {
        let v = match field {
            "Description" => &ps.pkg.description,
            _ => &ps.pkg.maintainer,
        };
        match v {
            None => ps.pwarn(format!("missing '{field}' field")),
            Some(s) if s.is_empty() => ps.pwarn(format!("empty value for '{field}' field")),
            _ => {}
        }
    }
    if ps.pkg.version.is_none() {
        return Err(ps.perr("missing 'Version' field"));
    }
    // Architecture warnings.
    match ps.pkg.arch.ty {
        ArchType::None => ps.pwarn("missing 'Architecture' field".into()),
        ArchType::Empty => ps.pwarn("empty value for 'Architecture' field".into()),
        _ => {}
    }
    if ps.pkg.arch.ty == ArchType::None {
        ps.pkg.arch = ArchRef {
            name: String::new(),
            ty: ArchType::Empty,
        };
    }
    // Multi-Arch: same requires a real architecture.
    if ps.pkg.multiarch == PKG_MULTIARCH_SAME {
        match ps.pkg.arch.ty {
            ArchType::Empty => {
                return Err(
                    ps.perr("package has 'Multi-Arch: same' field but is missing architecture")
                )
            }
            ArchType::All => {
                return Err(
                    ps.perr("package has 'Multi-Arch: same' field but is architecture 'all'")
                )
            }
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Entry point: parsedb(pdb_parse_binary | pdb_ignore_archives)
// ---------------------------------------------------------------------------

/// Parse a binary control file. On success returns the package and its
/// warnings (caller emits them). On fatal error the collected warnings
/// are flushed to stderr first — matching the C immediate-warning order —
/// and the formatted `ohshit` message is returned.
pub fn parse_binary(text: &str, filename: &str) -> Result<(ParsedPkg, Vec<Warn>), String> {
    let mut ps = Parser::new(text, filename);
    let mut done: Option<ParsedPkg> = None;

    loop {
        // Per-stanza reset (pkgset_blank + fieldencountered memset).
        ps.encountered.iter_mut().for_each(|e| *e = false);
        ps.pkg = ParsedPkg::default();

        match ps.parse_stanza() {
            Ok(false) => break,
            Ok(true) => {}
            Err(e) => {
                flush_warns(filename, &ps.warns);
                return Err(e);
            }
        }

        // `if (pdone && donep) parse_error("several package info entries…")`
        // — donep is always set for dpkg-deb. The second stanza's fields
        // were already validated by parse_stanza above, matching C.
        if done.is_some() {
            flush_warns(filename, &ps.warns);
            return Err(ps.perr("several package info entries found, only one allowed"));
        }

        if let Err(e) = verify(&mut ps) {
            flush_warns(filename, &ps.warns);
            return Err(e);
        }
        done = Some(std::mem::take(&mut ps.pkg));
        if ps.eof() {
            break;
        }
    }

    match done {
        Some(pkg) => {
            let warns = ps.warns.clone();
            Ok((pkg, warns))
        }
        None => {
            // `ohshit("no package information in '%.255s'")` — donep set.
            Err(format!("no package information in '{filename}'"))
        }
    }
}

fn flush_warns(filename: &str, warns: &[Warn]) {
    for (lno, frag, body) in warns {
        eprintln!("dpkg-deb: warning: parsing file '{filename}' near line {lno}{frag}:\n {body}");
    }
}

// ---------------------------------------------------------------------------
// Writers (dump.c w_* with fw_none / fw_printheader)
// ---------------------------------------------------------------------------

/// `wcall` for a fieldinfo index. `header` selects fw_printheader.
/// Returns the exact text the C writer would append to the varbuf.
pub fn wcall(pkg: &ParsedPkg, fip: usize, header: bool) -> String {
    let mut out = String::new();
    let name = FIELDINFOS[fip];
    let emit = |value: &str, out: &mut String| {
        if header {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push('\n');
        } else {
            out.push_str(value);
        }
    };
    match fip {
        FIP_PACKAGE => {
            if let Some(n) = &pkg.name {
                emit(n, &mut out);
            }
        }
        FIP_ESSENTIAL | FIP_PROTECTED => {
            let v = if fip == FIP_ESSENTIAL {
                pkg.essential
            } else {
                pkg.is_protected
            };
            if header && !v {
                return out;
            }
            emit(if v { "yes" } else { "no" }, &mut out);
        }
        FIP_PRIORITY => {
            if pkg.priority == PKG_PRIO_UNKNOWN {
                return out;
            }
            let v = if pkg.priority == PKG_PRIO_OTHER {
                pkg.otherpriority.clone().unwrap_or_default()
            } else if (0..5).contains(&pkg.priority) {
                PRIORITY_NAMES[pkg.priority as usize].to_string()
            } else {
                String::new()
            };
            emit(&v, &mut out);
        }
        FIP_SECTION => {
            if let Some(s) = &pkg.section {
                emit(s, &mut out);
            }
        }
        FIP_ARCHITECTURE => {
            if !matches!(pkg.arch.ty, ArchType::None | ArchType::Empty) {
                emit(&pkg.arch.name, &mut out);
            }
        }
        FIP_MULTIARCH => {
            if header && pkg.multiarch == PKG_MULTIARCH_NO {
                return out;
            }
            if (0..4).contains(&pkg.multiarch) {
                emit(MULTIARCH_NAMES[pkg.multiarch as usize], &mut out);
            }
        }
        FIP_VERSION => {
            if let Some(v) = &pkg.version {
                emit(&dpkg_version_string(v), &mut out);
            }
        }
        FIP_DEPENDS | FIP_PRE_DEPENDS | FIP_RECOMMENDS | FIP_SUGGESTS | FIP_BREAKS
        | FIP_CONFLICTS | FIP_ENHANCES | FIP_REPLACES | FIP_PROVIDES => {
            if let Some(kind) = DepKind::from_fip(fip) {
                let groups = &pkg.deps[kind.slot()];
                if groups.is_empty() {
                    return out;
                }
                if header {
                    out.push_str(name);
                    out.push_str(": ");
                }
                for (i, g) in groups.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&g.output());
                }
                if header {
                    out.push('\n');
                }
            }
        }
        // f_charfield writers.
        FIP_INSTALLED_SIZE | FIP_ORIGIN | FIP_MAINTAINER | FIP_BUGS | FIP_SOURCE
        | FIP_DESCRIPTION => {
            let v = match fip {
                FIP_INSTALLED_SIZE => &pkg.installed_size,
                FIP_ORIGIN => &pkg.origin,
                FIP_MAINTAINER => &pkg.maintainer,
                FIP_BUGS => &pkg.bugs,
                FIP_SOURCE => &pkg.source,
                _ => &pkg.description,
            };
            if let Some(s) = v {
                emit(s, &mut out);
            }
        }
        // w_null / status-file-only / archives / conffiles / triggers:
        // produce nothing for an available pkgbin.
        _ => {}
    }
    out
}

/// `find_field_info(fieldinfos, query)` — case-insensitive full match.
pub fn find_field_info(query: &str) -> Option<usize> {
    FIELDINFOS
        .iter()
        .position(|n| n.eq_ignore_ascii_case(query))
}

/// `find_arbfield_info` — case-insensitive match over arbitrary fields.
pub fn find_arbfield<'a>(pkg: &'a ParsedPkg, query: &str) -> Option<&'a ArbField> {
    pkg.arbs.iter().find(|a| a.name.eq_ignore_ascii_case(query))
}

// ---------------------------------------------------------------------------
// pkg_name_is_illegal (parsehelp.c)
// ---------------------------------------------------------------------------

/// `pkg_name_is_illegal()` — package-name legality. Returns the reason
/// string when illegal.
fn pkg_name_is_illegal(p: &[u8]) -> Option<String> {
    const ALSOALLOWED: &[u8] = b"-+._";
    if p.is_empty() {
        return Some("may not be empty string".into());
    }
    if !c_isalnum(p[0]) {
        return Some("must start with an alphanumeric character".into());
    }
    for &c in &p[1..] {
        if !c_isalnum(c) && !ALSOALLOWED.contains(&c) {
            return Some(format!(
                "character '{}' not allowed (only letters, digits and characters '{}')",
                c as char, "-+._"
            ));
        }
    }
    None
}
