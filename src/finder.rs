//! Finds tracks whose files aren't where a playlist says (see ADR-0027),
//! on a worker thread: first the same path ending under a library root,
//! then one walk of the library matching tags. Anything ambiguous counts as
//! not found, so a playlist never quietly changes to a different song.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::library::Track;
use crate::metadata::{self, TrackInfo};
use crate::search;

/// How far apart two lengths of the same song can be.
const DURATION_SLACK: Duration = Duration::from_secs(2);

/// What a search has learnt.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// Old path to new.
    pub moves: HashMap<PathBuf, PathBuf>,
    /// Where they were all along.
    pub present: HashSet<PathBuf>,
    /// Still to be looked for, by walking the library.
    pub pending: HashSet<PathBuf>,
    /// Not found anywhere.
    pub missing: HashSet<PathBuf>,
}

impl Found {
    /// Points `tracks` at where they were found, and marks those that weren't.
    pub fn apply(&self, tracks: &mut [Track]) {
        for track in tracks {
            if let Some(to) = self.moves.get(&track.path) {
                track.move_to(to.clone());
            } else if self.present.contains(&track.path) {
                track.missing = false;
            } else if self.missing.contains(&track.path) {
                track.missing = true;
            }
        }
    }
}

pub struct Finder {
    generation: Arc<AtomicU64>,
    tx: mpsc::Sender<(u64, Found)>,
    rx: mpsc::Receiver<(u64, Found)>,
    /// The tracks the running search hasn't settled yet.
    unsettled: HashSet<PathBuf>,
    walking: bool,
}

impl Default for Finder {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            unsettled: HashSet::new(),
            walking: false,
        }
    }
}

impl Finder {
    /// Checks `tracks`, looking for the ones that are gone in `roots`, most
    /// likely first. Replaces any search still running.
    pub fn start(&mut self, tracks: Vec<Track>, roots: Vec<PathBuf>, ctx: &egui::Context) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.unsettled = tracks.iter().map(|t| t.path.clone()).collect();
        self.walking = false;
        let current = Arc::clone(&self.generation);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cancelled = || current.load(Ordering::SeqCst) != generation;
            find(&tracks, &roots, &cancelled, |found| {
                let _ = tx.send((generation, found));
                ctx.request_repaint();
            });
        });
    }

    /// Whether the running search will say where `path` is.
    pub fn is_looking_for(&self, path: &Path) -> bool {
        self.unsettled.contains(path)
    }

    /// Whether what's left takes a walk of the library, which can be slow.
    pub fn is_walking(&self) -> bool {
        self.walking && !self.unsettled.is_empty()
    }

    /// What's been found since the last call.
    pub fn poll(&mut self) -> Vec<Found> {
        let current = self.generation.load(Ordering::SeqCst);
        let found: Vec<Found> =
            self.rx.try_iter().filter(|(g, _)| *g == current).map(|(_, f)| f).collect();
        if let Some(last) = found.last() {
            self.unsettled = last.pending.clone();
            self.walking = true;
        }
        found
    }
}

/// Emits once after the quick checks, and again after the walk if one was needed.
fn find(
    tracks: &[Track],
    roots: &[PathBuf],
    cancelled: &dyn Fn() -> bool,
    mut emit: impl FnMut(Found),
) {
    let mut found = Found::default();
    let mut lost: Vec<&Track> = Vec::new();
    let mut seen = HashSet::new();
    for track in tracks.iter().filter(|t| seen.insert(t.path.clone())) {
        if cancelled() {
            return;
        }
        if track.path.exists() {
            found.present.insert(track.path.clone());
        } else if let Some(to) = roots.iter().find_map(|root| same_ending(track, root)) {
            found.moves.insert(track.path.clone(), to);
        } else if roots.is_empty() {
            found.missing.insert(track.path.clone());
        } else {
            lost.push(track);
        }
    }
    found.pending = lost.iter().map(|t| t.path.clone()).collect();
    emit(found);
    if lost.is_empty() {
        return;
    }

    let mut found = Found::default();
    let mut walked: Vec<&PathBuf> = Vec::new();
    for root in roots {
        if lost.is_empty() || walked.iter().any(|w| root.starts_with(w)) {
            continue;
        }
        walked.push(root);
        let mut files = Vec::new();
        search::walk_folders(root, cancelled, |_, entries| {
            files.extend(entries.into_iter().filter(|(p, dir)| !dir && metadata::is_audio(p)).map(|(p, _)| p));
            true
        });
        lost.retain(|track| match by_ending(track, &files) {
            Some(to) => {
                found.moves.insert(track.path.clone(), to);
                false
            }
            None => true,
        });
        // Reading every file's tags is the slow part; only do it for tracks
        // that have something to match.
        if !lost.iter().any(|t| t.info.as_ref().is_some_and(identifiable)) {
            continue;
        }
        let mut infos = Vec::with_capacity(files.len());
        for file in files {
            if cancelled() {
                return;
            }
            let info = metadata::read_track_info(&file);
            infos.push((file, info));
        }
        lost.retain(|track| match by_tags(track, &infos) {
            Match::One(to) => {
                found.moves.insert(track.path.clone(), to);
                false
            }
            Match::Many => {
                found.missing.insert(track.path.clone());
                false
            }
            Match::None => true,
        });
    }
    if cancelled() {
        return;
    }
    found.missing.extend(lost.iter().map(|t| t.path.clone()));
    emit(found);
}

/// The end of the track's path (at least album folder and file) in the same
/// place under `root`: the library is mounted elsewhere, or a folder has
/// moved up. The longest ending wins.
fn same_ending(track: &Track, root: &Path) -> Option<PathBuf> {
    let relative = track.path.strip_prefix(root).unwrap_or(&track.path);
    let parts: Vec<_> = relative
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect();
    (0..parts.len().saturating_sub(1))
        .map(|skip| root.join(parts[skip..].iter().collect::<PathBuf>()))
        .find(|p| p.is_file() && !contradicts(track, p))
}

/// The one file with the same album folder and file name, anywhere in the library.
fn by_ending(track: &Track, files: &[PathBuf]) -> Option<PathBuf> {
    let ending = |p: &Path| Some((p.parent()?.file_name()?.to_owned(), p.file_name()?.to_owned()));
    let wanted = ending(&track.path)?;
    only(files.iter().filter(|f| ending(f).as_ref() == Some(&wanted)))
        .filter(|f| !contradicts(track, f))
        .cloned()
}

/// Whether the file at `path` is tagged as a different artist's different
/// song, as with two albums that both have a `Greatest Hits/01 Intro.mp3`.
fn contradicts(track: &Track, path: &Path) -> bool {
    let Some(TrackInfo { title: Some(title), artist: Some(artist), .. }) = &track.info else {
        return false;
    };
    let there = metadata::read_track_info(path);
    there.title.is_some_and(|t| !same_text(&t, title))
        && there.artist.is_some_and(|a| !same_text(&a, artist))
}

#[derive(Debug, PartialEq)]
enum Match {
    None,
    One(PathBuf),
    /// Equally good ones: looking in another library won't settle it.
    Many,
}

fn by_tags(track: &Track, files: &[(PathBuf, TrackInfo)]) -> Match {
    let Some(wanted) = &track.info else {
        return Match::None;
    };
    let matches: Vec<_> = files.iter().filter(|(_, info)| same_song(wanted, info)).collect();
    let same_album: Vec<_> = matches
        .iter()
        .filter(|(_, info)| match (&wanted.album, &info.album) {
            (Some(a), Some(b)) => same_text(a, b),
            _ => false,
        })
        .copied()
        .collect();
    let best = if same_album.is_empty() { matches } else { same_album };
    match best.as_slice() {
        [] => Match::None,
        [(path, _)] => Match::One(path.clone()),
        _ => Match::Many,
    }
}

/// Whether there's enough here for `same_song` to go on.
fn identifiable(info: &TrackInfo) -> bool {
    info.mbid.is_some() || (info.title.is_some() && info.duration.is_some())
}

/// By MusicBrainz recording when both have one, else by artist, title and length.
fn same_song(wanted: &TrackInfo, info: &TrackInfo) -> bool {
    if let (Some(a), Some(b)) = (&wanted.mbid, &info.mbid) {
        return same_text(a, b);
    }
    let (Some(title), Some(there)) = (&wanted.title, &info.title) else {
        return false;
    };
    let same_name = match (&wanted.artist, &info.artist) {
        (Some(a), Some(b)) => same_text(a, b) && same_text(title, there),
        // An M3U's title is "Artist - Title" in one.
        (None, Some(artist)) => same_text(title, &format!("{artist} - {there}")),
        (None, None) => same_text(title, there),
        (Some(_), None) => false,
    };
    let (Some(a), Some(b)) = (wanted.duration, info.duration) else {
        return false;
    };
    same_name && a.abs_diff(b) <= DURATION_SLACK
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(name: &str, files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("unamp-finder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        root
    }

    fn run(tracks: &[Track], roots: &[PathBuf]) -> Vec<Found> {
        let mut out = Vec::new();
        find(tracks, roots, &|| false, |f| out.push(f));
        out
    }

    fn at(path: impl Into<PathBuf>) -> Track {
        Track::new(path.into())
    }

    fn info(artist: &str, title: &str, album: &str, secs: u64) -> TrackInfo {
        TrackInfo {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            duration: Some(Duration::from_secs(secs)),
            ..Default::default()
        }
    }

    #[test]
    fn a_remounted_library_needs_no_walk() {
        let root = library("remount", &["Air/Moon Safari/01.mp3", "Air/Moon Safari/02.mp3"]);
        let old = at("/run/user/1000/gvfs/share/Air/Moon Safari/01.mp3");
        let here = at(root.join("Air/Moon Safari/02.mp3"));
        let found = run(&[old.clone(), here.clone()], &[root.clone()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].moves, HashMap::from([(old.path, root.join("Air/Moon Safari/01.mp3"))]));
        assert_eq!(found[0].present, HashSet::from([here.path]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_moved_deeper_is_found_by_walking() {
        let root = library("deeper", &["French/Air/Moon Safari/01.mp3"]);
        let old = at(root.join("Air/Moon Safari/01.mp3"));
        let found = run(&[old.clone()], &[root.clone()]);
        assert_eq!(found[0].pending, HashSet::from([old.path.clone()]));
        assert_eq!(found[1].moves[&old.path], root.join("French/Air/Moon Safari/01.mp3"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_equally_good_files_are_not_found() {
        let root = library("tie", &["A/Hits/01.mp3", "B/Hits/01.mp3"]);
        let old = at(root.join("C/Hits/01.mp3"));
        let found = run(&[old.clone()], &[root.clone()]);
        assert_eq!(found[1].missing, HashSet::from([old.path]));
        assert!(found[1].moves.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_bare_file_name_is_not_enough() {
        let root = library("bare", &["Other/01.mp3", "01.mp3"]);
        let old = at("/gone/Album/01.mp3");
        assert_eq!(run(&[old.clone()], &[root.clone()])[1].missing, HashSet::from([old.path]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn without_a_library_gone_is_gone() {
        let old = at("/gone/Album/01.mp3");
        let found = run(&[old.clone()], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].missing, HashSet::from([old.path]));
    }

    #[test]
    fn tags_match_on_recording_or_artist_title_and_length() {
        let wanted = info("Nils Frahm", "Says", "Spaces", 498);
        assert!(same_song(&wanted, &info("nils frahm", "Says ", "Live", 500)));
        assert!(!same_song(&wanted, &info("Nils Frahm", "Says", "Spaces", 501)), "another version");
        assert!(!same_song(&wanted, &info("Nils Frahm", "Hammers", "Spaces", 498)));
        let id = |id: &str, title: &str| TrackInfo { mbid: Some(id.into()), ..info("X", title, "Y", 1) };
        assert!(same_song(&id("a", "Old title"), &id("a", "New title")));
        assert!(!same_song(&id("a", "Same"), &id("b", "Same")));
        let m3u = TrackInfo { artist: None, title: Some("Nils Frahm - Says".into()), ..wanted.clone() };
        assert!(same_song(&m3u, &wanted));
    }

    #[test]
    fn the_same_album_breaks_a_tie() {
        let mut track = at("/gone/x.flac");
        track.info = Some(info("A", "T", "Studio", 100));
        let studio = (PathBuf::from("/s"), info("A", "T", "Studio", 100));
        let best_of = (PathBuf::from("/b"), info("A", "T", "Best Of", 100));
        assert_eq!(by_tags(&track, &[best_of.clone(), studio.clone()]), Match::One("/s".into()));
        assert_eq!(by_tags(&track, &[best_of.clone()]), Match::One("/b".into()));
        assert_eq!(by_tags(&track, &[studio.clone(), studio]), Match::Many);
        let live = (PathBuf::from("/l"), info("A", "T", "Live", 100));
        assert_eq!(by_tags(&track, &[best_of, live]), Match::Many);
    }
}
