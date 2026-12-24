//! The playlist being put together, which may be open from a saved one.
//! Playing it copies it to the queue, so nothing that plays changes it
//! (see ADR-0036).

use std::path::Path;

use crate::finder::Found;
use crate::library::{self, Track};
use crate::metadata::TrackInfo;
use crate::playlist_file::Saved;
use crate::playlists::Version;

/// The saved playlist the current one was opened from or saved as.
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub saved: Saved,
    /// Changed since it was opened or saved.
    pub edited: bool,
}

/// Fields are private so every change goes through a method that bumps
/// `revision`, which is how the app knows to save the session.
#[derive(Default)]
pub struct Playlist {
    tracks: Vec<Track>,
    opened: Option<Opened>,
    version: Version,
    revision: u64,
}

impl Playlist {
    pub fn restore(tracks: Vec<Track>, opened: Option<Opened>) -> Self {
        Self { tracks, opened, ..Default::default() }
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn opened(&self) -> Option<&Opened> {
        self.opened.as_ref()
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// Changes whenever anything here may have changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// The tracks changed, so they differ from the saved ones.
    fn edited(&mut self) {
        self.touch();
        self.version.edits += 1;
        if let Some(opened) = &mut self.opened {
            opened.edited = true;
        }
    }

    /// This is a different playlist now.
    fn new_list(&mut self, tracks: Vec<Track>, opened: Option<Saved>) {
        self.touch();
        self.version.list += 1;
        self.tracks = tracks;
        self.opened = opened.map(|saved| Opened { saved, edited: false });
    }

    /// Replaces the playlist with a saved one.
    pub fn open(&mut self, saved: Saved, tracks: Vec<Track>) {
        self.new_list(tracks, Some(saved));
    }

    /// Starts a new, empty playlist.
    pub fn clear(&mut self) {
        self.new_list(Vec::new(), None);
    }

    /// Notes that the playlist was saved as it was at `version`.
    pub fn saved(&mut self, saved: Saved, version: Version) {
        if version.list == self.version.list {
            self.touch();
            self.opened = Some(Opened { saved, edited: version != self.version });
        }
    }

    /// The open playlist was renamed, or with `None` deleted.
    pub fn saved_moved(&mut self, from: &Saved, to: Option<Saved>) {
        if self.opened.as_ref().is_some_and(|o| o.saved.file == from.file) {
            self.touch();
            let edited = self.opened.take().is_some_and(|o| o.edited);
            self.opened = to.map(|saved| Opened { saved, edited });
        }
    }

    /// Adds tracks at the end.
    pub fn append(&mut self, tracks: impl IntoIterator<Item = Track>) {
        self.edited();
        self.tracks.extend(tracks);
    }

    /// Puts tracks in before track `at`.
    pub fn insert(&mut self, at: usize, tracks: Vec<Track>) {
        self.edited();
        let at = at.min(self.tracks.len());
        self.tracks.splice(at..at, tracks);
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.tracks.len() {
            self.edited();
            self.tracks.remove(index);
        }
    }

    /// Moves track `from` so it ends up at index `to`.
    pub fn move_track(&mut self, from: usize, to: usize) {
        if from < self.tracks.len() && to < self.tracks.len() && from != to {
            self.edited();
            let track = self.tracks.remove(from);
            self.tracks.insert(to, track);
        }
    }

    /// Points tracks at where they were found, and marks those that weren't.
    pub fn apply_found(&mut self, found: &Found) {
        if !found.moves.is_empty() {
            self.touch();
        }
        found.apply(&mut self.tracks);
    }

    /// Fresh tags for the file at `path`, which is therefore there.
    pub fn set_info(&mut self, path: &Path, info: &TrackInfo) {
        if library::set_info(&mut self.tracks, path, info) {
            self.touch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn track(name: &str) -> Track {
        Track::new(format!("{name}.mp3").into())
    }

    fn saved(name: &str) -> Saved {
        Saved { name: name.into(), file: format!("/m/{name}.toml").into(), root: None }
    }

    #[test]
    fn an_open_playlist_knows_when_its_edited() {
        let mut p = Playlist::default();
        p.open(saved("A"), vec![track("a"), track("b")]);
        let edited = |p: &Playlist| p.opened().map(|o| o.edited);
        p.move_track(0, 0);
        p.remove(9);
        assert_eq!(edited(&p), Some(false), "nothing changed");
        p.move_track(0, 1);
        assert_eq!(edited(&p), Some(true));

        let version = p.version();
        p.remove(0);
        p.saved(saved("A"), version);
        assert_eq!(edited(&p), Some(true), "changed while it was being saved");
        p.saved(saved("A"), p.version());
        assert_eq!(edited(&p), Some(false));

        p.saved_moved(&saved("A"), Some(saved("B")));
        assert_eq!(p.opened().unwrap().saved, saved("B"));
        let version = p.version();
        p.clear();
        p.saved(saved("B"), version);
        assert!(p.opened().is_none(), "a different list by the time it was saved");
    }

    #[test]
    fn found_tracks_move_without_counting_as_edits() {
        let mut p = Playlist::default();
        p.open(saved("A"), vec![track("a"), track("b"), track("c")]);
        let revision = p.revision();
        p.apply_found(&Found {
            moves: [("a.mp3".into(), "new/a2.mp3".into())].into(),
            missing: ["b.mp3".into()].into(),
            ..Default::default()
        });
        assert_eq!(p.tracks()[0].path, PathBuf::from("new/a2.mp3"));
        assert_eq!(p.tracks()[0].name, "a2");
        assert_eq!(p.tracks().iter().map(|t| t.missing).collect::<Vec<_>>(), [false, true, false]);
        assert!(!p.opened().unwrap().edited);
        assert_ne!(p.revision(), revision, "the session is saved");
        p.set_info(Path::new("b.mp3"), &TrackInfo { artist: Some("X".into()), ..Default::default() });
        assert!(!p.tracks()[1].missing, "it's back");
    }
}
