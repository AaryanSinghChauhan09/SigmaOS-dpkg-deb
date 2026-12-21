# SigmaOS-dpkg-deb — Status, Connections & AI Agent Rules

> **Last Inspected:** 2026-12-17 · **License:** `GPL-3.0-or-later` · **Maturity:** `Implemented`

## 1. Current Working Status

- **Description:** dpkg-deb(1)-compatible .deb archive tool (-b/-c/-I/-f/-W/-e/-x/-X/-R, tarfile ops, compression)
- **Category / Domain:** `system` (Package Management & Distro Parity)
- **Primary Language:** `Rust` · **Source Files:** 2 (3763 non-empty LOC) · **Dedicated Test Files:** 1
- **Rust Safety Guard (`#![forbid(unsafe_code)]`):** Yes

## 2. Connections

- **Provides:** `dpkg-deb`, `sigmaos-dpkg-deb`
- **Depends On:** `sigmaos-dpkg`

## 3. AI Agent Rules & Competitor Parity

- Read `.agents/skills/sigmaos-dpkg-deb-maintenance/SKILL.md` before making changes.
- **Comparable Open-Source OS Benchmarks:** Arch pacman/libalpm + AUR, Debian dpkg/apt/deb822, NixOS declarative manifests, Fedora dnf, openSUSE zypper, FreeBSD pkg.
- Follow SigmaOS engineering standards: no stubs, SigmaOS identity only, single `main` branch, zero hardcoded secrets, AAA + FIRST tests.

## Debian-track readiness (agent guide)

This component ships as a `sigmaos-*` `.deb` in the `trixie-sigmaos` apt
overlay: `scripts/build-deb.sh` builds it, `tests/build-deb.sh` verifies
control fields/payload, and the `deb-lintian` CI job gates on lintian
errors. Open release gates before it is "ready to use" on installed
systems:

1. **Signed publish** — the `.deb` must be ingested into the
   `trixie-sigmaos` reprepro suite by `SigmaOS-pkgs-deb`
   (`publish-deb.sh`) with a maintainer-held GPG signing key
   (`SIGMAOS_DEB_SIGN_KEY` from CI secrets, never committed).
2. **Repo hosting** — the suite must be served over HTTPS and referenced
   via `SIGMAOS_DEB_REPO_URL` when building the Debian live image.
3. **Installed-system verification** — `apt install sigmaos-*` on a
   clean trixie system; `piuparts` install/upgrade and `autopkgtest`
   smoke (`--help`, exit codes) are still TODO in CI.
4. **Parity upkeep** — keep differential tests vs the reference tool
   current as Debian point releases land; bump `COMPONENT.toml`
   `next_milestone` when a gate flips.


<!-- sigmaos-whats-next:begin -->

## What's next

- **Declared maturity:** `Implemented`
- **Next milestone:** fuzz-harden control parser; track upstream dpkg-deb semantic changes
- **Test evidence:** cargo test; differential-tested vs dpkg-deb 1.22.6
- Declared next milestone: fuzz-harden control parser; track upstream dpkg-deb semantic changes
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

<!-- sigmaos-whats-next:end -->
