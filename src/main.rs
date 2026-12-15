// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-dpkg-deb — dpkg-deb(1)-compatible `.deb` archive tool.

#![forbid(unsafe_code)]

use sigmaos_dpkg_deb::{
    self as d, BuildOpts, Compression, DebFormat, DebToolError, ExtractOpts, Tarball,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: dpkg-deb [<option>…] <command>

Commands:
  -b|--build <directory> [<deb>]   Build an archive.
  -c|--contents <deb>              List contents.
  -I|--info <deb> [<cfile>...]     Show info to stdout.
  -W|--show <deb>                  Show information on package(s)
  -f|--field <deb> [<cfield>...]   Show field(s) to stdout.
  -e|--control <deb> [<directory>] Extract control info.
  -x|--extract <deb> <directory>   Extract files.
  -X|--vextract <deb> <directory>  Extract & list files.
  -R|--raw-extract <deb> <directory>
                                   Extract control info and files.
  --ctrl-tarfile <deb>             Output control tarfile.
  --fsys-tarfile <deb>             Output filesystem tarfile.

  -?, --help                       Show this help message.
      --version                    Show the version.

<deb> is the filename of a Debian format archive.
<cfile> is the name of an administrative file component.
<cfield> is the name of a field in the main 'control' file.

Options:
  -v, --verbose                    Enable verbose output.
  -D, --debug                      Enable debugging output.
      --showformat=<format>        Use alternative format for --show.
      --deb-format=<format>        Select archive format.
                                     Allowed values: 0.939000, 2.0 (default).
      --nocheck                    Suppress control file check (build bad
                                     packages).
      --root-owner-group           Forces the owner and groups to root.
      --threads-max=<threads>      Use at most <threads> with compressor.
      --[no-]uniform-compression   Use the compression params on all members.
  -z#                              Set the compression level when building.
  -Z<type>                         Set the compression type used when building.
                                     Allowed types: gzip, xz, zstd, none.
  -S<strategy>                     Set the compression strategy when building.
                                     Allowed values: none; extreme (xz);
                                     filtered, huffman, rle, fixed (gzip).

Format syntax:
  A format is a string that will be output for each package. The format
  can include the standard escape sequences \\n (newline), \\r (carriage
  return) or \\\\ (plain backslash). Package information can be included
  by inserting variable references to package fields using the ${var[;width]}
  syntax. Fields will be right-aligned unless the width is negative in which
  case left alignment will be used.

Use ‘dpkg’ to install and remove packages from your system, or
'apt' or 'aptitude' for user-friendly package management. Packages
unpacked using 'dpkg-deb --extract' will be incorrectly installed !

sigmaos-dpkg-deb 0.1.0 — SigmaOS dpkg-deb compatible implementation.
";

const HELP_TRAILER: &str = "\n\nType dpkg-deb --help for help about manipulating *.deb files;\nType dpkg --help for help about installing and deinstalling packages.";

fn usage_err(msg: &str) -> DebToolError {
    DebToolError::Usage(format!("{msg}{HELP_TRAILER}"))
}

#[derive(Default)]
struct Cli {
    command: String,
    positionals: Vec<String>,
    showformat: Option<String>,
    compression: Compression,
    level: Option<i64>,
    deb_format: DebFormat,
    uniform_compression: bool,
    strategy: Option<String>,
    root_owner_group: bool,
    nocheck: bool,
    verbose: bool,
    debug: bool,
}

impl Cli {
    fn new() -> Self {
        Cli {
            uniform_compression: true,
            ..Cli::default()
        }
    }
}

fn parse_args(args: &[String]) -> Result<Cli, DebToolError> {
    let mut cli = Cli::new();
    // Environment defaults are applied before option parsing; CLI flags
    // override them (dpkg-deb main.c order).
    if let Ok(v) = std::env::var("DPKG_DEB_COMPRESSOR_TYPE") {
        if !v.is_empty() {
            match compress_type_msg(&v) {
                Ok(c) => cli.compression = c,
                // badusage with a NULL cmdinfo prints "(null)".
                Err(m) => return Err(DebToolError::Raw(format!("dpkg-deb: error: {m}\n\n(null)"))),
            }
        }
    }
    if let Ok(v) = std::env::var("DPKG_DEB_COMPRESSOR_LEVEL") {
        if !v.is_empty() {
            // parse_compress_level(): strtol, invalid → 0.
            cli.level = Some(v.trim().parse::<i64>().unwrap_or(0));
        }
    }
    let mut i = 0;
    // dpkg_options_parse stops option processing at the first non-option
    // argument; everything after it is an operand.
    let mut operands_done = false;
    while i < args.len() {
        let a = &args[i];
        if operands_done {
            cli.positionals.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "-h" | "--help" | "-?" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--version" => {
                println!("sigmaos-dpkg-deb 0.1.0");
                std::process::exit(0);
            }
            "-v" | "--verbose" => cli.verbose = true,
            "-D" | "--debug" => cli.debug = true,
            "--nocheck" => cli.nocheck = true,
            "--root-owner-group" => cli.root_owner_group = true,
            "--uniform-compression" => cli.uniform_compression = true,
            "--no-uniform-compression" => cli.uniform_compression = false,
            "--showformat" => {
                i += 1;
                match args.get(i) {
                    Some(v) => cli.showformat = Some(v.clone()),
                    None => return Err(usage_err("--showformat option takes a value")),
                }
            }
            s if s.starts_with("--showformat=") => {
                cli.showformat = Some(s["--showformat=".len()..].to_string());
            }
            "--deb-format" => {
                i += 1;
                match args.get(i) {
                    Some(v) => set_deb_format(&mut cli, v)?,
                    None => return Err(usage_err("--deb-format option takes a value")),
                }
            }
            s if s.starts_with("--deb-format=") => {
                set_deb_format(&mut cli, &s["--deb-format=".len()..])?;
            }
            "--threads-max" => {
                i += 1;
                match args.get(i) {
                    Some(v) => set_threads_max(v)?,
                    None => return Err(usage_err("--threads-max option takes a value")),
                }
            }
            s if s.starts_with("--threads-max=") => {
                set_threads_max(&s["--threads-max=".len()..])?;
            }
            "-Z" => {
                i += 1;
                match args.get(i) {
                    Some(v) => cli.compression = parse_compress_type(v)?,
                    None => return Err(usage_err("-Z option takes a value")),
                }
            }
            s if s.starts_with("-Z") => {
                cli.compression = parse_compress_type(&s[2..])?;
            }
            "-z" => {
                i += 1;
                match args.get(i) {
                    Some(v) => cli.level = Some(parse_compress_level_arg("-z", v)?),
                    None => return Err(usage_err("-z option takes a value")),
                }
            }
            s if s.starts_with("-z") && s.len() > 2 => {
                cli.level = Some(parse_compress_level_arg("-z", &s[2..])?);
            }
            "-S" => {
                i += 1;
                match args.get(i) {
                    Some(v) => cli.strategy = Some(parse_strategy(v)?),
                    None => return Err(usage_err("-S option takes a value")),
                }
            }
            s if s.starts_with("-S") && s.len() > 2 => {
                cli.strategy = Some(parse_strategy(&s[2..])?);
            }
            "-b" | "--build" | "-c" | "--contents" | "-I" | "--info" | "-W" | "--show" | "-f"
            | "--field" | "-e" | "--control" | "-x" | "--extract" | "-X" | "--vextract" | "-R"
            | "--raw-extract" | "--ctrl-tarfile" | "--fsys-tarfile" => {
                if cli.command.is_empty() {
                    cli.command = a.clone();
                } else {
                    cli.positionals.push(a.clone());
                }
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(DebToolError::Usage(format!(
                    "unknown option {s}{HELP_TRAILER}"
                )));
            }
            _ => {
                cli.positionals.push(a.clone());
                operands_done = true;
            }
        }
        i += 1;
    }
    validate_build_opts(&cli)?;
    Ok(cli)
}

/// `parse_compress_type` core: returns the bare badusage message.
fn compress_type_msg(s: &str) -> Result<Compression, String> {
    match s {
        "gzip" => Ok(Compression::Gzip),
        "xz" => Ok(Compression::Xz),
        "zstd" => Ok(Compression::Zstd),
        "none" => Ok(Compression::None),
        "lzma" => Err("obsolete compression type 'lzma'; use xz instead".into()),
        "bzip2" => Err("obsolete compression type 'bzip2'; use xz or gzip instead".into()),
        other => Err(format!("unknown compression type '{other}'!")),
    }
}

/// `set_compress_type`: badusage errors carry the help trailer.
fn parse_compress_type(s: &str) -> Result<Compression, DebToolError> {
    compress_type_msg(s).map_err(|m| usage_err(&m))
}

/// `set_deb_format`: badusage on parse errors and unknown versions.
fn set_deb_format(cli: &mut Cli, value: &str) -> Result<(), DebToolError> {
    match DebFormat::parse(value) {
        Ok(Some(f)) => {
            cli.deb_format = f;
            Ok(())
        }
        Ok(None) => Err(usage_err(&format!("unknown deb format version: {value}"))),
        Err(e) => Err(usage_err(&format!("invalid deb format version: {e}"))),
    }
}

/// `--threads-max`: integer argument (value stored but unused — our
/// compressors are single-threaded).
fn set_threads_max(value: &str) -> Result<(), DebToolError> {
    if value.parse::<i64>().is_err() {
        return Err(usage_err(&format!(
            "invalid integer for --threads-max: '{value}'"
        )));
    }
    Ok(())
}

/// `-z` argument: digits only (`dpkg_options_parse_arg_int` rejects signs).
fn parse_compress_level_arg(opt: &str, v: &str) -> Result<i64, DebToolError> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(usage_err(&format!("invalid integer for {opt}: '{v}'")));
    }
    v.parse::<i64>()
        .map_err(|_| usage_err(&format!("invalid integer for {opt}: '{v}'")))
}

/// `compressor_get_strategy` global names.
fn parse_strategy(v: &str) -> Result<String, DebToolError> {
    match v {
        "none" | "extreme" | "filtered" | "huffman" | "rle" | "fixed" => Ok(v.to_string()),
        other => Err(usage_err(&format!(
            "unknown compression strategy '{other}'!"
        ))),
    }
}

/// Post-parse `compressor_check_params` + format validation, mirroring
/// dpkg-deb main() — runs for every command.
fn validate_build_opts(cli: &Cli) -> Result<(), DebToolError> {
    if !cli.uniform_compression && cli.deb_format == DebFormat::V0939 {
        return Err(usage_err(
            "unsupported deb format '0.939000' with non-uniform compression",
        ));
    }
    // compressor_check_params: level range per codec.
    if let Some(l) = cli.level {
        let ok = match cli.compression {
            Compression::Gzip | Compression::Xz => (-1..=9).contains(&l),
            Compression::Zstd => (0..=22).contains(&l),
            Compression::None => true,
        };
        if !ok {
            return Err(usage_err(&format!(
                "invalid compressor parameters: invalid compression level {l}"
            )));
        }
    }
    // Strategy must be supported by the selected compressor.
    if let Some(st) = &cli.strategy {
        if st != "none" {
            let ok = match cli.compression {
                Compression::Gzip => {
                    matches!(st.as_str(), "filtered" | "huffman" | "rle" | "fixed")
                }
                Compression::Xz => st == "extreme",
                _ => false,
            };
            if !ok {
                return Err(usage_err(
                    "invalid compressor parameters: unknown compression strategy",
                ));
            }
        }
    }
    Ok(())
}

fn load(path: &str) -> Result<sigmaos_dpkg::DebArchive, DebToolError> {
    d::load_deb(Path::new(path))
}

fn run(cli: &Cli) -> Result<(), DebToolError> {
    let pos = &cli.positionals;
    match cli.command.as_str() {
        "-b" | "--build" => {
            if pos.is_empty() {
                return Err(usage_err("--build needs a <directory> argument"));
            }
            if pos.len() > 2 {
                return Err(usage_err("--build takes at most two arguments"));
            }
            let dir = PathBuf::from(&pos[0]);
            let dest = pos.get(1).map(PathBuf::from);
            let opts = BuildOpts {
                compression: cli.compression,
                level: cli.level.and_then(|l| u32::try_from(l).ok()),
                deb_format: cli.deb_format,
                uniform_compression: cli.uniform_compression,
                root_owner_group: cli.root_owner_group,
                nocheck: cli.nocheck,
            };
            let (_out, msg) = d::build(&dir, dest.as_deref(), &opts)?;
            println!("{msg}");
        }
        "-c" | "--contents" => {
            if pos.len() != 1 {
                return Err(usage_err("--contents takes exactly one argument"));
            }
            let deb = load(&pos[0])?;
            print!("{}", d::contents(Path::new(&pos[0]), &deb)?);
        }
        "-I" | "--info" => {
            if pos.is_empty() {
                return Err(usage_err("--info needs a .deb filename argument"));
            }
            let deb = load(&pos[0])?;
            let (out, failed) = d::info(Path::new(&pos[0]), &deb, &pos[1..])?;
            print!("{out}");
            if failed {
                return Err(DebToolError::Usage(String::new()));
            }
        }
        "-f" | "--field" => {
            if pos.is_empty() {
                return Err(usage_err("--field needs a .deb filename argument"));
            }
            let deb = load(&pos[0])?;
            print!("{}", d::field(&deb, &pos[1..])?);
        }
        "-W" | "--show" => {
            if pos.is_empty() {
                return Err(usage_err("--show needs a .deb filename argument"));
            }
            let deb = load(&pos[0])?;
            print!("{}", d::show(&deb, cli.showformat.as_deref())?);
        }
        "-e" | "--control" => {
            if pos.is_empty() {
                return Err(usage_err("--control needs a .deb filename argument"));
            }
            if pos.len() > 2 {
                return Err(usage_err(
                    "--control takes at most two arguments (.deb and directory)",
                ));
            }
            let deb = load(&pos[0])?;
            let dir = pos
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            d::extract_control(&deb, &dir, &ExtractOpts::default())?;
        }
        "-x" | "--extract" => {
            if pos.is_empty() {
                return Err(usage_err(
                    "--extract needs .deb filename and directory arguments",
                ));
            }
            if pos.len() == 1 {
                return Err(usage_err(
                    "--extract needs a target directory.\nPerhaps you should be using dpkg --install ?",
                ));
            }
            if pos.len() > 2 {
                return Err(usage_err(
                    "--extract takes at most two arguments (.deb and directory)",
                ));
            }
            let deb = load(&pos[0])?;
            d::extract_data(
                &deb,
                Path::new(&pos[1]),
                &ExtractOpts {
                    set_perms: true,
                    verbose: false,
                },
            )?;
        }
        "-X" | "--vextract" => {
            if pos.is_empty() {
                return Err(usage_err(
                    "--vextract needs .deb filename and directory arguments",
                ));
            }
            if pos.len() == 1 {
                return Err(usage_err(
                    "--vextract needs a target directory.\nPerhaps you should be using dpkg --install ?",
                ));
            }
            if pos.len() > 2 {
                return Err(usage_err(
                    "--vextract takes at most two arguments (.deb and directory)",
                ));
            }
            let deb = load(&pos[0])?;
            let names = d::vextract(&deb, Path::new(&pos[1]))?;
            let mut out = std::io::stdout().lock();
            for n in names {
                writeln!(out, "{n}")?;
            }
        }
        "-R" | "--raw-extract" => {
            if pos.is_empty() {
                return Err(usage_err(
                    "--raw-extract needs .deb filename and directory arguments",
                ));
            }
            if pos.len() == 1 {
                return Err(usage_err(
                    "--raw-extract needs a target directory.\nPerhaps you should be using dpkg --install ?",
                ));
            }
            if pos.len() > 2 {
                return Err(usage_err(
                    "--raw-extract takes at most two arguments (.deb and directory)",
                ));
            }
            let deb = load(&pos[0])?;
            d::raw_extract(&deb, Path::new(&pos[1]))?;
        }
        "--ctrl-tarfile" => {
            if pos.is_empty() {
                return Err(usage_err("--ctrl-tarfile needs a .deb filename argument"));
            }
            if pos.len() > 1 {
                return Err(usage_err(
                    "--ctrl-tarfile takes only one argument (.deb filename)",
                ));
            }
            let deb = load(&pos[0])?;
            let bytes = d::tarfile_bytes(&deb, Tarball::Control)?;
            std::io::stdout().write_all(&bytes)?;
        }
        "--fsys-tarfile" => {
            if pos.is_empty() {
                return Err(usage_err("--fsys-tarfile needs a .deb filename argument"));
            }
            if pos.len() > 1 {
                return Err(usage_err(
                    "--fsys-tarfile takes only one argument (.deb filename)",
                ));
            }
            let deb = load(&pos[0])?;
            let bytes = d::tarfile_bytes(&deb, Tarball::Data)?;
            std::io::stdout().write_all(&bytes)?;
        }
        "" => {
            return Err(usage_err("need an action option"));
        }
        // Unreachable: cli.command is only set from known command tokens.
        _ => {
            return Err(usage_err("need an action option"));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            match &e {
                DebToolError::Raw(m) => eprintln!("{m}"),
                DebToolError::Usage(m) if m.is_empty() => {}
                _ => eprintln!("dpkg-deb: error: {e}"),
            }
            return ExitCode::from(2);
        }
    };
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            match &e {
                DebToolError::Raw(m) => eprintln!("{m}"),
                DebToolError::Usage(m) if m.is_empty() => {}
                _ => eprintln!("dpkg-deb: error: {e}"),
            }
            ExitCode::from(2)
        }
    }
}
