//! Asks before adding songs to the playlist that are already in it.

use std::collections::HashSet;

use crate::library::Track;
use crate::playlist::Playlist;
use crate::playlists::Version;

/// Tracks waiting for an answer.
pub struct Asking {
    at: usize,
    tracks: Vec<Track>,
    /// How many of them are in the playlist already.
    repeated: usize,
    version: Version,
}

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    All,
    OnlyNew,
    Cancel,
}

/// Puts tracks in the playlist before track `at`, or at the end. If some are
/// there already nothing is added yet, and the question to ask is returned.
pub fn add(playlist: &mut Playlist, at: Option<usize>, tracks: Vec<Track>) -> Option<Asking> {
    let at = at.unwrap_or(playlist.tracks().len());
    let repeated = tracks.len() - only_new(playlist, &tracks).len();
    if repeated > 0 {
        return Some(Asking { at, tracks, repeated, version: playlist.version() });
    }
    if !tracks.is_empty() {
        playlist.insert(at, tracks);
    }
    None
}

fn only_new(playlist: &Playlist, tracks: &[Track]) -> Vec<Track> {
    let there: HashSet<_> = playlist.tracks().iter().map(|t| &t.path).collect();
    tracks.iter().filter(|t| !there.contains(&t.path)).cloned().collect()
}

impl Asking {
    fn question(&self) -> (&'static str, String) {
        match (self.repeated, self.tracks.len()) {
            (1, 1) => (
                "Song already added",
                "This song is already in this playlist. Are you sure you want to add it again?".into(),
            ),
            (n, all) if n == all => (
                "Songs already added",
                format!("These {n} songs are already in this playlist. Are you sure you want to add them again?"),
            ),
            (1, all) => (
                "Song already added",
                format!("1 of these {all} songs is already in this playlist. Are you sure you want to add it again?"),
            ),
            (n, all) => (
                "Songs already added",
                format!("{n} of these {all} songs are already in this playlist. Are you sure you want to add them again?"),
            ),
        }
    }

    fn answer(self, answer: Answer, playlist: &mut Playlist) {
        let tracks = match answer {
            Answer::All => self.tracks,
            Answer::OnlyNew => only_new(playlist, &self.tracks),
            Answer::Cancel => return,
        };
        if !tracks.is_empty() {
            playlist.insert(self.at, tracks);
        }
    }
}

/// The question, while there is one.
pub fn show(ctx: &egui::Context, asking: &mut Option<Asking>, playlist: &mut Playlist) {
    // Another playlist may have opened meanwhile: they weren't meant for it.
    let Some(ask) = asking.take().filter(|a| a.version.list == playlist.version().list) else {
        return;
    };
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::new("duplicates")).show(ctx, |ui| {
        ui.set_width(380.0);
        let (heading, question) = ask.question();
        ui.heading(heading);
        if let [track] = ask.tracks.as_slice() {
            ui.label(egui::RichText::new(track.title()).strong());
        }
        ui.label(question);
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            patina::dialog::buttons(ui);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.add(patina::dialog::primary(ui, "Add again")).clicked() || enter {
                answer = Some(Answer::All);
            }
            if ask.repeated < ask.tracks.len() && ui.button("Add only new songs").clicked() {
                answer = Some(Answer::OnlyNew);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(Answer::Cancel);
            }
        });
    });
    match answer.or(modal.should_close().then_some(Answer::Cancel)) {
        Some(answer) => ask.answer(answer, playlist),
        None => *asking = Some(ask),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(names: &str) -> Vec<Track> {
        names.chars().map(|c| Track::new(format!("{c}.mp3").into())).collect()
    }

    fn names(p: &Playlist) -> String {
        p.tracks().iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn songs_already_there_are_asked_about() {
        let mut p = Playlist::restore(tracks("abc"), None);
        assert!(add(&mut p, Some(1), tracks("x")).is_none());
        assert!(add(&mut p, None, tracks("y")).is_none());
        assert_eq!(names(&p), "axbcy", "new ones go straight in");

        for (answer, expected) in [(Answer::Cancel, "axbcy"), (Answer::OnlyNew, "azxbcy"), (Answer::All, "abzzxbcy")] {
            let ask = add(&mut p, Some(1), tracks("bz")).unwrap();
            ask.answer(answer, &mut p);
            assert_eq!(names(&p), expected);
        }
    }

    #[test]
    fn the_question_says_how_many() {
        let mut p = Playlist::restore(tracks("abc"), None);
        let mut ask = |names| add(&mut p, None, tracks(names)).unwrap().question().1;
        assert!(ask("a").starts_with("This song is already"));
        assert!(ask("ab").starts_with("These 2 songs are"));
        assert!(ask("ax").starts_with("1 of these 2 songs is"));
        assert!(ask("abx").starts_with("2 of these 3 songs are"));
    }
}
