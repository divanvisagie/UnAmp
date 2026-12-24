//! The TOML playlist format (see ADR-0027), shared by saved playlists and
//! the session: one table per track, with enough of its tags to find the
//! file again if it moves.
//!
//! ```toml
//! name = "Sunday Morning"
//! created = 2026-10-10T09:30:00Z
//!
//! [[track]]
//! path = "Nils Frahm/Spaces/03 Says.flac"
//! title = "Says"
//! artist = "Nils Frahm"
//! ```
//!
//! Everything here touches the file system, possibly over a network mount.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use toml::value::Datetime;

use crate::library::Track;
use crate::metadata::TrackInfo;

/// The folder that marks a library root, wherever the library is mounted.
pub const MARKER: &str = ".unamp";
const EXTENSION: &str = "toml";

/// One track as written. Only the path is required.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// Seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// MusicBrainz recording ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mbid: Option<String>,
}

impl Entry {
    /// `track` with its path relative to `root` when it's inside it.
    pub fn new(track: &Track, root: Option<&Path>) -> Self {
        let info = track.info.clone().unwrap_or_default();
        Self {
            path: stored_path(&track.path, root),
            title: info.title,
            artist: info.artist,
            album: info.album,
            duration: info.duration.map(|d| (d.as_secs_f64() * 10.0).round() / 10.0),
            mbid: info.mbid,
        }
    }

    pub fn track(self, root: Option<&Path>) -> Track {
        let mut track = Track::new(full_path(&self.path, root));
        let info = TrackInfo {
            title: self.title,
            artist: self.artist,
            album: self.album,
            duration: self.duration.and_then(|d| Duration::try_from_secs_f64(d).ok()),
            mbid: self.mbid,
            ..Default::default()
        };
        // Nothing known stays `None`, so it isn't mistaken for read tags.
        track.info = (info != TrackInfo::default()).then_some(info);
        track
    }
}

fn stored_path(path: &Path, root: Option<&Path>) -> String {
    root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path).to_string_lossy().into_owned()
}

fn full_path(path: &str, root: Option<&Path>) -> PathBuf {
    match root {
        Some(root) => root.join(path),
        None => PathBuf::from(path),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Document {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<Datetime>,
    #[serde(default, rename = "track", skip_serializing_if = "Vec::is_empty")]
    tracks: Vec<Entry>,
}

/// A playlist on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub file: PathBuf,
    /// The library it belongs to, as mounted on this machine; its paths are
    /// relative to this. `None` for this machine's own playlists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
}

pub fn is_library(dir: &Path) -> bool {
    dir.join(MARKER).is_dir()
}

/// Marks `dir` as a library root.
pub fn mark_library(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir.join(MARKER)).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Where playlists are kept: in the library at `root`, or else in this
/// machine's data directory.
pub fn playlists_dir(root: Option<&Path>) -> Option<PathBuf> {
    match root {
        Some(root) => Some(root.join(MARKER).join("playlists")),
        None => dirs::data_dir().map(|d| d.join("unamp").join("playlists")),
    }
}

/// The deepest library containing every one of `paths`.
pub fn common_root<'a>(roots: &'a [PathBuf], paths: &[PathBuf]) -> Option<&'a PathBuf> {
    roots
        .iter()
        .filter(|root| !paths.is_empty() && paths.iter().all(|p| p.starts_with(root)))
        .max_by_key(|root| root.components().count())
}

/// The file a playlist called `name` goes in: the name without anything a
/// Samba share, Windows or a Mac refuses in a file name.
pub fn file_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let safe = safe.trim().trim_start_matches('.').trim_end_matches('.').trim();
    format!("{}.{EXTENSION}", if safe.is_empty() { "playlist" } else { safe })
}

/// Whether two playlist files are the same one to a case-insensitive share.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    a.parent() == b.parent() && name(a) == name(b)
}

/// Whether there's a playlist at `file`, whatever the case of its name.
pub fn taken(file: &Path) -> bool {
    let entries = file.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    entries.into_iter().flatten().flatten().any(|e| same_file(&e.path(), file))
}

/// The playlists in one place, by name. Ones that can't be read are still
/// listed, by file name, so opening them can say what's wrong.
pub fn list(root: Option<&Path>) -> Vec<Saved> {
    let Some(entries) = playlists_dir(root).and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    let mut found: Vec<Saved> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
        .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .map(|file| Saved {
            name: read(&file)
                .map(|doc| doc.name)
                .unwrap_or_else(|_| crate::metadata::file_stem(&file)),
            file,
            root: root.map(Path::to_path_buf),
        })
        .collect();
    found.sort_by_key(|s| s.name.to_lowercase());
    found
}

fn read(file: &Path) -> Result<Document, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
}

fn write(saved: &Saved, doc: &Document) -> Result<(), String> {
    // Without this, a share that isn't mounted would get its folders made
    // on the local disk, under the empty mount point.
    if let Some(root) = saved.root.as_deref().filter(|r| !is_library(r)) {
        return Err(format!("the library at {} isn't available", root.display()));
    }
    let text = toml::to_string_pretty(doc).map_err(|e| e.to_string())?;
    write_atomic(&saved.file, &text)
}

/// Writes via a temporary file and a rename, so a crash or another machine
/// never sees half a playlist.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // The process id, as another machine may be saving the same playlist.
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fail(e)
    })
}

pub fn load(saved: &Saved) -> Result<Vec<Track>, String> {
    let root = saved.root.as_deref();
    Ok(read(&saved.file)?.tracks.into_iter().map(|e| e.track(root)).collect())
}

/// Writes `tracks` as `saved`, keeping the creation date of the playlist it replaces.
pub fn save(saved: &Saved, tracks: &[Track]) -> Result<(), String> {
    let created = read(&saved.file).ok().and_then(|doc| doc.created).or_else(now);
    let root = saved.root.as_deref();
    let doc = Document {
        name: saved.name.clone(),
        created,
        tracks: tracks.iter().map(|t| Entry::new(t, root)).collect(),
    };
    write(saved, &doc)
}

/// Renames a playlist and its file. Won't replace another playlist.
pub fn rename(saved: &Saved, name: &str) -> Result<Saved, String> {
    let renamed = Saved {
        name: name.to_string(),
        file: saved.file.with_file_name(file_name(name)),
        root: saved.root.clone(),
    };
    if !same_file(&saved.file, &renamed.file) && taken(&renamed.file) {
        return Err(format!("there's already a playlist called {name}"));
    }
    let mut doc = read(&saved.file)?;
    doc.name = name.to_string();
    // Renamed first, so there's never a second copy.
    std::fs::rename(&saved.file, &renamed.file)
        .map_err(|e| format!("{}: {e}", saved.file.display()))?;
    write(&renamed, &doc)?;
    Ok(renamed)
}

pub fn delete(saved: &Saved) -> Result<(), String> {
    std::fs::remove_file(&saved.file).map_err(|e| format!("{}: {e}", saved.file.display()))
}

/// Points a playlist's entries at where their files have moved to, leaving
/// everything else as it is on disk.
pub fn update_paths(saved: &Saved, moves: &HashMap<PathBuf, PathBuf>) -> Result<(), String> {
    let root = saved.root.as_deref();
    let mut doc = read(&saved.file)?;
    let mut changed = false;
    for entry in &mut doc.tracks {
        if let Some(to) = moves.get(&full_path(&entry.path, root)) {
            entry.path = stored_path(to, root);
            changed = true;
        }
    }
    if changed { write(saved, &doc) } else { Ok(()) }
}

fn now() -> Option<Datetime> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    utc(secs).parse().ok()
}

/// A Unix time as `2026-10-10T09:30:00Z`.
fn utc(secs: u64) -> String {
    let (days, time) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days, for days since 1970.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_library(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unamp-plfile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        mark_library(&dir).unwrap();
        dir
    }

    fn saved(root: &Path, name: &str) -> Saved {
        Saved {
            name: name.into(),
            file: playlists_dir(Some(root)).unwrap().join(file_name(name)),
            root: Some(root.into()),
        }
    }

    fn says(root: &Path) -> Track {
        let mut track = Track::new(root.join("Nils Frahm/Spaces/03 Says.flac"));
        track.info = Some(TrackInfo {
            title: Some("Says".into()),
            artist: Some("Nils Frahm".into()),
            album: Some("Spaces".into()),
            duration: Some(Duration::from_millis(498_200)),
            mbid: Some("abc".into()),
            ..Default::default()
        });
        track
    }

    #[test]
    fn a_playlist_opens_from_another_mount_point() {
        let here = temp_library("here");
        let there = here.with_extension("there");
        let _ = std::fs::remove_dir_all(&there);
        save(&saved(&here, "Sunday"), &[says(&here), Track::new("/elsewhere/x.mp3".into())]).unwrap();
        let text = std::fs::read_to_string(saved(&here, "Sunday").file).unwrap();
        assert!(text.contains("path = \"Nils Frahm/Spaces/03 Says.flac\""), "{text}");
        assert!(text.contains("duration = 498.2"), "{text}");

        std::fs::rename(&here, &there).unwrap();
        assert_eq!(list(Some(&there)), [saved(&there, "Sunday")]);
        let tracks = load(&saved(&there, "Sunday")).unwrap();
        assert_eq!(tracks, [says(&there), Track::new("/elsewhere/x.mp3".into())]);
        let _ = std::fs::remove_dir_all(&there);
    }

    #[test]
    fn only_paths_are_required() {
        let root = temp_library("minimal");
        let s = saved(&root, "Mini");
        write_atomic(&s.file, "name = \"Mini\"\n[[track]]\npath = \"a.mp3\"\n").unwrap();
        assert_eq!(load(&s).unwrap(), [Track::new(root.join("a.mp3"))]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saving_again_keeps_the_creation_date_and_leaves_no_temp_files() {
        let root = temp_library("created");
        let s = saved(&root, "Old");
        write_atomic(&s.file, "name = \"Old\"\ncreated = 2020-01-02T03:04:05Z\n").unwrap();
        save(&s, &[says(&root)]).unwrap();
        assert!(std::fs::read_to_string(&s.file).unwrap().contains("created = 2020-01-02T03:04:05Z"));
        assert_eq!(std::fs::read_dir(s.file.parent().unwrap()).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn renaming_moves_the_file_and_wont_clobber() {
        let root = temp_library("rename");
        save(&saved(&root, "A"), &[says(&root)]).unwrap();
        save(&saved(&root, "B"), &[]).unwrap();
        assert!(rename(&saved(&root, "A"), "b").is_err());
        assert_eq!(rename(&saved(&root, "A"), "C"), Ok(saved(&root, "C")));
        assert_eq!(rename(&saved(&root, "C"), "c"), Ok(saved(&root, "c")), "only the case");
        assert_eq!(list(Some(&root)), [saved(&root, "B"), saved(&root, "c")]);
        assert_eq!(load(&saved(&root, "c")).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn moved_tracks_are_updated_in_place() {
        let root = temp_library("moves");
        let s = saved(&root, "M");
        save(&s, &[says(&root), Track::new(root.join("b.mp3"))]).unwrap();
        let to = root.join("Ambient/Says.flac");
        update_paths(&s, &HashMap::from([(says(&root).path, to.clone())])).unwrap();
        let tracks = load(&s).unwrap();
        assert_eq!(tracks[0].path, to);
        assert_eq!(tracks[0].info, says(&root).info);
        assert_eq!(tracks[1].path, root.join("b.mp3"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_library_that_isnt_mounted_is_not_written_to() {
        let root = temp_library("unmounted");
        std::fs::remove_dir_all(&root).unwrap();
        assert!(save(&saved(&root, "X"), &[]).is_err());
        assert!(!root.exists());
    }

    #[test]
    fn file_names_are_safe_on_a_share() {
        assert_eq!(file_name("Sunday Morning"), "Sunday Morning.toml");
        assert_eq!(file_name("AC/DC: best?"), "AC_DC_ best_.toml");
        assert_eq!(file_name("../.."), "_.toml");
        assert_eq!(file_name(" ... "), "playlist.toml");
    }

    #[test]
    fn a_library_holds_a_playlist_only_if_it_holds_every_track() {
        let roots = [PathBuf::from("/m"), PathBuf::from("/m/jazz")];
        let paths = |p: &[&str]| p.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(common_root(&roots, &paths(&["/m/jazz/a", "/m/jazz/b"])), Some(&roots[1]));
        assert_eq!(common_root(&roots, &paths(&["/m/jazz/a", "/m/b"])), Some(&roots[0]));
        assert_eq!(common_root(&roots, &paths(&["/m/a", "/tmp/b"])), None);
        assert_eq!(common_root(&roots, &[]), None);
    }

    #[test]
    fn utc_formats_unix_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_582_934_400), "2020-02-29T00:00:00Z");
        assert_eq!(utc(1_791_624_600), "2026-10-10T09:30:00Z");
        assert!(now().is_some());
    }
}
