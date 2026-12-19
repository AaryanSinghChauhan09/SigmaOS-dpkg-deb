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

## See Also
- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS)
