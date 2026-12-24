//! What the user (or a remote control) can ask the player to do. Every
//! front end — the regular egui windows, classic skin windows, keyboard
//! shortcuts and MPRIS — expresses its input as these, and the app applies
//! them in one place, so behaviour can't drift between them (see ADR-0018).

use std::path::PathBuf;
use std::time::Duration;

use crate::config::Repeat;
use crate::eq::EqSnapshot;
use crate::playlist_file::Saved;

/// The app's windows that commands can open, close or toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Player,
    Equalizer,
    Playlist,
    Library,
    Waveform,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Previous track, or restart the current one if it's past 3 seconds.
    Previous,
    /// Winamp's Play: resume if paused, restart if playing, else start.
    Play,
    TogglePause,
    Stop,
    Next,
    SeekTo(Duration),
    /// Relative seek in seconds; clamped to the track.
    SeekBy(f64),
    /// Sets the level and unmutes: changing the volume means you want sound.
    SetVolume(f32),
    ToggleMute,
    ToggleShuffle,
    SetShuffle(bool),
    CycleRepeat,
    SetRepeat(Repeat),
    SetEq(EqSnapshot),
    /// Which preset or profile the EQ was last loaded from, if any.
    SetEqProfile(Option<String>),
    /// Save the current EQ as a named profile, replacing any of that name.
    SaveEqProfile(String),
    /// Ignored if `to` is already taken.
    RenameEqProfile { from: String, to: String },
    DeleteEqProfile(String),
    /// Time display: elapsed ⇄ remaining.
    ToggleRemaining,
    OpenWindow(Window),
    CloseWindow(Window),
    ToggleWindow(Window),
    Queue(QueueAction),
    Playlist(PlaylistAction),
    /// Replace the playlist being edited with a saved one.
    OpenPlaylist(Saved),
    /// Play a saved playlist, leaving the one being edited alone.
    PlayPlaylist(Saved),
    /// Save to the open playlist, or ask for a name if there isn't one.
    SaveOpenPlaylist,
    /// Ask for a name to save the playlist under.
    SavePlaylistAs,
    /// Fails if there's one there already, unless `replace`.
    SavePlaylist { saved: Saved, replace: bool },
    RenamePlaylist { saved: Saved, name: String },
    DeletePlaylist(Saved),
    /// Mark a folder as a library, for playlists to be kept in.
    UseAsLibrary(PathBuf),
    /// Open the Song Info window on this song.
    ShowInfo(PathBuf),
    Minimize,
    Raise,
    Quit,
}

/// What can be done to a track in the queue, from any view of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum QueueAction {
    Play(usize),
    PlayNext(usize),
    AddToPlaylist(usize),
    Remove(usize),
    /// Move track `from` so it ends up at index `to`.
    Move { from: usize, to: usize },
}

/// What can be done to a track in the playlist being edited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaylistAction {
    /// Fill the queue with the playlist and play it from here.
    Play(usize),
    PlayNext(usize),
    AddToQueue(usize),
    Remove(usize),
    /// Move entry `from` so it ends up at index `to`.
    Move { from: usize, to: usize },
}

/// A queued track's title with its Winamp-style up-next position, e.g.
/// `[2] Daft Punk - Da Funk`.
pub fn with_queue_marker(position: Option<usize>, title: String) -> String {
    match position {
        Some(n) => format!("[{n}] {title}"),
        None => title,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_marker_prefixes_only_queued_entries() {
        assert_eq!(with_queue_marker(Some(2), "Da Funk".into()), "[2] Da Funk");
        assert_eq!(with_queue_marker(None, "Da Funk".into()), "Da Funk");
    }
}
