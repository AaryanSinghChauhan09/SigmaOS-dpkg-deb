# SigmaOS-dpkg-deb
SigmaOS component. License: GPL-3.0-or-later. Rolling release.

`dpkg-deb(1)`-compatible `.deb` archive tool: `-b/--build`, `-c/--contents`,
`-I/--info`, `-f/--field`, `-W/--show`, `-e/--control`, `-x/--extract`,
`-X/--vextract`, `-R/--raw-extract`, `--ctrl-tarfile`, `--fsys-tarfile`.

## Build
```sh
cargo build && cargo test
```
## Packaging

`scripts/build-deb.sh` builds the binary with cargo and packs it as
`sigmaos-dpkg-deb_<ver>_<arch>.deb` via `dpkg-deb` for the SigmaOS Debian
overlay (`SigmaOS-pkgs-deb`, suite `trixie-sigmaos`). The binary
installs as `sigmaos-dpkg-deb` in the crate bin name already, so it cannot collide with the Debian `dpkg-deb` package.
`tests/build-deb.sh` verifies the package. Flags:
`--debug`, `--output=DIR`, `--version=VER` (default `0.1.0-1` from
`Cargo.toml`).

## What's next

- Declared next milestone: fuzz-harden control parser; track upstream dpkg-deb semantic changes
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also
- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS)

## Depends on

- [SigmaOS-dpkg](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg) — `dpkg`-compatible Debian package manager core for SigmaOS — `.deb` ar
