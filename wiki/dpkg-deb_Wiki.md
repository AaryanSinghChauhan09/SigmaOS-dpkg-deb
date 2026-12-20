# SigmaOS-dpkg-deb Component Wiki

dpkg-deb(1)-compatible .deb archive tool (-b/-c/-I/-f/-W/-e/-x/-X/-R, tarfile ops, compression)

## Overview

SigmaOS-dpkg-deb is a SigmaOS component. **Language:** rust · **Tier:** 2 · **Stability:** beta

**Provides:** `dpkg-deb` `sigmaos-dpkg-deb`

**Depends on:** `sigmaos-dpkg`

**License:** GPL-3.0-or-later · **Maturity:** Implemented

**Test evidence:** cargo test; differential-tested vs dpkg-deb 1.22.6

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

Run the build/test/lint gates before committing:

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

See `AGENTS.md` and `COMPONENT.toml` for the full contract and agent rules.

## Roadmap

**Next milestone:** fuzz-harden control parser; track upstream dpkg-deb semantic changes

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation details are established from the component repository's source, CI, and release evidence.*
