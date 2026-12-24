//! The saved playlists the Media Library lists, and the work of keeping
//! them: finding library roots, and opening, saving, renaming and deleting
//! playlists off the UI thread (see ADR-0027).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::command::Command;
use crate::library::Track;
use crate::metadata::{self, TrackInfo};
use crate::playlist_file::{self, Saved};

/// How long quitting waits for a save to reach a slow share.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

/// Which list was saved, and how far edited, so a save that finishes after
/// more changes doesn't claim them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Version {
    pub list: u64,
    pub edits: u64,
}

/// Work on playlist files, done one at a time in order, so a playlist is
/// never read or renamed halfway through being saved.
enum Job {
    Open { saved: Saved, play: bool },
    Save { saved: Saved, replace: bool, tracks: Vec<Track>, version: Version },
    Rename { saved: Saved, name: String },
    Delete(Saved),
    UpdatePaths { saved: Saved, moves: HashMap<PathBuf, PathBuf> },
    MarkLibrary(PathBuf),
    /// Answers once everything before it is done.
    Flush(mpsc::Sender<()>),
}

pub enum Event {
    Opened { saved: Saved, play: bool, tracks: Vec<Track> },
    /// With the tags read for tracks that didn't have any yet.
    Saved { saved: Saved, version: Version, infos: Vec<(PathBuf, TrackInfo)> },
    Renamed { from: Saved, to: Saved },
    Deleted(Saved),
    LibraryMarked(PathBuf),
    Failed(String),
}

/// One place looked in for playlists: `found` is `None` if it isn't a library.
struct Scanned {
    generation: u64,
    place: Option<PathBuf>,
    found: Option<Vec<Saved>>,
}

/// What a playlist dialog is asking.
enum Dialog {
    SaveAs { name: String, focused: bool },
    Rename { saved: Saved, name: String, focused: bool },
    Delete(Saved),
}

pub struct Playlists {
    /// Folders that may be library roots.
    candidates: BTreeSet<PathBuf>,
    /// The playlists of each library, and under `None` this machine's own.
    places: BTreeMap<Option<PathBuf>, Vec<Saved>>,
    generation: u64,
    scan_tx: mpsc::Sender<Scanned>,
    scan_rx: mpsc::Receiver<Scanned>,
    jobs: mpsc::Sender<Job>,
    events: mpsc::Receiver<Event>,
    ctx: egui::Context,
    dialog: Option<Dialog>,
    /// Why the last job failed, shown in the status bar.
    pub error: Option<String>,
}

impl Playlists {
    pub fn new(ctx: &egui::Context) -> Self {
        let (scan_tx, scan_rx) = mpsc::channel();
        let (jobs, job_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let worker_ctx = ctx.clone();
        std::thread::spawn(move || {
            for job in job_rx {
                if let Some(event) = run(job) {
                    if event_tx.send(event).is_err() {
                        return;
                    }
                    worker_ctx.request_repaint();
                }
            }
        });
        Self {
            candidates: BTreeSet::new(),
            places: BTreeMap::new(),
            generation: 0,
            scan_tx,
            scan_rx,
            jobs,
            events,
            ctx: ctx.clone(),
            dialog: None,
            error: None,
        }
    }

    /// Looks for libraries among `candidates`, and lists their playlists.
    pub fn look_in(&mut self, candidates: impl IntoIterator<Item = PathBuf>) {
        self.candidates = candidates.into_iter().collect();
        self.scan();
    }

    fn scan(&mut self) {
        self.generation += 1;
        let candidates = &self.candidates;
        self.places.retain(|place, _| place.as_ref().is_none_or(|p| candidates.contains(p)));
        // A thread each, so a hung mount only hides its own playlists.
        for place in std::iter::once(None).chain(candidates.iter().cloned().map(Some)) {
            let generation = self.generation;
            let tx = self.scan_tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let library = place.as_deref().is_none_or(playlist_file::is_library);
                let found = library.then(|| playlist_file::list(place.as_deref()));
                let _ = tx.send(Scanned { generation, place, found });
                ctx.request_repaint();
            });
        }
    }

    /// Takes in scans and finished jobs. Call once per frame.
    pub fn poll(&mut self) -> Vec<Event> {
        while let Ok(Scanned { generation, place, found }) = self.scan_rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            match found {
                Some(found) => self.places.insert(place, found),
                None => self.places.remove(&place),
            };
        }
        let events: Vec<Event> = self.events.try_iter().collect();
        for event in &events {
            match event {
                Event::Failed(e) => self.error = Some(e.clone()),
                Event::LibraryMarked(dir) => {
                    self.candidates.insert(dir.clone());
                }
                _ => {}
            }
        }
        if events.iter().any(|e| !matches!(e, Event::Opened { .. })) {
            self.scan();
        }
        events
    }

    /// The libraries here, `first` (or the one it's in) before the others.
    pub fn roots(&self, first: Option<&Path>) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self.places.keys().flatten().cloned().collect();
        roots.sort_by_key(|root| !first.is_some_and(|f| f.starts_with(root)));
        roots
    }

    fn all(&self) -> impl Iterator<Item = &Saved> {
        self.places.values().flatten()
    }

    fn job(&mut self, job: Job) {
        self.error = None;
        let _ = self.jobs.send(job);
    }

    /// Reads a playlist, to edit or to `play`.
    pub fn open(&mut self, saved: Saved, play: bool) {
        self.job(Job::Open { saved, play });
    }

    pub fn save(&mut self, saved: Saved, replace: bool, tracks: Vec<Track>, version: Version) {
        self.job(Job::Save { saved, replace, tracks, version });
    }

    pub fn rename(&mut self, saved: Saved, name: String) {
        self.job(Job::Rename { saved, name });
    }

    pub fn delete(&mut self, saved: Saved) {
        self.job(Job::Delete(saved));
    }

    pub fn update_paths(&mut self, saved: Saved, moves: HashMap<PathBuf, PathBuf>) {
        self.job(Job::UpdatePaths { saved, moves });
    }

    pub fn mark_library(&mut self, dir: PathBuf) {
        self.job(Job::MarkLibrary(dir));
    }

    /// Waits for jobs under way, before quitting.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.jobs.send(Job::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(FLUSH_TIMEOUT);
        }
    }

    /// Where saving `tracks` as `name` puts them, and whether that replaces
    /// a playlist: in the library holding them all, else on this machine.
    /// The open playlist stays where it is.
    fn destination(&self, name: &str, tracks: &[Track], opened: Option<&Saved>) -> Option<(Saved, bool)> {
        if let Some(opened) = opened.filter(|o| o.name == name) {
            return Some((opened.clone(), true));
        }
        let paths: Vec<PathBuf> = tracks.iter().map(|t| t.path.clone()).collect();
        let root = playlist_file::common_root(&self.roots(None), &paths).cloned();
        let file = playlist_file::playlists_dir(root.as_deref())?.join(playlist_file::file_name(name));
        let existing = self.all().find(|s| playlist_file::same_file(&s.file, &file));
        let file = existing.map_or(file, |s| s.file.clone());
        Some((Saved { name: name.to_string(), file, root }, existing.is_some()))
    }

    pub fn ask_name(&mut self, opened: Option<&Saved>) {
        let name = opened.map(|s| s.name.clone()).unwrap_or_default();
        self.dialog = Some(Dialog::SaveAs { name, focused: false });
    }

    /// The sidebar's list: click one to open it, double-click to play it.
    pub fn show_sidebar(&mut self, ui: &mut egui::Ui, opened: Option<&Saved>, folder: Option<&Path>) -> Option<Command> {
        let mut command = None;
        let mut dialog = None;
        ui.label(egui::RichText::new("PLAYLISTS").weak().small());
        let libraries = self.places.keys().flatten().count();
        for saved in self.all() {
            let library = saved.root.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy());
            let label = match &library {
                Some(library) if libraries > 1 => format!("\u{1F3B6} {}  \u{2014}  {library}", saved.name),
                _ => format!("\u{1F3B6} {}", saved.name),
            };
            let resp = ui
                .selectable_label(opened.is_some_and(|o| o.file == saved.file), label)
                .on_hover_text(format!("{}\nDouble-click to play", saved.file.display()));
            // The first click of a double-click has opened it.
            if resp.double_clicked() {
                command = Some(Command::PlayPlaylist(saved.clone()));
            } else if resp.clicked() {
                command = Some(Command::OpenPlaylist(saved.clone()));
            }
            patina::menu::context(&resp, |ui| {
                if ui.button("\u{25B6} Play").clicked() {
                    command = Some(Command::PlayPlaylist(saved.clone()));
                }
                if ui.button("\u{1F4C2} Open").clicked() {
                    command = Some(Command::OpenPlaylist(saved.clone()));
                }
                if ui.button("\u{270F} Rename\u{2026}").clicked() {
                    let name = saved.name.clone();
                    dialog = Some(Dialog::Rename { saved: saved.clone(), name, focused: false });
                }
                if ui.button("\u{1F5D1} Delete\u{2026}").clicked() {
                    dialog = Some(Dialog::Delete(saved.clone()));
                }
            });
        }
        if self.all().next().is_none() {
            ui.label(egui::RichText::new("None saved yet").weak());
        }
        if let Some(folder) = folder.filter(|_| libraries == 0) {
            let name = folder.file_name().map(|n| n.to_string_lossy()).unwrap_or("/".into());
            if ui.small_button(format!("Use \u{201C}{name}\u{201D} as library")).on_hover_text(LIBRARY_HINT).clicked() {
                command = Some(Command::UseAsLibrary(folder.to_path_buf()));
            }
        }
        self.dialog = dialog.or(self.dialog.take());
        command
    }

    /// The dialog that's open, if any.
    pub fn show_dialog(&mut self, ctx: &egui::Context, tracks: &[Track], opened: Option<&Saved>) -> Option<Command> {
        let mut dialog = self.dialog.take()?;
        let mut command = None;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("playlist_dialog")).show(ctx, |ui| {
            ui.set_width(340.0);
            match &mut dialog {
                Dialog::SaveAs { name, focused } => {
                    ui.heading("Save playlist");
                    let enter = name_field(ui, name, focused);
                    let to = self.destination(name.trim(), tracks, opened);
                    let place = match to.as_ref().and_then(|(s, _)| s.root.as_ref()) {
                        Some(root) => format!("In the library at {}", root.display()),
                        None => "On this computer, as no library holds all its tracks".to_string(),
                    };
                    ui.label(egui::RichText::new(place).weak().small());
                    let replace = to.as_ref().is_some_and(|(_, exists)| *exists);
                    let ok = !name.trim().is_empty() && to.is_some();
                    let action = if replace { "Replace" } else { "Save" };
                    let (go, cancel) = buttons(ui, action, ok);
                    close = cancel;
                    if let Some((saved, replace)) = to.filter(|_| ok && (go || enter)) {
                        command = Some(Command::SavePlaylist { saved, replace });
                    }
                }
                Dialog::Rename { saved, name, focused } => {
                    ui.heading("Rename playlist");
                    let enter = name_field(ui, name, focused);
                    let new = name.trim();
                    let ok = !new.is_empty() && new != saved.name;
                    let (go, cancel) = buttons(ui, "Rename", ok);
                    close = cancel;
                    if ok && (go || enter) {
                        command = Some(Command::RenamePlaylist { saved: saved.clone(), name: new.to_string() });
                    }
                }
                Dialog::Delete(saved) => {
                    ui.heading(format!("Delete \u{201C}{}\u{201D}?", saved.name));
                    ui.label(if saved.root.is_some() {
                        "It goes from every computer that uses this library. The music stays."
                    } else {
                        "The music stays."
                    });
                    let (go, cancel) = buttons(ui, "Delete", true);
                    close = cancel;
                    if go {
                        command = Some(Command::DeletePlaylist(saved.clone()));
                    }
                }
            }
        });
        if command.is_none() && !close && !modal.should_close() {
            self.dialog = Some(dialog);
        }
        command
    }
}

pub const LIBRARY_HINT: &str =
    "Keeps playlists of its music inside this folder, so every computer that opens it has them";

/// A name being typed, given the keys when it first shows. True on Enter.
fn name_field(ui: &mut egui::Ui, name: &mut String, focused: &mut bool) -> bool {
    ui.add_space(8.0);
    let resp = ui.add(patina::dialog::text_edit(ui, name).hint_text("Name").desired_width(f32::INFINITY));
    if !std::mem::replace(focused, true) {
        resp.request_focus();
    }
    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// The dialog's action and Cancel: whether each was clicked.
fn buttons(ui: &mut egui::Ui, action: &str, enabled: bool) -> (bool, bool) {
    ui.add_space(12.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        patina::dialog::buttons(ui);
        let go = ui.add_enabled(enabled, patina::dialog::primary(ui, action)).clicked();
        (go, ui.button("Cancel").clicked())
    })
    .inner
}

fn run(job: Job) -> Option<Event> {
    let failed = |what: String| move |e: String| Event::Failed(format!("Couldn't {what}: {e}"));
    Some(match job {
        Job::Open { saved, play } => match playlist_file::load(&saved) {
            Ok(tracks) => Event::Opened { saved, play, tracks },
            Err(e) => failed(format!("open {}", saved.name))(e),
        },
        Job::Save { saved, replace, mut tracks, version } => {
            if !replace && playlist_file::taken(&saved.file) {
                let e = "there's already a playlist with that name".to_string();
                return Some(failed(format!("save {}", saved.name))(e));
            }
            let infos = read_missing_tags(&mut tracks);
            match playlist_file::save(&saved, &tracks) {
                Ok(()) => Event::Saved { saved, version, infos },
                Err(e) => failed(format!("save {}", saved.name))(e),
            }
        }
        Job::Rename { saved, name } => match playlist_file::rename(&saved, &name) {
            Ok(to) => Event::Renamed { from: saved, to },
            Err(e) => failed(format!("rename {}", saved.name))(e),
        },
        Job::Delete(saved) => match playlist_file::delete(&saved) {
            Ok(()) => Event::Deleted(saved),
            Err(e) => failed(format!("delete {}", saved.name))(e),
        },
        Job::UpdatePaths { saved, moves } => {
            let e = playlist_file::update_paths(&saved, &moves).err()?;
            failed(format!("update {}", saved.name))(e)
        }
        Job::MarkLibrary(dir) => match playlist_file::mark_library(&dir) {
            Ok(()) => Event::LibraryMarked(dir),
            Err(e) => failed("use the folder as a library".to_string())(e),
        },
        Job::Flush(done) => {
            let _ = done.send(());
            return None;
        }
    })
}

/// Fills in tracks added before their tags were read, or known only by an
/// M3U's title, as a track can't be found again without them.
fn read_missing_tags(tracks: &mut [Track]) -> Vec<(PathBuf, TrackInfo)> {
    let mut read = Vec::new();
    for track in tracks {
        if track.info.as_ref().is_some_and(|i| i.artist.is_some() && i.duration.is_some()) {
            continue;
        }
        let info = metadata::read_track_info(&track.path);
        if info != TrackInfo::default() {
            track.info = Some(info.clone());
            read.push((track.path.clone(), info));
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait<T>(mut check: impl FnMut() -> Option<T>) -> T {
        for _ in 0..500 {
            if let Some(found) = check() {
                return found;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    #[test]
    fn a_marked_library_gets_its_playlists() {
        let root = std::env::temp_dir().join(format!("unamp-playlists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut lists = Playlists::new(&egui::Context::default());
        lists.look_in([root.clone()]);
        lists.mark_library(root.clone());
        wait(|| {
            lists.poll();
            (lists.roots(None) == [root.clone()]).then_some(())
        });

        let tracks = [Track::new(root.join("Album/01.mp3"))];
        let (saved, exists) = lists.destination("Mix", &tracks, None).unwrap();
        assert_eq!((saved.root.as_ref(), exists), (Some(&root), false));
        let version = Version { list: 1, edits: 2 };
        lists.save(saved.clone(), false, tracks.to_vec(), version);
        lists.flush();
        assert!(lists.poll().iter().any(|e| matches!(e, Event::Saved { version: v, .. } if *v == version)));
        wait(|| {
            lists.poll();
            lists.all().any(|s| *s == saved).then_some(())
        });

        // The same name in another case is the same playlist to a share.
        let (again, exists) = lists.destination("mix", &tracks, None).unwrap();
        assert_eq!((again.file, exists), (saved.file.clone(), true));
        // Tracks from elsewhere: a new playlist is this machine's, the open one stays put.
        let mixed = [tracks[0].clone(), Track::new("/elsewhere/x.mp3".into())];
        assert_eq!(lists.destination("New", &mixed, None).unwrap().0.root, None);
        assert_eq!(lists.destination("Mix", &mixed, Some(&saved)).unwrap(), (saved.clone(), true));

        lists.save(saved, false, tracks.to_vec(), version);
        lists.flush();
        assert!(lists.poll().iter().any(|e| matches!(e, Event::Failed(_))), "won't replace unasked");
        let _ = std::fs::remove_dir_all(&root);
    }
}
