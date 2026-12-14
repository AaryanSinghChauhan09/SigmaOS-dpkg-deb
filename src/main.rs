// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-dpkg-deb — dpkg-deb(1)-compatible `.deb` archive tool.

#![forbid(unsafe_code)]

use sigmaos_dpkg_deb::{self as d, BuildOpts, Compression, DebToolError, ExtractOpts, Tarball};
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
    level: Option<u32>,
    root_owner_group: bool,
    nocheck: bool,
    verbose: bool,
    debug: bool,
}

fn parse_args(args: &[String]) -> Result<Cli, DebToolError> {
    let mut cli = Cli::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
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
            "--showformat" => {
                i += 1;
                cli.showformat = args.get(i).cloned();
            }
            s if s.starts_with("--showformat=") => {
                cli.showformat = Some(s["--showformat=".len()..].to_string());
            }
            "--deb-format" => {
                i += 1; // accepted; only 2.0 exists
                let _ = args.get(i);
            }
            s if s.starts_with("--deb-format=") => {}
            "--threads-max" => {
                i += 1;
                let _ = args.get(i);
            }
            s if s.starts_with("--threads-max=") => {}
            "--uniform-compression" => {}
            "--no-uniform-compression" => {}
            "-Z" => {
                i += 1;
                cli.compression = parse_compression(args.get(i).map(String::as_str).unwrap_or(""))?;
            }
            s if s.starts_with("-Z") => {
                cli.compression = parse_compression(&s[2..])?;
            }
            "-z" => {
                i += 1;
                cli.level = args.get(i).and_then(|v| v.parse().ok());
            }
            s if s.starts_with("-z") && s.len() > 2 => {
                cli.level = s[2..].parse().ok();
            }
            "-S" => {
                i += 1;
                let _ = args.get(i); // strategy accepted, ignored
            }
            s if s.starts_with("-S") => {}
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
                    "dpkg-deb: error: unknown option {s}{HELP_TRAILER}"
                )));
            }
            _ => cli.positionals.push(a.clone()),
        }
        i += 1;
    }
    Ok(cli)
}

fn parse_compression(s: &str) -> Result<Compression, DebToolError> {
    match s {
        "gzip" => Ok(Compression::Gzip),
        "xz" => Ok(Compression::Xz),
        "zstd" => Ok(Compression::Zstd),
        "none" => Ok(Compression::None),
        "" => Err(DebToolError::Usage(
            "dpkg-deb: error: compression type unspecified".into(),
        )),
        other => Err(DebToolError::Usage(format!(
            "dpkg-deb: error: invalid compression type '{other}'"
        ))),
    }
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
            // Default output: <dir-with-trailing-slashes-stripped>.deb
            // (literal concatenation — "." becomes "..deb").
            let out_path = if pos.len() > 1 {
                PathBuf::from(&pos[1])
            } else {
                let mut s = pos[0].clone();
                while s.len() > 1 && s.ends_with('/') {
                    s.pop();
                }
                PathBuf::from(format!("{s}.deb"))
            };
            let opts = BuildOpts {
                compression: cli.compression,
                level: cli.level,
                root_owner_group: cli.root_owner_group,
                nocheck: cli.nocheck,
            };
            let msg = d::build(&dir, &out_path, &opts)?;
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
            eprint!("{USAGE}");
            return Err(DebToolError::Usage(String::new()));
        }
        other => {
            return Err(DebToolError::Usage(format!(
                "dpkg-deb: error: unknown command '{other}'{HELP_TRAILER}"
            )));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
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
