# AGENTS.md — SigmaOS-dpkg-deb

## Build & Test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; feature branches only for work needing tests.
- Tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.

## Component notes

- `dpkg-deb(1)`-compatible `.deb` archive tool. Commands: `-b/--build`,
  `-c/--contents`, `-I/--info [cfile...]`, `-f/--field`, `-W/--show`,
  `-e/--control`, `-x/--extract`, `-X/--vextract`,
  `-R/--raw-extract`, `--ctrl-tarfile`, `--fsys-tarfile`.
- Options: `-z#`/`-Z<gzip|xz|zstd|none>` compression, `--root-owner-group`,
  `--nocheck`, `--showformat`, `--deb-format`, `--threads-max`,
  `--[no-]uniform-compression`, `-v/-D`.
- Build semantics replicate dpkg-deb 1.22.x: `DEBIAN/` permission gate
  (0755–0775), control-field validation order, `./`-prefixed tar member
  names, GNU longlink entries, deferred-symlink ordering in data.tar,
  normalized modes in control.tar.
- `-I <cfile>` emulates dpkg-deb's tempdir extraction with a virtual
  filesystem (lexical `.`/`..`, symlink resolution, ELOOP/ENOTDIR/ENOENT
  diagnostics).
- `-c` listing replicates GNU tar `-tvf` column algorithm (running-max
  ugswidth/datewidth, per-field owner fallback, escape quoting).
- Depends on `sigmaos-dpkg` (`../SigmaOS-dpkg`) for `ar` archive parsing.

## Repository Skill

- Read `.agents/skills/sigmaos-dpkg-deb-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
