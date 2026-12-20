# 0035. Releases attach only versioned files

Date: 2026-12-20

## Status

Accepted. The user found the release's two `.dmg`s and two AppImages confusing and asked for one
of each; keeping the versioned names is mine, and they agreed.

## Context

Each release attached every package twice: `unamp_<version>-1_amd64.deb`, `UnAmp-<version>.dmg`
and `UnAmp-<version>-x86_64.AppImage`, plus unversioned copies (`unamp_amd64.deb`, `UnAmp.dmg`,
`UnAmp-x86_64.AppImage`) so `releases/latest/download/<name>` always served the newest
([ADR-0025](0025-release-from-a-tag-with-ci-packages.md), [ADR-0034](0034-release-an-appimage.md)).
The website's buttons used the versioned files, which `scripts/update-site-links.sh` moves on
each release; only the README's `wget` lines used the unversioned ones.

Keeping only the unversioned names was the other way: one file each, and fixed links. But a
downloaded file then doesn't say which version it is, and the website's links would still need
the release's tag in their path.

## Decision

A release attaches only the versioned files. The workflow, `scripts/appimage.sh` and
`packaging/macos/build-dmg.sh` no longer make unversioned copies. The README sends readers to the
website and the releases page instead of `releases/latest/download` links.

## Consequences

- The release lists one file per package, named with its version.
- There's no fixed URL for the newest package, so no one-line `wget` of "the latest": the website,
  updated by each release, is where the current links are.
- Releases before v0.2.1 keep their unversioned copies; v0.2.1's were deleted from it.
