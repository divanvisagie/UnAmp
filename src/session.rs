//! Saves and restores the queue, the playlist being edited and which saved
//! playlist that is, so they survive restarts (see ADR-0027). They're kept
//! as `session.toml` in the state directory, in the saved playlists' format.
//!
//! Before ADR-0027 the session was two M3U files in the data directory;
//! those are read when there's no `session.toml` yet.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::library::Track;
use crate::metadata::TrackInfo;
use crate::playlist::Opened;
use crate::playlist_file::{self, Entry, Saved};
use crate::queue;

const FILE: &str = "session.toml";

/// `~/.local/state/unamp` (or `$XDG_STATE_HOME/unamp`), or the data
/// directory where there's no state directory, as on a Mac.
pub fn dir() -> Option<PathBuf> {
    dirs::state_dir().or_else(dirs::data_dir).map(|d| d.join("unamp"))
}

/// Everything kept between runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub queue: queue::Saved,
    pub playlist: Vec<Track>,
    pub opened: Option<Opened>,
}

/// The format since the queue became what plays (ADR-0036).
const VERSION: u32 = 2;

/// The session as written. Values come before tables, as TOML wants.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Document {
    version: u32,
    /// Index of the current track in the queue, from 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<usize>,
    /// How many after it were asked for with Play next.
    up_next: usize,
    /// The saved playlist that's open, and whether it's been changed since.
    #[serde(skip_serializing_if = "Option::is_none")]
    opened: Option<OpenedEntry>,
    /// Only before version 2: a queued track that was playing.
    #[serde(skip_serializing)]
    playing_queued: Option<Entry>,
    /// The playlist being edited.
    #[serde(rename = "track", skip_serializing_if = "Vec::is_empty")]
    tracks: Vec<Entry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    queue: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct OpenedEntry {
    #[serde(default)]
    edited: bool,
    #[serde(flatten)]
    saved: Saved,
}

/// Loads the saved session, or the M3U one from before ADR-0027 in
/// `legacy`. Nothing saved is an empty session. Paths aren't checked: a
/// share that's offline now may be back by the time a track comes up, and
/// stat-ing it here could hang startup.
pub fn load(dir: &Path, legacy: Option<&Path>) -> Result<Session, String> {
    let file = dir.join(FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(legacy.map(m3u::load).unwrap_or_default());
        }
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let doc: Document = toml::from_str(&text).map_err(|e| {
        // The next save replaces it, so keep what's there.
        let _ = std::fs::copy(&file, file.with_extension("toml.bak"));
        format!("{}: {e}", file.display())
    })?;
    let tracks = |entries: Vec<Entry>| -> Vec<Track> {
        entries.into_iter().map(|e| e.track(None)).collect()
    };
    let opened = doc.opened.map(|o| Opened { saved: o.saved, edited: o.edited });
    let (playlist, queue) = (tracks(doc.tracks), tracks(doc.queue));
    if doc.version < VERSION {
        let playing = doc.playing_queued.map(|e| e.track(None));
        return Ok(Session { opened, ..from_playing_playlist(playlist, doc.current, queue, playing) });
    }
    let queue = queue::Saved { tracks: queue, current: doc.current, up_next: doc.up_next };
    Ok(Session { queue, playlist, opened })
}

/// Before ADR-0036 the playlist was what played, with `up_next` in front of
/// it. That becomes the queue, and the playlist is kept for editing too.
fn from_playing_playlist(
    playlist: Vec<Track>,
    current: Option<usize>,
    up_next: Vec<Track>,
    playing_queued: Option<Track>,
) -> Session {
    let mut tracks = playlist.clone();
    let mut current = current.filter(|&c| c < tracks.len());
    let mut at = current.map_or(0, |c| c + 1);
    if let Some(playing) = playing_queued {
        tracks.insert(at, playing);
        current = Some(at);
        at += 1;
    }
    let count = up_next.len();
    tracks.splice(at..at, up_next);
    let queue = queue::Saved { tracks, current, up_next: count };
    Session { queue, playlist, opened: None }
}

pub fn save(dir: &Path, session: &Session) -> Result<(), String> {
    let entries = |tracks: &[Track]| tracks.iter().map(|t| Entry::new(t, None)).collect();
    let doc = Document {
        version: VERSION,
        current: session.queue.current,
        up_next: session.queue.up_next,
        opened: session
            .opened
            .clone()
            .map(|o| OpenedEntry { edited: o.edited, saved: o.saved }),
        playing_queued: None,
        tracks: entries(&session.playlist),
        queue: entries(&session.queue.tracks),
    };
    let text = toml::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    playlist_file::write_atomic(&dir.join(FILE), &text)
}

/// Reads the session UnAmp kept up to 0.2.1 (ADR-0013): `playlist.m3u8` and
/// `queue.m3u8`, with comment lines marking where you were.
mod m3u {
    use super::*;

    const CURRENT: &str = "#UNAMP-CURRENT";
    const PLAYING: &str = "#UNAMP-PLAYING";

    pub fn load(dir: &Path) -> Session {
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let playlist = parse(&read("playlist.m3u8"), dir);
        let current = playlist.iter().position(|e| e.marker == Some(CURRENT));
        let mut queue = parse(&read("queue.m3u8"), dir);
        let playing = queue.iter().position(|e| e.marker == Some(PLAYING)).map(|i| queue.remove(i).track);
        let tracks = |entries: Vec<Entry>| entries.into_iter().map(|e| e.track).collect();
        from_playing_playlist(tracks(playlist), current, tracks(queue), playing)
    }

    pub struct Entry {
        pub track: Track,
        pub marker: Option<&'static str>,
    }

    /// Parses extended or plain M3U. Relative paths resolve against `base`.
    /// `#EXTINF` titles and durations become the track's provisional info.
    pub fn parse(text: &str, base: &Path) -> Vec<Entry> {
        let mut entries = Vec::new();
        let mut info: Option<TrackInfo> = None;
        let mut marker = None;
        for line in text.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("#EXTINF:") {
                let (secs, title) = rest.split_once(',').unwrap_or((rest, ""));
                let secs = secs.trim().parse::<u64>().ok().filter(|&s| s > 0);
                let title = Some(title.trim().to_string()).filter(|t| !t.is_empty());
                info = (secs.is_some() || title.is_some()).then(|| TrackInfo {
                    title,
                    duration: secs.map(Duration::from_secs),
                    ..Default::default()
                });
            } else if line == CURRENT {
                marker = Some(CURRENT);
            } else if line == PLAYING {
                marker = Some(PLAYING);
            } else if !line.is_empty() && !line.starts_with('#') {
                let mut track = Track::new(base.join(line));
                track.info = info.take();
                entries.push(Entry { track, marker: marker.take() });
            }
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, title: Option<&str>, secs: Option<u64>) -> Track {
        let mut t = Track::new(PathBuf::from(path));
        if title.is_some() || secs.is_some() {
            t.info = Some(TrackInfo {
                title: title.map(String::from),
                duration: secs.map(Duration::from_secs),
                ..Default::default()
            });
        }
        t
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unamp-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn intro() -> Track {
        track("/m/01 Intro.flac", Some("Intro"), Some(65))
    }

    fn song() -> Track {
        track("/m/02 Song.flac", None, None)
    }

    /// What playing the second of two tracks, with one queued track playing
    /// and one waiting, becomes.
    fn session() -> Session {
        let now = track("/nas/now.mp3", Some("Now"), Some(180));
        let next = track("/nas/q.mp3", Some("Q"), Some(200));
        Session {
            queue: queue::Saved { tracks: vec![intro(), song(), now, next], current: Some(2), up_next: 1 },
            playlist: vec![intro(), song()],
            opened: None,
        }
    }

    #[test]
    fn session_round_trips() {
        let dir = temp_dir("roundtrip");
        for root in [None, Some(PathBuf::from("/m"))] {
            let saved = Saved { name: "Mix".into(), file: "/m/x.toml".into(), root };
            let session = Session { opened: Some(Opened { saved, edited: true }), ..session() };
            save(&dir, &session).unwrap();
            assert_eq!(load(&dir, None), Ok(session));
        }
        save(&dir, &Session::default()).unwrap();
        assert_eq!(load(&dir, None), Ok(Session::default()));
        // No temp files left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_files_load_as_empty_and_broken_ones_say_so() {
        let dir = temp_dir("missing");
        assert_eq!(load(&dir, Some(&dir)), Ok(Session::default()));
        playlist_file::write_atomic(&dir.join(FILE), "current = ").unwrap();
        assert!(load(&dir, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_m3u_session_is_imported_until_theres_a_toml_one() {
        let (dir, old) = (temp_dir("import"), temp_dir("import-m3u"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(
            old.join("playlist.m3u8"),
            "#EXTM3U\n#EXTINF:65,Intro\n/m/01 Intro.flac\n#UNAMP-CURRENT\n#EXTINF:-1,\n/m/02 Song.flac\n",
        )
        .unwrap();
        std::fs::write(
            old.join("queue.m3u8"),
            "#EXTM3U\n#UNAMP-PLAYING\n#EXTINF:180,Now\n/nas/now.mp3\n#EXTINF:200,Q\n/nas/q.mp3\n",
        )
        .unwrap();
        assert_eq!(load(&dir, Some(&old)), Ok(session()));
        save(&dir, &Session::default()).unwrap();
        assert_eq!(load(&dir, Some(&old)), Ok(Session::default()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn a_session_from_before_the_queue_was_separate_keeps_both_lists() {
        let dir = temp_dir("version1");
        playlist_file::write_atomic(
            &dir.join(FILE),
            "current = 0\n[opened]\nedited = true\nname = \"Mix\"\nfile = \"/m/x.toml\"\n\
             [[track]]\npath = \"/m/a.mp3\"\n[[track]]\npath = \"/m/b.mp3\"\n[[queue]]\npath = \"/m/q.mp3\"\n",
        )
        .unwrap();
        let session = load(&dir, None).unwrap();
        let at = |p: &str| Track::new(p.into());
        assert_eq!(session.playlist, [at("/m/a.mp3"), at("/m/b.mp3")]);
        assert!(session.opened.unwrap().edited);
        let tracks = vec![at("/m/a.mp3"), at("/m/q.mp3"), at("/m/b.mp3")];
        assert_eq!(session.queue, queue::Saved { tracks, current: Some(0), up_next: 1 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_foreign_m3u_with_relative_paths_crlf_and_comments() {
        let text = "#EXTM3U\r\n# made by Winamp\r\n#EXTINF:-1,\r\nAlbum/01.mp3\r\n\r\n/abs/02.ogg\r\n";
        let entries = m3u::parse(text, Path::new("/home/u/Music"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].track, Track::new("/home/u/Music/Album/01.mp3".into()));
        assert_eq!(entries[1].track.path, PathBuf::from("/abs/02.ogg"));
        assert!(entries.iter().all(|e| e.marker.is_none()));
    }
}
