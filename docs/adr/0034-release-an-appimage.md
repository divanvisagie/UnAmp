# 0034. Each release ships an AppImage beside the .deb and .dmg

Date: 2026-12-20

## Status

Accepted; the unversioned copy superseded by [ADR-0035](0035-releases-attach-only-versioned-files.md).
The user asked for releases to include an AppImage as they do the `.dmg`, built the way
Programmer builds one.

## Context

A release ships a `.deb` for Ubuntu and Debian and a `.dmg` for macOS, built by the release
workflow from the tag ([ADR-0025](0025-release-from-a-tag-with-ci-packages.md)). Linux users on
other distributions had only crates.io, which needs a Rust toolchain and ALSA and GLib headers.

`make appimage` already builds one, from `scripts/appimage.sh`, copied from Programmer's: the
release binary, the launcher and the icon in an AppDir, packed by appimagetool, fetched once if
it isn't on the PATH. Nothing else is bundled: the binary links the system's libc, ALSA and
GLib/GIO, which every desktop the `.deb` targets has, and egui opens Wayland, X11 and GL itself.

## Decision

The release workflow builds the AppImage with `make appimage` on `ubuntu-22.04`, as the `.deb` is,
so the glibc it needs stays as old as the `.deb`'s. It is attached to the release as
`UnAmp-<version>-x86_64.AppImage` and as `UnAmp-x86_64.AppImage`, the unversioned name for
`releases/latest/download`. The website has a download button for it under Linux, and
`scripts/update-site-links.sh` points it at each new release with the others.

## Consequences

- One file runs on most x86-64 Linux distributions, without installing anything or root.
- An AppImage doesn't update itself or add UnAmp to the desktop's menus; the `.deb` stays the way
  to install it properly.
- ALSA and GLib come from the system, so a distribution without them can't run it. Bundling them
  (linuxdeploy) is the next step if someone hits that.
- appimagetool comes from its `continuous` release, not a pinned version, so a change there can
  break a release build. Pin it if that happens.
- A release waits for a third job before it is published.
