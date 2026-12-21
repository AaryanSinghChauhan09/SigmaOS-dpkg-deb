# SigmaOS-dpkg-deb

dpkg-deb(1)-compatible .deb archive tool (-b/-c/-I/-f/-W/-e/-x/-X/-R, tarfile ops, compression)

## Overview

`SigmaOS-dpkg-deb` — dpkg-deb(1)-compatible .deb archive tool (-b/-c/-I/-f/-W/-e/-x/-X/-R, tarfile ops, compression). It follows the fleet-wide
engineering principles: single responsibility, fail-fast errors, secure
defaults, AAA-tested code, and SigmaOS identity only.

## Component Contract

See `COMPONENT.toml` for the machine-readable contract (`provides`,
`depends_on`, maturity). See `AGENTS.md` for agent/contributor rules.

## Verification

Differential-verified vs real dpkg-deb 1.22.6: 312/312 cases byte-identical across `-f`/`-W`/`-I`/`-c`/`-b` on 30 crafted control files (dep syntax, conffiles flags, archives slot counts, obsolete fields, arch…

## See Also

- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet connector and registry

## Debian-track readiness

Ships as a `sigmaos-*` `.deb` in the `trixie-sigmaos` apt overlay
(`scripts/build-deb.sh`, `deb-lintian` CI gate). Open release gates —
signed publish via `SigmaOS-pkgs-deb`, HTTPS hosting via
`SIGMAOS_DEB_REPO_URL`, installed-system `apt install` +
piuparts/autopkgtest verification — are tracked in `STATUS.md`
"Debian-track readiness". Fleet release checklist: SigmaOS-meta
`STATUS.md` "Debian-edition readiness".
