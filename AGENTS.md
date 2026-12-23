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
- Binary control parsing is a faithful port of dpkg 1.22.6
  `lib/dpkg/parse.c`+`fields.c`+`parsehelp.c`+`dump.c` in `src/parsedb.rs`
  (`pdb_parse_binary | pdb_ignore_archives`): byte-level stanza scanner,
  `fieldinfos` validators, structured dependency/conffiles/archives,
  `pkg_parse_verify`, and `w_*` writers so `-f`/`-W` emit canonicalized
  values (e.g. `a (1.0)` → `a (= 1.0)`). Diagnostics use `pnaw_nonambig`
  package names and collect warnings for pre-error flushing.
- Differential-verified vs real dpkg-deb 1.22.6: 312/312 cases byte-identical
  across `-f`/`-W`/`-I`/`-c`/`-b` on 30 crafted control files (dep syntax,
  conffiles flags, archives slot counts, obsolete fields, arch qualifiers,
  multi-stanza, missing-newline and bad-version edge cases).
- `-c` listing replicates GNU tar `-tvf` column algorithm (running-max
  ugswidth/datewidth, per-field owner fallback, escape quoting).
- Depends on `sigmaos-dpkg` (`../SigmaOS-dpkg`) for `ar` archive parsing.

## Repository Skill

- Read `.agents/skills/sigmaos-dpkg-deb-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
