# UnAmp

<img src="packaging/linux/unamp.svg" alt="UnAmp logo" width="140" />

It really whips the llama's ass — on Unix. (UnAmp, as in Unix.)

**Website:** [unamp.divanv.com](https://unamp.divanv.com)

Native Rust/egui music player. Point it at a folder, a mounted drive or a network share and play
what's there: album art, a scrolling title, a big time display, a proper bar spectrum analyzer and
a 10-band equalizer. Like the original, it comes in separate windows — Player, Equalizer,
Playlist and Media Library — that you can open, close and arrange.

## Screenshot

![UnAmp playing a track, with the Player, Equalizer and Playlist down the left and the Media Library and Waveform on the right](docs/screenshot.png)

The library in the picture is fake: `make screenshot` builds a temporary folder of synthesised
songs, runs UnAmp against it, and saves the result to `docs/screenshot.png`, so it can be
regenerated after any UI change without showing anyone's real music or drives
([ADR-0021](docs/adr/0021-screenshot-mode.md)).

## Status

New (v0.1). Built and used on Linux ([ADR-0001](docs/adr/0001-linux-only-egui-native-app.md)); each
release also ships an AppImage and an unsigned macOS `.dmg`, built automatically
([ADR-0025](docs/adr/0025-release-from-a-tag-with-ci-packages.md), [ADR-0034](docs/adr/0034-release-an-appimage.md)).

## What It Does Today

- Floating Player / Equalizer / Playlist / Media Library windows; toggle them from the Windows
  menu or the player's EQ / PL / ML buttons. Layout is remembered; Windows → Reset layout restores it
  ([ADR-0006](docs/adr/0006-floating-egui-windows.md))
- Windows are tiled to fill the app by default, with a draggable split; turn off Windows → Tile
  windows to float them, and Windows → Snap to grid lines floating windows up on a grid and
  against each other's edges when you move or resize them
  ([ADR-0022](docs/adr/0022-snap-to-grid-and-tiling.md))
- Skins: stock egui by default, or pick **Steam Classic** (the old olive-green Steam client) or
  **Photograph** (the dark greys and Ubuntu orange of Photograph) from
  the Skins menu; write your own in TOML ([ADR-0008](docs/adr/0008-toml-skins.md)), or drop in a
  classic Winamp `.wsz` and get its windows drawn from its own bitmaps
  ([ADR-0010](docs/adr/0010-classic-wsz-renderer.md))
- Waveform window (Windows → Waveform, off by default): the whole track as a DAW shows it,
  with per-channel peak and RMS lanes, the played part highlighted, a playhead, and click or drag to
  seek. It fills in left to right as the track is read
  ([ADR-0017](docs/adr/0017-daw-style-waveform.md))
- 10-band graphic equalizer (60 Hz – 16 kHz) with preamp, presets and a live response curve;
  double-click a slider to zero it ([ADR-0007](docs/adr/0007-biquad-equalizer-in-source-chain.md))
- Save your own EQ profiles, then rename or delete them from the presets menu
  ([ADR-0026](docs/adr/0026-eq-profiles-in-eq-toml.md))
- Search (**Ctrl+F**): finds tracks and folders anywhere under the current location by matching
  every word against their paths, streaming results as it goes, no scan or database needed
  ([ADR-0015](docs/adr/0015-search-by-walking.md))
- Media Library: a collapsible folder tree that loads as you expand it, so slow shares never
  freeze the window ([ADR-0014](docs/adr/0014-lazy-folder-tree.md)); the sidebar lists mounted drives, ZFS pools and network shares (NFS/SMB/sshfs/GVfs), and browses and mounts SMB shares on the network through GVfs, asking for a password when a server wants one (`smb://` URIs work in the path bar)
- Plays MP3, FLAC, Ogg Vorbis, WAV, AAC/ALAC (`.m4a`), AIFF, CAF and MKA via symphonia
- Reads tags (title, artist, album, track number, duration, bitrate) for the folder you're viewing
- Album art from embedded covers, or `cover`/`folder`/`front`/`album` images beside the tracks.
  Double-click it for a window with the cover and everything the file's tags say, or right-click
  any song and choose **Show info**
- The queue is what plays: double-click a track in the library to play its folder from there, or
  right-click for **Play next** or **Add to queue**. Tracks to play next show as `[1]`, `[2]`, and
  Previous walks back through what you heard
- The playlist is what you're putting together, on its own tab of the Playlist window, so playing
  other things never changes it. Drag tracks or whole albums in from the library, or right-click to
  add them, and drag rows to reorder. It asks before adding a song that's already there. Playing it fills the queue
  ([ADR-0036](docs/adr/0036-queue-plays-playlist-is-edited.md))
- Media controls (MPRIS): shows up in GNOME's notification-panel mini player with art and
  controls, and works with media keys, headset buttons and `playerctl`. Optional: without a
  D-Bus session it's simply off ([ADR-0016](docs/adr/0016-mpris-media-controls.md))
- Saved playlists, listed in the Media Library's sidebar: click one to open it, double-click to play
  it, right-click to rename or delete it. Right-click a folder and choose **Use as library** to keep
  its playlists inside it, so every computer that mounts the share has them. Tracks that have moved
  or been renamed are found again by path, then by tags
  ([ADR-0027](docs/adr/0027-saved-playlists-in-toml-with-library-roots.md))
- The playlist and queue are saved as you go and restored on startup
- Shuffle, repeat (off / all / one), seek, volume
- Spectrum analyzer with falling peak caps; elapsed/remaining time (click the time to toggle)
- Network-safe: files are opened, probed and tag-read on worker threads, never on the UI thread
  ([ADR-0004](docs/adr/0004-file-io-off-ui-thread.md))

Not yet: Opus, recursive folder play, resume-at-position, custom EQ presets.

## Keyboard

The classic bottom row, with nothing focused:

| Key | Action |
|-----|--------|
| `Z` | Previous (restarts the track if more than 3 s in) |
| `X` | Play |
| `C` / `Space` | Pause / resume |
| `V` | Stop |
| `B` | Next |
| `←` / `→` | Seek 5 s |
| `M` | Mute / unmute (or click the speaker) |
| `Ctrl+F` | Search the Media Library |
| `Ctrl+S` | Save the playlist |

## Skins

UnAmp starts with egui's stock look; pick another from the **Skins** menu.

- **TOML skins** recolour everything. Steam Classic, Dark Orange, Everforest Dark and others come built
  in from [Patina](https://github.com/Sector-F-Labs/patina), the frame and skin format UnAmp shares
  with Photograph and other apps. Write your own in `~/.config/unamp/skins/`, or use **Skins → Copy built-in skins to folder** for an
  annotated one to edit.
- **Classic Winamp skins**: drop a `.wsz` in the same folder and reload. The Player, Equalizer
  and Playlist are drawn from the skin's own bitmaps, the way Winamp drew them. Find thousands at
  the [Winamp Skin Museum](https://skins.webamp.org).

The full guide, covering every TOML key, what a `.wsz` turns into, and what classic mode does and
doesn't draw, is in [docs/skinning.md](docs/skinning.md).

## Install

### Download (.deb)

The latest `.deb` for Ubuntu and Debian-based distributions (x86-64) is on the
[website](https://unamp.divanv.com) and the [releases page](https://github.com/divanvisagie/UnAmp/releases/latest). Install
it with apt, from the folder you downloaded it to:

```bash
sudo apt install ./unamp_<version>-1_amd64.deb
```

### Download (AppImage)

For other x86-64 distributions, the latest AppImage is on the [website](https://unamp.divanv.com) and the
[releases page](https://github.com/divanvisagie/UnAmp/releases/latest). Make it executable
and run it:

```bash
chmod +x UnAmp-<version>-x86_64.AppImage
./UnAmp-<version>-x86_64.AppImage
```

`make appimage` builds one locally, into `target/appimage/`.

### Download (macOS)

The latest `.dmg` (Apple Silicon and Intel, macOS 11+) is on the [website](https://unamp.divanv.com) and the
[releases page](https://github.com/divanvisagie/UnAmp/releases/latest). Open it and drag UnAmp
to Applications. It isn't signed by Apple, so allow it once under System Settings → Privacy &
Security → Open Anyway (or run `xattr -dr com.apple.quarantine /Applications/UnAmp.app`).
Mounted-drive discovery, network shares in the sidebar and media keys are Linux-only.

### From crates.io

```bash
sudo apt install -y libasound2-dev libglib2.0-dev pkg-config
cargo install unamp
```

### From Source

```bash
sudo apt install -y libasound2-dev libglib2.0-dev pkg-config
cargo run --release
```

### Build the .deb yourself

```bash
sudo apt install -y dpkg-dev
make install
```

## Configuration

Settings are saved on exit to `~/.config/unamp/config.toml`: last folder, volume, shuffle,
repeat, time display mode, equalizer settings, skin and which windows are open. Window positions and
sizes are kept by eframe in `~/.local/share/unamp/`, and the current playlist and queue in
`~/.local/state/unamp/session.toml`. The `playlist.m3u8` and `queue.m3u8` of UnAmp 0.2.1 and earlier
are imported the first time.

Saved playlists are TOML files, one each: in `.unamp/playlists/` inside the library folder that holds
all their tracks, with paths relative to it, or else in `~/.local/share/unamp/playlists/`. Only
`path` is required; the rest is for finding a track that has moved.

```toml
name = "Sunday Morning"

[[track]]
path = "Nils Frahm/Spaces/03 Says.flac"
title = "Says"
artist = "Nils Frahm"
album = "Spaces"
duration = 498.2
```

Saved EQ profiles live in `~/.config/unamp/eq.toml`, one table per profile:

```toml
["Late Night"]
preamp = -2.0
bands = [3.0, 2.0, 0.0, -1.0, -2.0, -1.0, 0.0, 1.0, 1.0, 0.0]
```

It's read at startup and only written when you save, rename or delete a profile, so it's safe to
edit by hand while UnAmp is closed.

## Development

```bash
cargo test
make dev     # live reload, requires cargo-watch
make help    # all targets
```

Significant decisions are recorded as ADRs in [`docs/adr/`](docs/adr/README.md).

UnAmp was built with Claude Code from ten short prompts, listed word for word in
[`docs/prompts.txt`](docs/prompts.txt).

### Releasing

One command, run on a clean, pushed `master`:

```bash
make release                 # next patch version; BUMP=minor|major or V=x.y.z to choose
```

It bumps the version, tags and pushes, opens a draft GitHub release and publishes the crate to
crates.io. The [release workflow](.github/workflows/release.yml) then builds the `.deb`, the
AppImage and the `.dmg` on GitHub, attaches them, publishes the release and points the website's download links
at them ([ADR-0025](docs/adr/0025-release-from-a-tag-with-ci-packages.md)). Pull afterwards: the
link update is a commit on `master`.

## License

BSD-3-Clause. Not affiliated with Winamp or Llama Group.
