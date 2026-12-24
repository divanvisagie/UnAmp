use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::classic::{self, ClassicSkin};
use crate::command::{Command, PlaylistAction, QueueAction, Window, with_queue_marker};
use crate::config::{AppConfig, ListTab, Repeat};
use crate::display;
use crate::duplicates;
use crate::eq::{self, EqParams, EqSnapshot};
use crate::eq_profiles::{self, Profiles};
use crate::finder::Finder;
use crate::layout::{self, Snapper};
use crate::library::{self, Library, Track, TrackAction};
use crate::metadata::{self, TrackInfo};
use crate::mpris::{self, Mpris};
use crate::panes::{self, Item, Panes};
use crate::player::{Engine, PlayState};
use crate::playlist::Playlist;
use crate::playlist_file::Saved;
use crate::playlists::{self, Playlists};
use crate::queue::Queue;
use crate::reorder::{DragList, Reorder};
use crate::screenshot::{self, Screenshot};
use crate::session;
use crate::skin::{self, Palette, Skin};
use crate::song_window::SongWindow;
use crate::track_list;
use crate::visualizer::Visualizer;
use crate::waveform::{self, WaveColors, Waveforms};
use patina::dropdown::Dropdown;
use patina::frame::{self, TitleBar};
use patina::menu::{Entry, Menus, Role};
use patina::pane_tabs::{PaneTabAction, PaneTabs};
use patina::panes::{Dir, PaneArea};

const SIDEBAR_WIDTH: f32 = 200.0;
const ART_SIZE: f32 = 132.0;
/// Width of the player and equalizer windows' contents, so the classic
/// stack (player, equalizer, playlist) lines up.
const STACK_WIDTH: f32 = 540.0;
/// Height of the equalizer's response curve, at least.
const EQ_CURVE_HEIGHT: f32 = 56.0;
/// The least room the player and equalizer are drawn in; a smaller pane
/// scrolls.
const PLAYER_MIN_WIDTH: f32 = 530.0;
/// The equalizer's height without its curve.
const EQ_CONTROLS_HEIGHT: f32 = 200.0;
/// Space between tiles in the tiled layout.
const TILE_GAP: f32 = 8.0;
/// The narrowest the tiled Media Library and Waveform go: below it they're
/// hidden, not closed, and come back when the window is widened.
const LIBRARY_MIN_WIDTH: f32 = 420.0;
/// The window's least height, except with panes.
const MIN_HEIGHT: f32 = 600.0;
/// How far the arrow keys seek.
const SEEK_STEP_SECS: f64 = 5.0;
/// Id of the Media Library's search box, so Ctrl+F can focus it.
const SEARCH_BOX: &str = "library_search";

/// Fresh tags and cover for the now-playing track, read off the UI thread.
struct NowPlayingResult {
    generation: u64,
    path: PathBuf,
    info: TrackInfo,
    art: Option<image::RgbaImage>,
    /// `file://` URL of the art in UnAmp's cache, for media controls.
    art_url: Option<String>,
}

pub struct UnAmpApp {
    config: AppConfig,
    /// The tiled layout, except with a classic skin.
    panes: Panes,
    /// The panes haven't been shown yet, ever: they start with the waveform.
    first_panes: bool,
    /// Parts hidden for lack of room.
    hidden_panes: Vec<Item>,
    /// The last rearranged panes whose dividers were dragged.
    resized_panes: Option<patina::panes::Node>,
    /// A part to bring to the front of its pane on the next frame.
    reveal: Option<Item>,
    library: Library,
    /// What's playing and what plays next.
    queue: Queue,
    /// The saved playlist the queue was filled from, whose moved tracks are
    /// updated too.
    playing_from: Option<Saved>,
    /// The playlist being edited, which playing doesn't touch (ADR-0036).
    playlist: Playlist,
    /// Songs already in it that someone is adding again.
    duplicates: Option<duplicates::Asking>,
    /// Saved playlists (ADR-0027).
    playlists: Playlists,
    /// Looks for tracks whose files have moved.
    finder: Finder,
    /// A track to play once `finder` says where it is.
    awaiting: Option<PathBuf>,
    /// The current track came up by itself, so if it's gone the next one plays.
    started_auto: bool,
    /// Queue and playlist revisions last written to disk.
    saved_revision: (u64, u64),
    /// Why the last save of the playlist/queue failed, shown in the status bar.
    session_error: Option<String>,
    engine: Engine,
    visualizer: Visualizer,
    waveforms: Waveforms,
    eq: Arc<EqParams>,
    eq_profiles: Profiles,
    /// Why `eq.toml` couldn't be read or written, shown in the status bar.
    eq_profiles_error: Option<String>,
    skins: Vec<Skin>,
    /// Problems loading skin files, shown in the Skins menu.
    skin_errors: Vec<String>,
    /// Result of the last "Copy built-in skins to folder", shown in the menu.
    skin_notice: Option<String>,
    palette: Palette,
    /// The theme `palette` and the window frame were last set up for; the
    /// Default skin follows the system's. `None` until the first frame.
    frame_theme: Option<egui::Theme>,
    /// Bitmaps for the Player/EQ/Playlist when the skin has a `classic` file.
    classic: Option<ClassicSkin>,
    now_info: Option<TrackInfo>,
    art: Option<egui::TextureHandle>,
    song_window: SongWindow,
    /// The window last pressed in, whose drags are its own to end.
    pressed_in: egui::ViewportId,
    art_url: Option<String>,
    /// Bumped per started track; MPRIS identifies tracks by it.
    track_serial: u64,
    mpris: Mpris,
    /// Grid snapping for the floating windows.
    snapper: Snapper,
    /// Set in screenshot mode (`make screenshot`).
    screenshot: Option<Screenshot>,
    art_generation: u64,
    art_tx: mpsc::Sender<NowPlayingResult>,
    art_rx: mpsc::Receiver<NowPlayingResult>,
    /// Drag-to-reorder state shared by the playlist and up-next lists.
    reorder: Reorder,
    /// Seek-bar position while the handle is being dragged.
    seek_drag: Option<f32>,
    window_title: String,
    /// The least window size last asked of the window manager, so it's
    /// asked again only when it changes.
    min_size: Option<egui::Vec2>,
}

impl UnAmpApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: AppConfig) -> Self {
        // Square corners, border and edges while maximised or full screen,
        // as GNOME does; Patina keeps them rounded unless asked (0.1.17).
        frame::set_square_when_maximised(&cc.egui_ctx, true);
        let library = Library::new(config.browse_path.clone(), &cc.egui_ctx);
        let legacy = dirs::data_dir().map(|d| d.join("unamp"));
        let (session, session_error) = match session::dir()
            .map(|dir| session::load(&dir, legacy.as_deref()))
            .unwrap_or_else(|| Ok(Default::default()))
        {
            Ok(session) => (session, None),
            Err(e) => (Default::default(), Some(format!("Couldn't restore the playlist: {e}"))),
        };
        let queue = Queue::restore(session.queue);
        let playlist = Playlist::restore(session.playlist, session.opened);
        let saved_revision = (queue.revision(), playlist.revision());
        let eq = EqParams::new(config.eq_enabled, config.eq_preamp, config.eq_bands);
        let engine = Engine::new(effective_volume(&config), Arc::clone(&eq));
        let (eq_profiles, eq_profiles_error) = match Profiles::load() {
            Ok(profiles) => (profiles, None),
            Err(e) => (Profiles::default(), Some(e)),
        };
        let visualizer = Visualizer::new(engine.tap());
        let (art_tx, art_rx) = mpsc::channel();
        let mut config = config;
        config.skin = skin::current_name(&config.skin).to_string();
        let (skins, mut skin_errors) = skin::load_all();
        let current = skins
            .iter()
            .find(|s| s.name == config.skin)
            .cloned()
            .unwrap_or_else(Skin::default_skin);
        let palette = skin::apply(&current, &cc.egui_ctx);
        let screenshot = Screenshot::from_env();
        patina::appearance::watch(&cc.egui_ctx);
        let classic = load_classic(&current, &cc.egui_ctx, &mut skin_errors);
        let panes = config.panes.as_ref().map_or_else(panes::default_panes, panes::restore);
        Self {
            first_panes: config.panes.is_none(),
            hidden_panes: Vec::new(),
            resized_panes: None,
            config,
            panes,
            reveal: None,
            library,
            queue,
            playing_from: None,
            playlist,
            duplicates: None,
            playlists: Playlists::new(&cc.egui_ctx),
            finder: Finder::default(),
            awaiting: None,
            started_auto: false,
            saved_revision,
            session_error,
            engine,
            visualizer,
            waveforms: Waveforms::default(),
            eq,
            eq_profiles,
            eq_profiles_error,
            skins,
            skin_errors,
            skin_notice: None,
            palette,
            frame_theme: None,
            classic,
            now_info: None,
            art: None,
            song_window: SongWindow::new(crate::build_window_icon()),
            pressed_in: egui::ViewportId::ROOT,
            art_url: None,
            track_serial: 0,
            mpris: Mpris::start(&cc.egui_ctx, screenshot.is_none()),
            screenshot,
            snapper: Snapper::default(),
            art_generation: 0,
            art_tx,
            art_rx,
            reorder: Reorder::default(),
            seek_drag: None,
            window_title: String::new(),
            min_size: None,
        }
    }

    /// Looks for the queue's and playlist's tracks that aren't where they
    /// were, starting with the library that `near` is in.
    fn find_tracks(&mut self, near: Option<&Path>, ctx: &egui::Context) {
        let roots = self.playlists.roots(near);
        let tracks = [self.queue.tracks(), self.playlist.tracks()].concat();
        self.finder.start(tracks, roots, ctx);
    }

    /// The current track's file isn't there: play it from wherever it's
    /// moved to. The whole queue is looked for at once, so the library is
    /// walked at most once for it.
    fn track_not_found(&mut self, path: PathBuf, ctx: &egui::Context) {
        let Some(track) = self.queue.now_playing().cloned() else {
            return;
        };
        if track.path != path {
            // Found while the old path was being opened.
            let auto = self.started_auto;
            self.start_track(track, ctx);
            self.started_auto = auto;
            return;
        }
        if track.missing && self.started_auto {
            self.give_up_on(&path, ctx);
            return;
        }
        if !self.finder.is_looking_for(&path) {
            let root = self.playing_from.as_ref().and_then(|s| s.root.clone());
            self.find_tracks(Some(root.as_deref().unwrap_or(&path)), ctx);
        } else if self.finder.is_walking() && self.started_auto {
            self.give_up_on(&path, ctx);
            return;
        }
        self.awaiting = Some(path);
    }

    /// Carries on without a track, unless it was picked by hand.
    fn give_up_on(&mut self, path: &Path, ctx: &egui::Context) {
        self.awaiting = None;
        // With nothing left to find, stop rather than go round in circles.
        let more = self.queue.tracks().iter().any(|t| !t.missing);
        if self.started_auto && more {
            // Not as the end of a track, or Repeat One would try it for ever.
            self.next(false, ctx);
            self.started_auto = true;
        } else {
            self.engine.error = Some(format!("Not found: {}", metadata::file_stem(path)));
        }
    }

    fn poll_finder(&mut self, ctx: &egui::Context) {
        for found in self.finder.poll() {
            self.queue.apply_found(&found);
            self.playlist.apply_found(&found);
            if !found.moves.is_empty() {
                let opened = self.playlist.opened().map(|o| &o.saved);
                let playing = self.playing_from.as_ref().filter(|p| opened.is_none_or(|o| o.file != p.file));
                for saved in opened.into_iter().chain(playing) {
                    self.playlists.update_paths(saved.clone(), found.moves.clone());
                }
            }
            let Some(path) = self.awaiting.clone() else {
                continue;
            };
            if found.moves.contains_key(&path) || found.present.contains(&path) {
                if let Some(track) = self.queue.now_playing().cloned() {
                    let auto = self.started_auto;
                    self.start_track(track, ctx);
                    self.started_auto = auto;
                }
            } else if found.missing.contains(&path) || self.started_auto {
                // Still being looked for counts too, if it came up by
                // itself: walking a big library is a long silence.
                self.give_up_on(&path, ctx);
            }
        }
    }

    fn poll_playlists(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.library.places_changed) {
            let known = self.config.libraries.iter().cloned();
            self.playlists.look_in(self.library.library_candidates().chain(known));
        }
        for event in self.playlists.poll() {
            match event {
                playlists::Event::Opened { saved, play, tracks } => {
                    let root = saved.root.clone();
                    if play {
                        self.play_tracks(tracks, 0, Some(saved), ctx);
                        self.started_auto = true;
                    } else {
                        self.playlist.open(saved, tracks);
                        self.config.list_tab = ListTab::Playlist;
                        self.config.show_playlist = true;
                        self.reveal = Some(Item::Playlist);
                    }
                    self.find_tracks(root.as_deref(), ctx);
                }
                playlists::Event::Saved { saved, version, infos } => {
                    self.playlist.saved(saved, version);
                    for (path, info) in infos {
                        self.queue.set_info(&path, &info);
                        self.playlist.set_info(&path, &info);
                    }
                }
                playlists::Event::Renamed { from, to } => self.playlist.saved_moved(&from, Some(to)),
                playlists::Event::Deleted(saved) => self.playlist.saved_moved(&saved, None),
                playlists::Event::LibraryMarked(dir) => {
                    if !self.config.libraries.contains(&dir) {
                        self.config.libraries.push(dir);
                    }
                }
                playlists::Event::Failed(_) => {}
            }
        }
        // Remembered, as one that isn't a sidebar location is otherwise only
        // looked in while a folder inside it is open.
        for root in self.playlists.roots(None) {
            if !self.config.libraries.contains(&root) {
                self.config.libraries.push(root);
            }
        }
    }

    fn save_playlist(&mut self, saved: Saved, replace: bool) {
        let tracks = self.playlist.tracks().to_vec();
        self.playlists.save(saved, replace, tracks, self.playlist.version());
    }

    fn start_track(&mut self, track: Track, ctx: &egui::Context) {
        self.awaiting = None;
        self.started_auto = false;
        self.engine.play(track.path.clone(), track.duration(), ctx);
        self.now_info = track.info.clone();
        self.track_serial += 1;
        self.art = None;
        self.art_url = None;

        // The playlist's copy of the tags may predate the folder's tag
        // reader finishing, so always read them fresh alongside the cover.
        self.art_generation += 1;
        let generation = self.art_generation;
        let tx = self.art_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let info = metadata::read_track_info(&track.path);
            let bytes = metadata::album_art_bytes(&track.path);
            let art = bytes.as_deref().and_then(metadata::decode_art);
            let art_url = bytes
                .as_deref()
                .filter(|_| art.is_some())
                .and_then(metadata::cache_art)
                .map(|p| mpris::file_url(&p));
            let _ = tx.send(NowPlayingResult {
                generation,
                path: track.path,
                info,
                art,
                art_url,
            });
            ctx.request_repaint();
        });
    }

    fn poll_now_playing(&mut self, ctx: &egui::Context) {
        while let Ok(NowPlayingResult {
            generation,
            path,
            info,
            art,
            art_url,
        }) = self.art_rx.try_recv()
        {
            if generation != self.art_generation {
                continue;
            }
            // No tags at all may just mean the file has moved.
            if info != TrackInfo::default() {
                self.queue.set_info(&path, &info);
                self.playlist.set_info(&path, &info);
                self.now_info = Some(info);
            }
            self.art_url = art_url;
            self.art = art.map(|img| metadata::art_texture(ctx, &img));
        }
    }

    /// Fills the queue with `tracks` and plays them from `start`.
    fn play_tracks(&mut self, tracks: Vec<Track>, start: usize, from: Option<Saved>, ctx: &egui::Context) {
        self.queue.replace(tracks, start);
        self.playing_from = from;
        if let Some(track) = self.queue.now_playing().cloned() {
            self.start_track(track, ctx);
        }
    }

    /// Plays what the library is showing (the folder, or search results),
    /// starting at `index`.
    fn play_from_folder(&mut self, index: usize, ctx: &egui::Context) {
        self.play_tracks(self.library.visible_tracks().to_vec(), index, None, ctx);
    }

    /// Plays the playlist being edited, starting at `index`.
    fn play_playlist(&mut self, index: usize, ctx: &egui::Context) {
        let from = self.playlist.opened().map(|o| o.saved.clone());
        self.play_tracks(self.playlist.tracks().to_vec(), index, from, ctx);
    }

    fn next(&mut self, auto: bool, ctx: &egui::Context) {
        let next = self
            .queue
            .advance(self.config.shuffle, self.config.repeat, auto)
            .cloned();
        match next {
            Some(track) => {
                self.start_track(track, ctx);
                self.started_auto = auto;
            }
            None => {
                self.awaiting = None;
                self.engine.stop();
            }
        }
    }

    fn previous(&mut self, ctx: &egui::Context) {
        // Like most players: restart the track unless we're near its start.
        if self.engine.position() > Duration::from_secs(3) {
            self.engine.seek(Duration::ZERO);
            return;
        }
        if let Some(track) = self.queue.back().cloned() {
            self.start_track(track, ctx);
        }
    }

    /// Play button: resume, restart the current track, or start the queue
    /// (or, with nothing in it, the playlist or else the open folder).
    fn play(&mut self, ctx: &egui::Context) {
        match self.engine.state() {
            PlayState::Paused => self.engine.toggle_pause(),
            PlayState::Playing => self.engine.seek(Duration::ZERO),
            PlayState::Loading => {}
            PlayState::Stopped => {
                if let Some(track) = self.queue.now_playing().cloned() {
                    self.start_track(track, ctx);
                } else if !self.queue.tracks().is_empty() {
                    self.next(false, ctx);
                } else if !self.playlist.tracks().is_empty() {
                    self.play_playlist(0, ctx);
                } else if !self.library.tracks.is_empty() {
                    self.play_from_folder(0, ctx);
                }
            }
        }
    }

    /// Carries out a command. Every front end goes through here: the
    /// regular windows, classic skins, keyboard shortcuts and MPRIS.
    fn apply(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::Previous => self.previous(ctx),
            Command::Play => self.play(ctx),
            Command::TogglePause => self.engine.toggle_pause(),
            Command::Stop => {
                self.awaiting = None;
                self.engine.stop();
            }
            Command::Next => self.next(false, ctx),
            Command::SeekTo(pos) => self.engine.seek(pos),
            Command::SeekBy(secs) => {
                let target = self.engine.position().as_secs_f64() + secs;
                self.engine.seek(Duration::from_secs_f64(target.max(0.0)));
            }
            Command::SetVolume(volume) => {
                self.config.volume = volume.clamp(0.0, 1.0);
                self.config.muted = false;
                self.apply_volume();
            }
            Command::ToggleMute => {
                self.config.muted = !self.config.muted;
                self.apply_volume();
            }
            Command::ToggleShuffle => self.config.shuffle = !self.config.shuffle,
            Command::SetShuffle(on) => self.config.shuffle = on,
            Command::CycleRepeat => self.config.repeat = self.config.repeat.next(),
            Command::SetRepeat(repeat) => self.config.repeat = repeat,
            Command::SetEq(snap) => {
                self.eq.set(snap);
                self.config.eq_enabled = snap.enabled;
                self.config.eq_preamp = snap.preamp;
                self.config.eq_bands = snap.gains;
            }
            Command::SetEqProfile(name) => self.config.eq_profile = name,
            Command::SaveEqProfile(name) => {
                self.eq_profiles.insert(name.clone(), &self.eq.snapshot());
                self.config.eq_profile = Some(name);
                self.eq_profiles_error = self.eq_profiles.save().err();
            }
            Command::RenameEqProfile { from, to } => {
                if self.eq_profiles.rename(&from, to.clone())
                    && self.config.eq_profile.as_deref() == Some(from.as_str())
                {
                    self.config.eq_profile = Some(to);
                }
                self.eq_profiles_error = self.eq_profiles.save().err();
            }
            Command::DeleteEqProfile(name) => {
                self.eq_profiles.remove(&name);
                if self.config.eq_profile.as_deref() == Some(name.as_str()) {
                    self.config.eq_profile = None;
                }
                self.eq_profiles_error = self.eq_profiles.save().err();
            }
            Command::ToggleRemaining => self.config.show_remaining = !self.config.show_remaining,
            Command::OpenWindow(w) => *self.window_open(w) = true,
            Command::CloseWindow(w) => *self.window_open(w) = false,
            Command::ToggleWindow(w) => match self.behind_another_tab(w) {
                Some(item) => self.reveal = Some(item),
                None => {
                    let open = self.window_open(w);
                    *open = !*open;
                }
            },
            Command::Playlist(action) => self.apply_playlist_action(action, ctx),
            Command::Queue(action) => self.apply_queue_action(action, ctx),
            Command::OpenPlaylist(saved) => self.playlists.open(saved, false),
            Command::PlayPlaylist(saved) => self.playlists.open(saved, true),
            Command::SaveOpenPlaylist => match self.playlist.opened() {
                _ if self.playlist.tracks().is_empty() => {}
                Some(opened) => self.save_playlist(opened.saved.clone(), true),
                None => self.playlists.ask_name(None),
            },
            Command::SavePlaylistAs => {
                self.playlists.ask_name(self.playlist.opened().map(|o| &o.saved));
            }
            Command::SavePlaylist { saved, replace } => self.save_playlist(saved, replace),
            Command::RenamePlaylist { saved, name } => self.playlists.rename(saved, name),
            Command::DeletePlaylist(saved) => self.playlists.delete(saved),
            Command::UseAsLibrary(dir) => self.playlists.mark_library(dir),
            Command::ShowInfo(song) => self.song_window.open(ctx, Some(song)),
            Command::Minimize => patina::frame::minimise_window(ctx),
            Command::Raise => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn window_open(&mut self, window: Window) -> &mut bool {
        match window {
            Window::Player => &mut self.config.show_player,
            Window::Equalizer => &mut self.config.show_equalizer,
            Window::Playlist => &mut self.config.show_playlist,
            Window::Library => &mut self.config.show_library,
            Window::Waveform => &mut self.config.show_waveform,
        }
    }

    /// Sends the volume to the engine, as silence while muted.
    fn apply_volume(&self) {
        self.engine.set_volume(effective_volume(&self.config));
    }

    /// Keys that aren't a menu item's, which the menus handle.
    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            self.config.show_library = true;
            self.reveal = Some(Item::Library);
            ctx.memory_mut(|m| m.request_focus(egui::Id::new(SEARCH_BOX)));
        }
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        // Winamp's bottom row: Z prev, X play, C pause, V stop, B next.
        let keys = [
            (egui::Key::Z, Command::Previous),
            (egui::Key::X, Command::Play),
            (egui::Key::C, Command::TogglePause),
            (egui::Key::Space, Command::TogglePause),
            (egui::Key::V, Command::Stop),
            (egui::Key::B, Command::Next),
            (egui::Key::M, Command::ToggleMute),
            (egui::Key::ArrowRight, Command::SeekBy(SEEK_STEP_SECS)),
            (egui::Key::ArrowLeft, Command::SeekBy(-SEEK_STEP_SECS)),
        ];
        for (key, command) in keys {
            if pressed(key) {
                self.apply(command, ctx);
            }
        }
    }

    fn now_playing_title(&self) -> Option<String> {
        let path = self.engine.current()?;
        let title = match &self.now_info {
            Some(info) => info.display_title(path),
            None => metadata::file_stem(path),
        };
        // Its place in the queue, unless that's been cleared or refilled.
        let number = self
            .queue
            .current()
            .filter(|_| self.queue.now_playing().is_some_and(|t| t.path == path))
            .map(|i| format!("{}. ", i + 1))
            .unwrap_or_default();
        let length = self
            .engine
            .duration()
            .map(|d| format!(" ({})", metadata::format_duration(d)))
            .unwrap_or_default();
        Some(format!("{number}{title}{length}"))
    }

    fn update_window_title(&mut self, ctx: &egui::Context) {
        let title = match (self.engine.state(), self.engine.current()) {
            (PlayState::Stopped, _) | (_, None) => "UnAmp".to_string(),
            (_, Some(path)) => {
                let name = self
                    .now_info
                    .as_ref()
                    .map(|i| i.display_title(path))
                    .unwrap_or_else(|| metadata::file_stem(path));
                format!("{name} - UnAmp")
            }
        };
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    /// `height` is the room it has: the cover and spectrum grow to fill it,
    /// with the seek bar and buttons at the bottom. Without it they're the
    /// size they are in the floating window.
    fn show_player(&mut self, ui: &mut egui::Ui, height: Option<f32>) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            // As big as fits, leaving the controls beside it the width they need.
            let beside = PLAYER_MIN_WIDTH - ART_SIZE;
            let art = height.map_or(ART_SIZE, |h| (h - 1.0).min(ui.available_width() - beside).max(ART_SIZE));
            let cover = self.show_art(ui, art);
            if self.engine.current().is_some() {
                let cover = cover.on_hover_text("Double-click for song info");
                if cover.interact(egui::Sense::click()).double_clicked() {
                    self.song_window.open(&ctx, None);
                }
            }
            ui.vertical(|ui| {
                // What's left over, going by the last frame's height without it.
                let key = ui.id().with("player_height");
                let natural = ui.data(|d| d.get_temp::<f32>(key));
                let spare = height.zip(natural).map_or(0.0, |(h, n)| (h - n - 1.0).max(0.0));
                let title = self
                    .now_playing_title()
                    .unwrap_or_else(|| "Player".to_string());
                marquee(
                    ui,
                    &title,
                    self.engine.state() == PlayState::Playing,
                    self.palette.title,
                );
                ui.add_space(2.0);

                ui.horizontal_top(|ui| {
                    // The main window's classic EQ / PL toggles, plus the library.
                    let toggles = [
                        (Window::Equalizer, "EQ", "Equalizer"),
                        (Window::Playlist, "PL", "Playlist"),
                        (Window::Library, "ML", "Media Library"),
                    ];
                    let width = |ui: &egui::Ui, text: &str, style: egui::TextStyle| {
                        let font = style.resolve(ui.style());
                        ui.painter().layout_no_wrap(text.to_string(), font, egui::Color32::WHITE).size().x
                    };
                    // All as wide as the widest, whatever the skin's font and padding.
                    let widest = toggles
                        .iter()
                        .map(|(_, label, _)| width(ui, label, egui::TextStyle::Button))
                        .fold(0.0, f32::max);
                    let button_width = (widest + 2.0 * ui.spacing().button_padding.x).ceil();
                    // Room for the longest bitrate, so nothing moves between tracks.
                    let info_width = width(ui, "0000 kbps", egui::TextStyle::Small).ceil();
                    let gap = 10.0;
                    let right = ui.max_rect().right();

                    self.show_time(ui);
                    ui.add_space(6.0);
                    // The spectrum gives way to what's beside it.
                    let info_left = right - button_width - gap - info_width;
                    let room = (info_left - gap - ui.cursor().left()).max(80.0);
                    let spectrum = match height {
                        // Down to the bottom of the buttons, and all that's spare.
                        Some(_) => egui::vec2(room, 3.0 * ui.spacing().interact_size.y + 4.0 + spare),
                        None => egui::vec2(room.min(176.0), 48.0),
                    };
                    self.visualizer
                        .show(ui, spectrum, &self.palette)
                        .on_hover_text("Spectrum analyzer");
                    ui.add_space(gap - ui.spacing().item_spacing.x);
                    self.show_stream_info(ui);
                    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        for (window, label, hint) in toggles {
                            let open = *self.window_open(window);
                            let size = egui::vec2(button_width, ui.spacing().interact_size.y);
                            // Open, but there's no room for it.
                            let hidden = self.in_panes()
                                && open
                                && window_items(window)
                                    .iter()
                                    .all(|i| self.hidden_panes.contains(i) || !self.panes.contains(*i));
                            ui.add_enabled_ui(!hidden, |ui| {
                                if ui
                                    .add_sized(size, egui::Button::selectable(open && !hidden, label))
                                    .on_hover_text(hint)
                                    .on_disabled_hover_text(format!("{hint}: make the window bigger to see it"))
                                    .clicked()
                                {
                                    self.apply(Command::ToggleWindow(window), &ctx);
                                }
                            });
                        }
                    });
                });
                ui.add_space(4.0);
                self.show_seek_bar(ui);
                ui.add_space(4.0);
                self.show_transport(ui, &ctx);
                let now = ui.min_rect().height() - spare;
                if height.is_some() && natural.is_none_or(|n| (n - now).abs() > 0.5) {
                    ui.data_mut(|d| d.insert_temp(key, now));
                    ctx.request_repaint();
                }
            });
        });
    }

    fn show_art(&self, ui: &mut egui::Ui, edge: f32) -> egui::Response {
        let size = egui::vec2(edge, edge);
        match &self.art {
            Some(tex) => {
                let img_size = tex.size_vec2();
                let scale = (edge / img_size.x).min(edge / img_size.y);
                let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
                let draw = egui::Rect::from_center_size(rect.center(), img_size * scale);
                ui.painter().image(
                    tex.id(),
                    draw,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
                resp
            }
            None => {
                let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
                let visuals = ui.visuals();
                ui.painter().rect_filled(
                    rect,
                    visuals.widgets.inactive.corner_radius,
                    visuals.extreme_bg_color,
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "\u{1F3B5}",
                    egui::FontId::proportional(edge * 0.36),
                    visuals.weak_text_color(),
                );
                resp
            }
        }
    }

    fn show_time(&mut self, ui: &mut egui::Ui) {
        let shown = display::time_display(
            self.engine.state(),
            self.engine.position(),
            self.engine.duration(),
            self.config.show_remaining,
            ui.input(|i| i.time),
        );
        let (text, color) = match shown {
            display::TimeDisplay::Blank => ("  :  ".to_string(), self.palette.time),
            // Same width as the digits, drawn invisible, so nothing shifts.
            display::TimeDisplay::BlinkOff => ("  :  ".to_string(), egui::Color32::TRANSPARENT),
            display::TimeDisplay::Shown { negative, time } => {
                let sign = if negative { "-" } else { " " };
                (
                    format!("{sign}{}", metadata::format_duration(time)),
                    self.palette.time,
                )
            }
        };
        let resp = ui
            .add(
                egui::Label::new(
                    egui::RichText::new(format!("{text:>7}"))
                        .font(egui::FontId::monospace(30.0))
                        .color(color),
                )
                .sense(egui::Sense::click()),
            )
            .on_hover_text("Click to toggle elapsed / remaining");
        if resp.clicked() {
            let ctx = ui.ctx().clone();
            self.apply(Command::ToggleRemaining, &ctx);
        }
    }

    fn show_stream_info(&self, ui: &mut egui::Ui) {
        let Some(info) = self
            .now_info
            .as_ref()
            .filter(|_| self.engine.current().is_some())
        else {
            return;
        };
        ui.vertical(|ui| {
            let small = |ui: &mut egui::Ui, s: String| {
                ui.label(egui::RichText::new(s).monospace().small().weak());
            };
            if let Some(kbps) = info.bitrate_kbps {
                small(ui, format!("{kbps} kbps"));
            }
            if let Some(rate) = info.sample_rate {
                small(ui, format!("{} kHz", rate / 1000));
            }
            match info.channels {
                Some(1) => small(ui, "mono".into()),
                Some(2) => small(ui, "stereo".into()),
                Some(n) => small(ui, format!("{n} ch")),
                None => {}
            }
        });
    }

    fn show_seek_bar(&mut self, ui: &mut egui::Ui) {
        let height = 14.0;
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::click_and_drag(),
        );
        let duration = self.engine.duration().filter(|d| !d.is_zero());
        let fraction_at = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);

        if let Some(total) = duration {
            let pointer = resp.interact_pointer_pos().map(|p| fraction_at(p.x));
            if let Some(f) = display::seek_drag(&resp, pointer, &mut self.seek_drag) {
                let ctx = ui.ctx().clone();
                self.apply(Command::SeekTo(total.mul_f32(f)), &ctx);
            }
        }
        let fraction = display::seek_fraction(self.seek_drag, self.engine.position(), duration);

        let visuals = ui.visuals();
        let track = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 4.0));
        ui.painter().rect_filled(
            track,
            visuals.widgets.inactive.corner_radius,
            visuals.extreme_bg_color,
        );
        if duration.is_some() {
            let filled = egui::Rect::from_min_max(
                track.min,
                egui::pos2(track.left() + track.width() * fraction, track.max.y),
            );
            ui.painter().rect_filled(
                filled,
                visuals.widgets.inactive.corner_radius,
                visuals.selection.bg_fill,
            );
            // Keep the handle inside the bar at either end.
            let handle_w = 24.0;
            let handle_x = rect.left() + handle_w / 2.0 + (rect.width() - handle_w) * fraction;
            let handle = egui::Rect::from_center_size(
                egui::pos2(handle_x, rect.center().y),
                egui::vec2(handle_w, height - 2.0),
            );
            let style = if resp.hovered() || resp.dragged() {
                &visuals.widgets.hovered
            } else {
                &visuals.widgets.inactive
            };
            ui.painter()
                .rect_filled(handle, style.corner_radius, style.bg_fill);
            ui.painter().rect_stroke(
                handle,
                style.corner_radius,
                style.bg_stroke,
                egui::StrokeKind::Inside,
            );

            if let (Some(total), Some(hover)) = (duration, resp.hover_pos()) {
                resp.on_hover_text_at_pointer(metadata::format_duration(
                    total.mul_f32(fraction_at(hover.x)),
                ));
            }
        }
    }

    fn show_transport(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let big = |s: &str| egui::RichText::new(s).size(16.0);
            let buttons = [
                ("\u{23EE}", "Previous (Z)", Command::Previous),
                ("\u{25B6}", "Play (X)", Command::Play),
                ("\u{23F8}", "Pause (C)", Command::TogglePause),
                ("\u{23F9}", "Stop (V)", Command::Stop),
                ("\u{23ED}", "Next (B)", Command::Next),
            ];
            for (icon, hint, command) in buttons {
                if ui.button(big(icon)).on_hover_text(hint).clicked() {
                    self.apply(command, ctx);
                }
            }
            ui.separator();
            let mut shuffle = self.config.shuffle;
            if ui
                .toggle_value(&mut shuffle, big("\u{1F500}"))
                .on_hover_text(if self.config.shuffle {
                    "Shuffle: on"
                } else {
                    "Shuffle: off"
                })
                .clicked()
            {
                self.apply(Command::ToggleShuffle, ctx);
            }
            let (icon, label) = match self.config.repeat {
                Repeat::Off => ("\u{1F501}", "Repeat: off"),
                Repeat::All => ("\u{1F501}", "Repeat: all"),
                Repeat::One => ("\u{1F502}", "Repeat: one"),
            };
            if ui
                .selectable_label(self.config.repeat != Repeat::Off, big(icon))
                .on_hover_text(format!("{label} (click to cycle)"))
                .clicked()
            {
                self.apply(Command::CycleRepeat, ctx);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Leaves room for the mute button, whatever the skin's padding.
                ui.spacing_mut().slider_width = (ui.available_width() - 36.0).clamp(30.0, 90.0);
                // Muted shows as 0; the level underneath is kept for unmuting.
                let mut shown = effective_volume(&self.config);
                let resp = ui.add(
                    egui::Slider::new(&mut shown, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if resp.changed() {
                    self.apply(Command::SetVolume(shown), ctx);
                }
                resp.on_hover_text(if self.config.muted {
                    format!("Muted (unmutes to {:.0}%)", self.config.volume * 100.0)
                } else {
                    format!("Volume {:.0}%", self.config.volume * 100.0)
                });
                let speaker = ui
                    .add(egui::Button::new(speaker_icon(&self.config)).frame(false))
                    .on_hover_text(if self.config.muted {
                        "Unmute (M)"
                    } else {
                        "Mute (M)"
                    });
                if speaker.clicked() {
                    self.apply(Command::ToggleMute, ctx);
                }
            });
        });
    }

    fn show_library(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let opened = self.playlist.opened().map(|o| o.saved.clone());
        let folder = self.library.open_folder().map(Path::to_path_buf);
        let mut command = None;
        egui::Panel::left("library_sidebar")
            .resizable(true)
            .default_size(SIDEBAR_WIDTH)
            .min_size(140.0)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                right: 8,
                ..Default::default()
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let playlists = &mut self.playlists;
                        let library = self.library.show_sidebar(ui, |ui| {
                            command = playlists.show_sidebar(ui, opened.as_ref(), folder.as_deref());
                        });
                        if let Some(folder) = library {
                            command = Some(Command::UseAsLibrary(folder));
                        }
                    });
            });
        if let Some(command) = command {
            self.apply(command, ctx);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: 8,
                ..Default::default()
            }))
            .show(ui, |ui| self.show_folder_view(ui, ctx));
    }

    fn show_search_bar(&mut self, ui: &mut egui::Ui) {
        let now = ui.input(|i| i.time);
        let search = &mut self.library.search;
        let active = search.is_active();
        // Right to left, so the clear button takes its width first and the
        // box fills exactly what's left (a guessed width made the resizable
        // window grow a few pixels every frame).
        // (Inside a horizontal row so the layout only takes one line.)
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if active
                    && ui
                        .button("\u{2716}")
                        .on_hover_text("Clear search (Esc)")
                        .clicked()
                {
                    search.clear();
                }
                let hint = format!(
                    "\u{1F50D} Search {}",
                    self.library.tree.root_label()
                );
                let edit = patina::dialog::text_edit(ui, &mut search.query)
                    .id(egui::Id::new(SEARCH_BOX))
                    .hint_text(hint)
                    .desired_width(ui.available_width());
                let resp = ui.add(edit);
                patina::dialog::shortcut_hint(ui, &resp, search.query.is_empty(), "Ctrl+F");
                if resp.changed() {
                    search.edited(now);
                }
                if resp.lost_focus() {
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        search.submit();
                    } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        search.clear();
                    }
                }
            })
        });
    }

    fn show_folder_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.show_search_bar(ui);
        ui.add_space(4.0);
        let searching = self.library.search.is_active();

        ui.horizontal(|ui| {
            if searching {
                ui.label(
                    egui::RichText::new(format!("In {}", self.library.tree.root_label()))
                        .strong()
                        .size(16.0),
                );
            } else if let Some(title) = self.library.network_title() {
                ui.label(egui::RichText::new(title).strong().size(16.0));
            } else {
                let name = self
                    .library
                    .current_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.library.current_dir.display().to_string());
                ui.label(egui::RichText::new(name).strong().size(16.0));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let has_tracks = !self.library.visible_tracks().is_empty();
                let what = if searching { "results" } else { "folder" };
                ui.add_enabled_ui(has_tracks, |ui| {
                    Dropdown::new("add_tracks", format!("Add {what}")).show(ui, |ui| {
                        if ui.button(library::ADD_TO_QUEUE).clicked() {
                            self.queue
                                .append(self.library.visible_tracks().iter().cloned());
                        }
                        if ui.button(library::ADD_TO_PLAYLIST).clicked() {
                            self.add_to_playlist(None, self.library.visible_tracks().to_vec());
                        }
                    });
                });
                if ui
                    .add_enabled(
                        has_tracks,
                        egui::Button::new(format!("\u{25B6} Play {what}")),
                    )
                    .clicked()
                {
                    self.play_from_folder(0, ctx);
                }
            });
        });

        if searching {
            let search = &self.library.search;
            let mut status = format!("{} tracks", search.tracks.len());
            if !search.folders.is_empty() {
                status.push_str(&format!(", {} folders", search.folders.len()));
            }
            if search.running {
                status.push_str(&format!(" · searching ({} folders read)", search.scanned));
            } else if search.truncated {
                status.push_str(" · stopped at the limit, refine the search");
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(status).weak());
                if search.running {
                    ui.spinner();
                }
            });
        }

        // Folders whose path matches: open one to browse it.
        if searching && !self.library.search.folders.is_empty() {
            let root = self.library.tree.root().to_path_buf();
            let mut open = None;
            egui::ScrollArea::vertical()
                .id_salt("search_folders")
                .max_height(64.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for folder in &self.library.search.folders {
                            let rel = folder.strip_prefix(&root).unwrap_or(folder);
                            if ui
                                .button(format!("\u{1F4C1} {}", rel.display()))
                                .on_hover_text("Open this folder")
                                .clicked()
                            {
                                open = Some(folder.clone());
                            }
                        }
                    });
                });
            if let Some(folder) = open {
                self.library.search.clear();
                self.library.navigate(folder);
            }
        }
        ui.separator();

        let playing = self.engine.current().map(|p| p.to_path_buf());
        let action = self.library.show_tracks(ui, playing.as_deref());
        let track = |i: usize| self.library.visible_tracks().get(i).cloned();
        match action {
            Some(TrackAction::Play(index)) => self.play_from_folder(index, ctx),
            Some(TrackAction::PlayNext(index)) => {
                if let Some(t) = track(index) {
                    self.queue.play_next(t);
                }
            }
            Some(TrackAction::AddToQueue(index)) => {
                if let Some(t) = track(index) {
                    self.queue.append([t]);
                }
            }
            Some(TrackAction::AddToPlaylist(index)) => {
                if let Some(t) = track(index) {
                    self.add_to_playlist(None, vec![t]);
                }
            }
            Some(TrackAction::PlayAlbum(range)) => {
                let album = self.library.tracks.get(range).unwrap_or_default().to_vec();
                self.play_tracks(album, 0, None, ctx);
            }
            Some(TrackAction::QueueAlbum(range)) => {
                let album = self.library.tracks.get(range).unwrap_or_default().to_vec();
                self.queue.append(album);
            }
            Some(TrackAction::AddAlbumToPlaylist(range)) => {
                let album = self.library.tracks.get(range).unwrap_or_default().to_vec();
                self.add_to_playlist(None, album);
            }
            Some(TrackAction::UseAsLibrary(dir)) => self.apply(Command::UseAsLibrary(dir), ctx),
            Some(TrackAction::ShowInfo(song)) => self.apply(Command::ShowInfo(song), ctx),
            None => {}
        }
    }

    /// The Playlist window: what's playing on one tab, and the playlist
    /// being put together on the other.
    fn show_lists(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let count = |n: usize| if n == 0 { String::new() } else { format!(" ({n})") };
        let titles = [
            format!("Queue{}", count(self.queue.tracks().len())),
            format!("Playlist{}", count(self.playlist.tracks().len())),
        ];
        let hints = [
            "What's playing, and what's next",
            "The playlist you're putting together. Playing something else doesn't change it",
        ];
        let tabs = [ListTab::Queue, ListTab::Playlist];
        let shown = usize::from(self.config.list_tab == ListTab::Playlist);
        let bar = PaneTabs::new(&titles, shown).id_salt("list_tabs").closable(false).show(ui);
        if let Some(PaneTabAction::Show(i)) = bar.action {
            self.config.list_tab = tabs[i];
        }
        // Dragging tracks over a tab opens it, to drop them there.
        let dragging = egui::DragAndDrop::has_payload_of_type::<library::Dragged>(ctx);
        for ((tab, resp), hint) in tabs.into_iter().zip(bar.tabs).zip(hints) {
            if dragging && ui.rect_contains_pointer(resp.rect) {
                self.config.list_tab = tab;
            }
            resp.on_hover_text(hint);
        }
        ui.add_space(4.0);
        match self.config.list_tab {
            ListTab::Queue => self.show_queue(ui, ctx),
            ListTab::Playlist => self.show_playlist_view(ui, ctx),
        }
    }

    fn show_queue(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let any = !self.queue.tracks().is_empty();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                patina::dialog::buttons(ui);
                if ui.add_enabled(any, egui::Button::new("Clear")).clicked() {
                    self.queue.clear();
                }
                if ui
                    .add_enabled(any, egui::Button::new("Add to playlist"))
                    .on_hover_text("Add the whole queue to the playlist you're putting together")
                    .clicked()
                {
                    self.add_to_playlist(None, self.queue.tracks().to_vec());
                }
                track_summary(ui, self.queue.tracks());
            });
        });
        ui.separator();
        let queue = &self.queue;
        let playing = self.engine.state() != PlayState::Stopped;
        let mut chosen = None;
        let action = track_list::show(
            ui,
            DragList::Queue,
            queue.tracks(),
            "Nothing queued. Double-click a track in the Media Library, or drag some here",
            &mut self.reorder,
            |i| with_queue_marker(queue.up_next_position(i), queue.tracks()[i].title()),
            |i| playing && queue.current() == Some(i),
            |ui, i| {
                if ui.button(library::PLAY_NEXT).clicked() {
                    chosen = Some(QueueAction::PlayNext(i));
                }
                if ui.button(library::ADD_TO_PLAYLIST).clicked() {
                    chosen = Some(QueueAction::AddToPlaylist(i));
                }
            },
        );
        match action {
            Some(track_list::Action::Play(i)) => chosen = Some(QueueAction::Play(i)),
            Some(track_list::Action::Remove(i)) => chosen = Some(QueueAction::Remove(i)),
            Some(track_list::Action::Move { from, to }) => chosen = Some(QueueAction::Move { from, to }),
            Some(track_list::Action::Insert { at, tracks }) => self.queue.insert(at, tracks),
            Some(track_list::Action::ShowInfo(i)) => {
                self.apply(Command::ShowInfo(self.queue.tracks()[i].path.clone()), ctx);
            }
            None => {}
        }
        if let Some(action) = chosen {
            self.apply(Command::Queue(action), ctx);
        }
    }

    fn show_playlist_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let (name, file) = match self.playlist.opened() {
                Some(o) if o.edited => (format!("{} *", o.saved.name), Some(&o.saved.file)),
                Some(o) => (o.saved.name.clone(), Some(&o.saved.file)),
                None => ("New playlist".to_string(), None),
            };
            // Its own width at most, leaving room for the buttons.
            let room = (ui.available_width() - 390.0).max(60.0);
            let label = egui::Label::new(egui::RichText::new(name).strong()).truncate();
            let height = ui.spacing().interact_size.y;
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            let label = ui.allocate_ui_with_layout(egui::vec2(room, height), layout, |ui| {
                ui.set_max_width(room);
                ui.add(label)
            });
            if let Some(file) = file {
                label.inner.on_hover_text(file.display().to_string());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = !self.playlist.tracks().is_empty();
                if ui
                    .add_enabled(any || self.playlist.opened().is_some(), egui::Button::new("New"))
                    .on_hover_text("Start a new, empty playlist")
                    .clicked()
                {
                    self.playlist.clear();
                }
                if ui.add_enabled(any, egui::Button::new("Save as\u{2026}")).clicked() {
                    self.apply(Command::SavePlaylistAs, ctx);
                }
                let unsaved = self.playlist.opened().is_none_or(|o| o.edited);
                if ui
                    .add_enabled(any && unsaved, egui::Button::new("Save"))
                    .on_hover_text("Save this playlist (Ctrl+S)")
                    .clicked()
                {
                    self.apply(Command::SaveOpenPlaylist, ctx);
                }
                if ui
                    .add_enabled(any, egui::Button::new("\u{25B6} Play"))
                    .on_hover_text("Fill the queue with this playlist")
                    .clicked()
                {
                    self.apply(Command::Playlist(PlaylistAction::Play(0)), ctx);
                }
                track_summary(ui, self.playlist.tracks());
            });
        });
        ui.separator();

        let tracks = self.playlist.tracks();
        let playing = self.engine.current().filter(|_| self.engine.state() != PlayState::Stopped);
        let mut chosen = None;
        let action = track_list::show(
            ui,
            DragList::Playlist,
            tracks,
            "Drag tracks or albums here from the Media Library",
            &mut self.reorder,
            |i| tracks[i].title(),
            |i| playing == Some(tracks[i].path.as_path()),
            |ui, i| {
                if ui.button(library::PLAY_NEXT).clicked() {
                    chosen = Some(PlaylistAction::PlayNext(i));
                }
                if ui.button(library::ADD_TO_QUEUE).clicked() {
                    chosen = Some(PlaylistAction::AddToQueue(i));
                }
            },
        );
        match action {
            Some(track_list::Action::Play(i)) => chosen = Some(PlaylistAction::Play(i)),
            Some(track_list::Action::Remove(i)) => chosen = Some(PlaylistAction::Remove(i)),
            Some(track_list::Action::Move { from, to }) => chosen = Some(PlaylistAction::Move { from, to }),
            Some(track_list::Action::Insert { at, tracks }) => self.add_to_playlist(Some(at), tracks),
            Some(track_list::Action::ShowInfo(i)) => {
                self.apply(Command::ShowInfo(self.playlist.tracks()[i].path.clone()), ctx);
            }
            None => {}
        }
        if let Some(action) = chosen {
            self.apply(Command::Playlist(action), ctx);
        }
    }

    /// Adds tracks to the playlist before track `at`, or at the end, asking
    /// first if any are in it already.
    fn add_to_playlist(&mut self, at: Option<usize>, tracks: Vec<Track>) {
        self.duplicates = duplicates::add(&mut self.playlist, at, tracks);
    }

    /// Queue actions, shared by the egui and classic queues.
    fn apply_queue_action(&mut self, action: QueueAction, ctx: &egui::Context) {
        match action {
            QueueAction::Play(index) => {
                if let Some(track) = self.queue.jump(index).cloned() {
                    self.start_track(track, ctx);
                }
            }
            QueueAction::PlayNext(index) => self.queue.move_to_next(index),
            QueueAction::AddToPlaylist(index) => {
                self.add_to_playlist(None, self.queue.tracks().get(index).cloned().into_iter().collect());
            }
            QueueAction::Move { from, to } => self.queue.move_track(from, to),
            QueueAction::Remove(index) => {
                let was_playing = self.queue.current() == Some(index);
                self.queue.remove(index);
                if was_playing {
                    self.awaiting = None;
                    self.engine.stop();
                }
            }
        }
    }

    fn apply_playlist_action(&mut self, action: PlaylistAction, ctx: &egui::Context) {
        match action {
            PlaylistAction::Play(index) => self.play_playlist(index, ctx),
            PlaylistAction::PlayNext(index) => {
                if let Some(track) = self.playlist.tracks().get(index).cloned() {
                    self.queue.play_next(track);
                }
            }
            PlaylistAction::AddToQueue(index) => {
                self.queue.append(self.playlist.tracks().get(index).cloned());
            }
            PlaylistAction::Move { from, to } => self.playlist.move_track(from, to),
            PlaylistAction::Remove(index) => self.playlist.remove(index),
        }
    }
}

/// "12 tracks, 48:10", beside a list's buttons.
fn track_summary(ui: &mut egui::Ui, tracks: &[Track]) {
    let total: Duration = tracks.iter().filter_map(|t| t.duration()).sum();
    let text = format!("{} tracks, {}", tracks.len(), metadata::format_duration(total));
    ui.label(egui::RichText::new(text).weak());
}

impl UnAmpApp {
    fn show_classic(&mut self, ctx: &egui::Context, skin: &mut ClassicSkin, place: ClassicPlace) {
        let title = self
            .now_playing_title()
            .unwrap_or_else(|| "UnAmp".to_string());
        let info = self
            .now_info
            .as_ref()
            .filter(|_| self.engine.current().is_some());
        let (bars, peaks) = self.visualizer.levels();
        let queue = self.queue.tracks();
        let queued: Vec<Option<usize>> =
            (0..queue.len()).map(|i| self.queue.up_next_position(i)).collect();
        let view = classic::View {
            status: self.status(),
            title: &title,
            kbps: info.and_then(|i| i.bitrate_kbps),
            khz: info.and_then(|i| i.sample_rate).map(|r| r / 1000),
            channels: info.and_then(|i| i.channels),
            eq_open: self.config.show_equalizer,
            pl_open: self.config.show_playlist,
            eq: self.eq.snapshot(),
            eq_profiles: &self.eq_profiles,
            eq_profile: self.config.eq_profile.as_deref(),
            bars,
            peaks,
            tracks: queue,
            current: self.queue.current(),
            queued: &queued,
            total: queue
                .iter()
                .filter_map(|t| t.duration())
                .sum(),
            time: ctx.input(|i| i.time),
        };

        let mut actions = Vec::new();
        // Fixed-size, frameless windows stacked like Winamp's. Floating, drag
        // them by any part that isn't a control; tiled, they're pinned flush
        // down the column, closing up when one is turned off.
        // Unconstrained: egui's desktop constraint pushed the frameless
        // playlist up over the equalizer even when the stack fit (measured
        // 2026-10-09). Windows → Reset layout recovers a window lost off-screen.
        let (origin, tiled) = match place {
            ClassicPlace::Floating(origin) => (origin, false),
            ClassicPlace::Tiled(origin) => (origin, true),
        };
        let mut snapper = std::mem::take(&mut self.snapper);
        let mut y = 0.0;
        let mut window = |id: &str,
                          default_y: f32,
                          size: egui::Vec2,
                          ctx: &egui::Context,
                          add: &mut dyn FnMut(&mut egui::Ui)| {
            let size = size * classic::SCALE;
            let window = egui::Window::new(id)
                .title_bar(false)
                .frame(egui::Frame::NONE)
                .resizable(false)
                .fixed_size(size)
                .constrain(false);
            if tiled {
                window
                    .id(egui::Id::new(id).with("tiled"))
                    .fixed_pos(origin + egui::vec2(0.0, y))
                    .show(ctx, |ui| add(ui));
                y += size.y;
                return;
            }
            let id = egui::Id::new(id);
            let window = snapper.prepare(
                id,
                window
                    .id(id)
                    .default_pos(origin + egui::vec2(0.0, default_y)),
            );
            if let Some(shown) = window.show(ctx, |ui| add(ui)) {
                snapper.shown(layout::Shown {
                    id,
                    rect: shown.response.rect,
                    resizable: false,
                });
            }
        };
        let row = classic::MAIN_SIZE.y * classic::SCALE;
        if self.config.show_player {
            window("classic_player", 0.0, classic::MAIN_SIZE, ctx, &mut |ui| {
                classic::show_player(ui, skin, &view, &mut actions)
            });
        }
        if self.config.show_equalizer {
            window("classic_equalizer", row, classic::EQ_SIZE, ctx, &mut |ui| {
                classic::show_eq(ui, skin, &view, &mut actions)
            });
        }
        if self.config.show_playlist {
            let reorder = &mut self.reorder;
            window(
                "classic_playlist",
                row * 2.0,
                classic::PLAYLIST_SIZE,
                ctx,
                &mut |ui| classic::show_playlist(ui, skin, &view, reorder, &mut actions),
            );
        }
        drop(view);
        self.snapper = snapper;

        for command in actions {
            self.apply(command, ctx);
        }
    }

    /// The menu bar, as data for Patina to draw. The items' shortcuts are
    /// handled with them.
    fn menus(&self) -> Menus<MenuAction> {
        use MenuAction as M;
        let key = |key| egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key);
        let any = !self.playlist.tracks().is_empty();
        let file = [
            Entry::item("Save playlist", M::Do(Command::SaveOpenPlaylist))
                .shortcut(key(egui::Key::S))
                .enabled(any),
            Entry::item("Save playlist as\u{2026}", M::Do(Command::SavePlaylistAs)).enabled(any),
            Entry::separator(),
            Entry::item("Quit", M::Do(Command::Quit)).shortcut(key(egui::Key::Q)).role(Role::Quit),
        ];
        let view = [Entry::item("System title bar", M::SystemTitleBar).check(self.config.system_title_bar)];

        let window = |window, label, open| Entry::item(label, M::Do(Command::ToggleWindow(window))).check(open);
        let mut windows = vec![
            window(Window::Player, "Player", self.config.show_player),
            window(Window::Equalizer, "Equalizer", self.config.show_equalizer),
            window(Window::Playlist, "Playlist", self.config.show_playlist),
            window(Window::Library, "Media Library", self.config.show_library),
            window(Window::Waveform, "Waveform", self.config.show_waveform),
        ];
        if self.in_panes() {
            // The Playlist window's two lists are tabs of their own.
            let part = |item, label| Entry::item(label, M::Pane(item)).check(self.panes.contains(item));
            windows.splice(2..3, [part(Item::Queue, "Queue"), part(Item::Playlist, "Playlist")]);
        }
        if self.classic.is_some() {
            let open = self.config.list_tab == ListTab::Playlist;
            windows.push(Entry::item("Playlist Editor", M::PlaylistEditor).check(open));
        }
        windows.extend([
            Entry::separator(),
            Entry::item("Reset layout", M::ResetLayout),
            Entry::separator(),
            Entry::item("Tile windows", M::TileWindows).check(self.config.tile_windows),
            Entry::item("Snap to grid", M::SnapToGrid)
                .check(self.config.snap_to_grid)
                .enabled(!self.config.tile_windows),
        ]);

        // Classic skins swap in Winamp's own windows, which do less than
        // UnAmp's, so they're set apart.
        let (ordinary, classic) = skin::split_classic(&self.skins);
        let radio = |skin: &Skin| {
            let label = match &skin.author {
                Some(author) if skin.path.is_some() => format!("{} \u{2014} {author}", skin.name),
                _ => skin.name.clone(),
            };
            Entry::item(label, M::Skin(skin.name.clone())).radio(self.config.skin == skin.name)
        };
        let mut skins: Vec<_> = ordinary.iter().map(radio).collect();
        if !classic.is_empty() {
            skins.push(Entry::separator());
            skins.extend(classic.iter().map(radio));
        }
        skins.extend([Entry::separator(), Entry::item("Reload skins", M::ReloadSkins)]);
        if skin::user_skins_dir().is_some() {
            skins.extend([
                Entry::item("Copy built-in skins to folder", M::CopySkins),
                Entry::item("Open skins folder", M::OpenSkinsFolder),
            ]);
        }

        Menus::new()
            .app_name("UnAmp")
            .menu("File", file)
            .menu("View", view)
            .menu("Windows", windows)
            .menu("Skins", skins)
    }

    fn apply_menu(&mut self, action: MenuAction, ctx: &egui::Context) {
        match action {
            MenuAction::Do(command) => self.apply(command, ctx),
            MenuAction::SystemTitleBar => {
                self.config.system_title_bar = !self.config.system_title_bar;
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(self.config.system_title_bar));
            }
            MenuAction::PlaylistEditor => {
                self.config.list_tab = match self.config.list_tab {
                    ListTab::Queue => ListTab::Playlist,
                    ListTab::Playlist => ListTab::Queue,
                };
            }
            MenuAction::Pane(item) => self.toggle_pane(item),
            MenuAction::ResetLayout => {
                self.panes = panes::default_panes();
                ctx.memory_mut(|m| m.reset_areas());
                self.config.show_player = true;
                self.config.show_equalizer = true;
                self.config.show_playlist = true;
                self.config.show_library = true;
                // Part of the panes' default layout; floating, it's left as it is.
                self.config.show_waveform |= self.in_panes();
            }
            MenuAction::TileWindows => self.config.tile_windows = !self.config.tile_windows,
            MenuAction::SnapToGrid => {
                self.config.snap_to_grid = !self.config.snap_to_grid;
                if self.config.snap_to_grid {
                    self.snapper.snap_all();
                }
            }
            MenuAction::Skin(name) => {
                if let Some(skin) = self.skins.iter().find(|s| s.name == name).cloned() {
                    self.palette = skin::apply(&skin, ctx);
                    self.classic = load_classic(&skin, ctx, &mut self.skin_errors);
                    self.config.skin = skin.name;
                }
            }
            MenuAction::ReloadSkins => {
                self.skin_notice = None;
                self.reload_skins(ctx);
            }
            MenuAction::CopySkins => self.copy_skins(ctx),
            MenuAction::OpenSkinsFolder => {
                if let Some(dir) = skin::user_skins_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = patina::open::path(&dir);
                }
            }
        }
    }

    /// Puts editable copies of the built-in skins in the skins folder.
    fn copy_skins(&mut self, ctx: &egui::Context) {
        let Some(dir) = skin::user_skins_dir() else {
            return;
        };
        self.skin_notice = Some(match patina::skin::export_built_ins(&dir, patina::skin::BUILT_IN) {
            Ok(export) => {
                // The copies share the built-ins' names, so after a
                // reload they're the versions in use.
                self.reload_skins(ctx);
                let mut parts = Vec::new();
                if !export.copied.is_empty() {
                    parts.push(format!("Copied {}", export.copied.join(", ")));
                }
                if !export.skipped.is_empty() {
                    parts.push(format!("kept your existing {}", export.skipped.join(", ")));
                }
                parts.join("; ")
            }
            Err(e) => format!("Couldn't copy skins: {e}"),
        });
    }

    /// Writes the playlist and queue to disk if they changed since the last
    /// save. A failure is reported and retried on the next change, not
    /// every frame.
    fn save_session(&mut self) {
        let revision = (self.queue.revision(), self.playlist.revision());
        if revision == self.saved_revision {
            return;
        }
        self.saved_revision = revision;
        let Some(dir) = session::dir() else {
            return;
        };
        let session = session::Session {
            queue: self.queue.saved(),
            playlist: self.playlist.tracks().to_vec(),
            opened: self.playlist.opened().cloned(),
        };
        self.session_error = session::save(&dir, &session)
            .err()
            .map(|e| format!("Couldn't save playlist: {e}"));
    }

    /// What media controls should show right now, and the position in µs.
    /// The player state all front ends show, gathered in one place.
    fn status(&self) -> display::PlayerStatus {
        display::PlayerStatus {
            state: self.engine.state(),
            position: self.engine.position(),
            duration: self.engine.duration(),
            volume: effective_volume(&self.config),
            shuffle: self.config.shuffle,
            repeat: self.config.repeat,
            show_remaining: self.config.show_remaining,
        }
    }

    fn mpris_state(&self) -> (mpris::State, i64) {
        let status = self.status();
        let state = status.state;
        let current = self
            .engine
            .current()
            .filter(|_| state != PlayState::Stopped);
        let info = self.now_info.as_ref();
        let has_queue = !self.queue.tracks().is_empty();
        let playback = match state {
            PlayState::Playing => mpris::Status::Playing,
            PlayState::Paused => mpris::Status::Paused,
            // Loading is the gap between tracks; reporting it as playing
            // stops the panel flickering to stopped on every track change.
            PlayState::Loading => mpris::Status::Playing,
            PlayState::Stopped => mpris::Status::Stopped,
        };
        let mpris_state = mpris::State {
            status: playback,
            track_id: current.map(|_| format!("/org/unamp/track/{}", self.track_serial)),
            title: current.map(|p| {
                info.and_then(|i| i.title.clone())
                    .unwrap_or_else(|| metadata::file_stem(p))
            }),
            artist: info
                .and_then(|i| i.artist.clone())
                .filter(|_| current.is_some()),
            album: info
                .and_then(|i| i.album.clone())
                .filter(|_| current.is_some()),
            length_us: status
                .duration
                .filter(|_| current.is_some())
                .map(|d| d.as_micros() as i64),
            art_url: self.art_url.clone().filter(|_| current.is_some()),
            volume: status.volume as f64,
            shuffle: status.shuffle,
            repeat: status.repeat,
            can_go_next: has_queue,
            can_go_previous: current.is_some(),
            can_play: current.is_some()
                || has_queue
                || !self.playlist.tracks().is_empty()
                || !self.library.visible_tracks().is_empty(),
            can_seek: current.is_some() && status.duration.is_some(),
        };
        (mpris_state, status.position.as_micros() as i64)
    }

    /// Carries out a request from GNOME's media controls, media keys, etc.
    fn apply_mpris(&mut self, request: mpris::Command, ctx: &egui::Context) {
        let track_id = format!("/org/unamp/track/{}", self.track_serial);
        let now = mpris::Playback {
            state: self.engine.state(),
            position: self.engine.position(),
            duration: self.engine.duration(),
            track_id: Some(&track_id),
        };
        if let Some(command) = mpris::to_player_command(request, &now) {
            self.apply(command, ctx);
        }
    }

    /// The current track's waveform, decoded on demand while this window is open.
    fn show_waveform(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(path) = self
            .engine
            .current()
            .filter(|_| self.engine.state() != PlayState::Stopped)
        else {
            ui.centered_and_justified(|ui| ui.weak("Play something to see its waveform"));
            return;
        };
        let wf = self.waveforms.get(path, ctx);
        let wf = wf.lock().unwrap_or_else(|e| e.into_inner());
        let total = self
            .engine
            .duration()
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        ui.horizontal(|ui| {
            let title = self.now_playing_title().unwrap_or_default();
            ui.label(egui::RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(err) = &wf.error {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Can't draw: {err}"));
                } else if !wf.done {
                    let pct = if total > 0.0 {
                        (wf.decoded_secs() / total * 100.0).min(99.0)
                    } else {
                        0.0
                    };
                    ui.weak(format!("Reading track… {pct:.0}%"));
                    ui.spinner();
                }
            });
        });

        let colors = self.wave_colors(ui.visuals());
        let position = self.engine.position().as_secs_f64();
        if let Some(target) = waveform::show(ui, &wf, total, position, &colors) {
            drop(wf);
            self.apply(Command::SeekTo(Duration::from_secs_f64(target)), ctx);
        }
    }

    /// Waveform colours: a classic skin's playlist colours (current track,
    /// normal text, list background), else the skin's accent on its inset
    /// background.
    fn wave_colors(&self, visuals: &egui::Visuals) -> WaveColors {
        match &self.classic {
            Some(skin) => WaveColors {
                background: skin.pl.normal_bg,
                center: skin.pl.normal.gamma_multiply(0.25),
                played: skin.pl.current,
                unplayed: skin.pl.normal,
                playhead: skin.pl.current,
            },
            None => WaveColors {
                background: visuals.extreme_bg_color,
                center: visuals.weak_text_color().gamma_multiply(0.4),
                played: visuals.selection.bg_fill,
                unplayed: visuals.weak_text_color(),
                playhead: visuals.strong_text_color(),
            },
        }
    }

    /// Rescans built-in and user skins and re-applies the current one.
    fn reload_skins(&mut self, ctx: &egui::Context) {
        let (skins, errors) = skin::load_all();
        self.skins = skins;
        self.skin_errors = errors;
        let current = self
            .skins
            .iter()
            .find(|s| s.name == self.config.skin)
            .cloned()
            .unwrap_or_else(Skin::default_skin);
        self.config.skin = current.name.clone();
        self.palette = skin::apply(&current, ctx);
        self.classic = load_classic(&current, ctx, &mut self.skin_errors);
    }

    /// Keeps the palette and the window frame in step with the active theme,
    /// which changes with the desktop's light/dark setting on the Default
    /// skin (see ADR-0019) or with a skin switch. On Wayland the frame is
    /// drawn by winit, which only reads the desktop setting when the window
    /// opens, so it's told the theme explicitly.
    fn follow_theme(&mut self, ctx: &egui::Context) {
        let theme = ctx.theme();
        if self.frame_theme == Some(theme) {
            return;
        }
        // Also on the first frame: the desktop's setting may have arrived
        // after the palette was first built.
        let current = self
            .skins
            .iter()
            .find(|s| s.name == self.config.skin)
            .cloned();
        self.palette = skin::apply(&current.unwrap_or_else(Skin::default_skin), ctx);
        self.frame_theme = Some(theme);
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(match theme {
            egui::Theme::Dark => egui::SystemTheme::Dark,
            egui::Theme::Light => egui::SystemTheme::Light,
        }));
    }

    /// Whether the parts are in the pane area: tiled, without a classic skin.
    fn in_panes(&self) -> bool {
        self.config.tile_windows && self.classic.is_none()
    }

    /// The tab to bring forward when `window` is open but behind another tab.
    fn behind_another_tab(&self, window: Window) -> Option<Item> {
        if !self.in_panes() {
            return None;
        }
        let items = window_items(window);
        let visible = self.panes.visible();
        if items.iter().any(|i| visible.contains(i)) {
            return None;
        }
        items.iter().copied().find(|i| self.panes.contains(*i))
    }

    /// Brings the panes in line with which windows are open, which the
    /// menus, the player's buttons and classic skins change.
    fn sync_panes(&mut self) {
        if std::mem::take(&mut self.first_panes) {
            self.config.show_waveform = true;
        }
        for window in [Window::Player, Window::Equalizer, Window::Playlist, Window::Library, Window::Waveform] {
            let open = *self.window_open(window);
            let items = window_items(window);
            if !open {
                items.iter().for_each(|i| self.panes.remove(*i));
            } else if !items.iter().any(|i| self.panes.contains(*i)) {
                items.iter().for_each(|i| panes::open(&mut self.panes, *i));
                self.panes.show(items[0]);
            }
        }
        if let Some(item) = self.reveal.take() {
            if !self.panes.contains(item) {
                panes::open(&mut self.panes, item);
            }
            self.panes.show(item);
        }
    }

    /// Notes which windows the panes hold, after a tab opens or closes.
    fn note_open_panes(&mut self) {
        for window in [Window::Player, Window::Equalizer, Window::Playlist, Window::Library, Window::Waveform] {
            let open = window_items(window).iter().any(|i| self.panes.contains(*i));
            *self.window_open(window) = open;
        }
    }

    fn toggle_pane(&mut self, item: Item) {
        if self.panes.contains(item) {
            self.panes.remove(item);
        } else {
            panes::open(&mut self.panes, item);
        }
        self.note_open_panes();
    }

    /// The tiled layout: Patina's pane area, filling the window.
    fn show_panes(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.sync_panes();
        let size = ui.max_rect().size();
        let chrome = ctx.content_rect().size() - size;
        self.set_min_size(ctx, chrome + panes::least_size(&self.panes));
        // What fits, over the user's layout, which stays as it is.
        let gap = ui.visuals().widgets.noninteractive.bg_stroke.width.max(1.0);
        panes::settle(&mut self.panes, size, gap);
        let arranged = panes::arrange(&self.panes, size, gap, self.resized_panes.as_ref());
        self.hidden_panes = arranged
            .hidden
            .iter()
            .filter_map(|id| self.panes.pane(*id))
            .flat_map(|p| p.items.iter().copied())
            .collect();
        // Tabs and panes are only moved about in the whole layout.
        let movable = !arranged.is_compact();
        let mut shown = self.panes.clone();
        shown.tree = arranged.tree.clone();
        if matches!(shown.tree, patina::panes::Node::Leaf(_)) {
            // Nothing to tell a lone pane apart from: no border.
            shown.active = u64::MAX;
        }
        let dragging_tracks = egui::DragAndDrop::has_payload_of_type::<library::Dragged>(ctx);
        let area = PaneArea::begin(ui, "unamp_panes", &mut shown);
        self.panes.activate(shown.active);
        for &(id, rect) in area.tiles() {
            let mut ui = area.pane_ui(ui, id, rect);
            let Some(pane) = self.panes.pane(id).cloned() else {
                continue;
            };
            if pane.items.is_empty() {
                ui.centered_and_justified(|ui| ui.weak("Open something from the Windows menu"));
                continue;
            }
            let titles: Vec<String> = pane.items.iter().map(|i| self.pane_title(*i)).collect();
            let mut split = None;
            let mut menu = |ui: &mut egui::Ui, i: usize| {
                for (label, dir) in [("Split Right", Dir::Right), ("Split Down", Dir::Down)] {
                    if ui.add_enabled(movable && pane.items.len() > 1, egui::Button::new(label)).clicked() {
                        split = Some((pane.items[i], dir));
                        ui.close();
                    }
                }
            };
            let bar = PaneTabs::new(&titles, pane.shown)
                .id_salt(("unamp_pane", id))
                .tab_menu(&mut menu)
                .show(&mut ui);
            for (tab, item) in bar.tabs.iter().zip(&pane.items) {
                if movable && tab.drag_started() {
                    area.drag_tab(&ui, *item);
                }
                // Dragging tracks over a list's tab opens it, to drop them there.
                let list = matches!(item, Item::Queue | Item::Playlist);
                if dragging_tracks && list && ui.rect_contains_pointer(tab.rect) {
                    self.panes.show(*item);
                }
            }
            if movable && bar.bar.drag_started() {
                area.drag_pane(&ui, id);
            }
            match bar.action {
                Some(PaneTabAction::Show(i)) => self.panes.show(pane.items[i]),
                Some(action) => {
                    for i in action.closes(pane.items.len()) {
                        self.panes.remove(pane.items[i]);
                    }
                    self.note_open_panes();
                }
                None => {}
            }
            if let Some((item, dir)) = split {
                self.panes.show(item);
                self.panes.split(dir);
            }
            if let Some(item) = pane.shown() {
                egui::Frame::new().inner_margin(10).show(&mut ui, |ui| {
                    // Ids by part, so its scrolling and sizes stay as it moves about.
                    ui.push_id(item as u8, |ui| self.show_pane(ui, ctx, item));
                });
            }
        }
        let dropped = area.end(ui, &mut shown).moved;
        if dropped {
            self.panes = shown;
        } else if shown.tree != arranged.tree
            && !panes::fixed_height_dragged(&self.panes, &arranged.tree, &shown.tree)
        {
            if arranged.rearranged {
                self.resized_panes = Some(shown.tree);
            } else {
                panes::keep_sizes(&mut self.panes.tree, &arranged.tree, &shown.tree);
            }
        }
    }

    fn pane_title(&self, item: Item) -> String {
        let count = |n: usize| if n == 0 { String::new() } else { format!(" ({n})") };
        match item {
            Item::Player => "Player".into(),
            Item::Equalizer => "Equalizer".into(),
            Item::Queue => format!("Queue{}", count(self.queue.tracks().len())),
            Item::Playlist => format!("Playlist{}", count(self.playlist.tracks().len())),
            Item::Library => "Media Library".into(),
            Item::Waveform => "Waveform".into(),
        }
    }

    fn show_pane(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, item: Item) {
        let size = ui.available_size();
        match item {
            Item::Player => {
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.set_width(size.x.max(PLAYER_MIN_WIDTH));
                    self.show_player(ui, Some(size.y));
                });
            }
            Item::Equalizer => {
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.set_width(size.x.max(PLAYER_MIN_WIDTH));
                    // The curve takes what the sliders leave.
                    let curve = (size.y - EQ_CONTROLS_HEIGHT).max(EQ_CURVE_HEIGHT);
                    self.show_equalizer(ui, curve);
                });
            }
            Item::Queue => self.show_queue(ui, ctx),
            Item::Playlist => self.show_playlist_view(ui, ctx),
            Item::Library => self.show_library(ui, ctx),
            Item::Waveform => self.show_waveform(ui, ctx),
        }
    }

    /// The Player, Equalizer, Playlist, Waveform and Media Library windows,
    /// floating on the desktop, or a classic skin's stack in their place. With
    /// a classic skin in tiled mode they're pinned into a layout that fills it (see ADR-0022):
    /// the stack down the left, the library on the right with the waveform
    /// under it. Tiled windows are the same windows, so they look the same.
    fn show_windows(&mut self, ctx: &egui::Context, desktop: egui::Rect) {
        let left = desktop.left() + 10.0;
        let top = desktop.top() + 10.0;
        let tiled = self.config.tile_windows;
        let area = desktop.shrink(TILE_GAP);
        let column = match &self.classic {
            Some(_) => classic::MAIN_SIZE.x * classic::SCALE,
            None => {
                STACK_WIDTH
                    + egui::Frame::window(&ctx.global_style())
                        .total_margin()
                        .sum()
                        .x
            }
        };
        let stack_open =
            self.config.show_player || self.config.show_equalizer || self.config.show_playlist;
        let side_open = self.config.show_library || self.config.show_waveform;
        // The window narrows to the stack alone (or to the library, if that's
        // all that's open): the frame and panels around the desktop, its
        // gaps, and the column.
        let chrome = ctx.content_rect().width() - desktop.width();
        let least = if stack_open || !side_open { column } else { LIBRARY_MIN_WIDTH };
        self.set_min_size(ctx, egui::vec2(chrome + 2.0 * TILE_GAP + least, MIN_HEIGHT));
        let right = egui::Rect::from_min_max(
            egui::pos2(
                if stack_open {
                    area.left() + column + TILE_GAP
                } else {
                    area.left()
                },
                area.top(),
            ),
            area.max,
        );

        // Default layout: the classic stack on the left, library on the right.
        // egui remembers where the user moves and resizes floating windows.
        if let Some(mut skin) = self.classic.take() {
            let place = if tiled {
                ClassicPlace::Tiled(area.min)
            } else {
                ClassicPlace::Floating(egui::pos2(left, top))
            };
            self.show_classic(ctx, &mut skin, place);
            self.classic = Some(skin);
            // Winamp's list is what's playing, so the playlist being put
            // together gets a window of its own, floating even when tiled.
            let mut open = self.config.list_tab == ListTab::Playlist;
            let window = egui::Window::new("Playlist Editor")
                .open(&mut open)
                .resizable(true)
                .default_pos([left + column + 60.0, top + 240.0])
                .default_size([STACK_WIDTH, 320.0])
                .min_size([460.0, 160.0])
                .constrain_to(desktop);
            self.show_window(ctx, "playlist_editor", window, true, |app, ui| app.show_playlist_view(ui, ctx));
            if !open {
                self.config.list_tab = ListTab::Queue;
            }
        } else {
            let mut open = self.config.show_player;
            let window = egui::Window::new("Player")
                .open(&mut open)
                .resizable(false)
                .default_pos([left, top])
                .constrain_to(desktop);
            self.show_window(ctx, "player_window", window, false, |app, ui| {
                ui.set_width(STACK_WIDTH);
                app.show_player(ui, None)
            });
            self.config.show_player = open;

            let mut open = self.config.show_equalizer;
            let window = egui::Window::new("Equalizer")
                .open(&mut open)
                .resizable(false)
                .default_pos([left, top + 200.0])
                .constrain_to(desktop);
            self.show_window(ctx, "equalizer_window", window, false, |app, ui| {
                ui.set_width(STACK_WIDTH);
                app.show_equalizer(ui, EQ_CURVE_HEIGHT)
            });
            self.config.show_equalizer = open;

            let mut open = self.config.show_playlist;
            let window = egui::Window::new("Playlist")
                .open(&mut open)
                .resizable(true)
                .default_pos([left, top + 500.0])
                // Window frame included, so it lines up with the fixed-width stack above.
                .default_size([STACK_WIDTH + 14.0, 220.0])
                .min_size([320.0, 120.0])
                .constrain_to(desktop);
            self.show_window(ctx, "playlist_window", window, true, |app, ui| {
                app.show_lists(ui, ctx)
            });
            self.config.show_playlist = open;
        }

        // Tiled and too narrow for the library beside the stack: show the
        // stack alone. The library and waveform stay open, and come back when
        // the window is wide enough.
        if tiled && stack_open && right.width() < LIBRARY_MIN_WIDTH {
            return;
        }

        // Tiled: the library above, the waveform below, split by a handle
        // in the gap between them. Either one alone takes the whole side.
        let (library_rect, waveform_rect) =
            match (self.config.show_library, self.config.show_waveform) {
                (true, true) => {
                    let height = self
                        .config
                        .tile_waveform_height
                        .clamp(110.0, (right.height() - 240.0 - TILE_GAP).max(110.0));
                    let split = right.bottom() - height - TILE_GAP;
                    if tiled {
                        self.split_handle(
                            ctx,
                            egui::Rect::from_x_y_ranges(right.x_range(), split..=split + TILE_GAP),
                        );
                    }
                    (
                        egui::Rect::from_min_max(right.min, egui::pos2(right.right(), split)),
                        egui::Rect::from_min_max(
                            egui::pos2(right.left(), split + TILE_GAP),
                            right.max,
                        ),
                    )
                }
                _ => (right, right),
            };

        // Off by default; Reset layout leaves it as it is.
        let mut open = self.config.show_waveform;
        let window = egui::Window::new("Waveform").open(&mut open);
        let window = match tiled {
            true => pinned(window, ctx).fixed_rect(waveform_rect),
            false => window
                .resizable(true)
                .default_pos([left + STACK_WIDTH + 40.0, top + 590.0])
                .default_size([620.0, 170.0])
                .min_size([240.0, 110.0])
                .constrain_to(desktop),
        };
        self.show_window(ctx, "waveform_window", window, true, |app, ui| {
            app.show_waveform(ui, ctx)
        });
        self.config.show_waveform = open;

        let mut open = self.config.show_library;
        let window = egui::Window::new("Media Library").open(&mut open);
        let window = match tiled {
            true => pinned(window, ctx).fixed_rect(library_rect),
            false => window
                .resizable(true)
                .default_pos([left + STACK_WIDTH + 40.0, top])
                .default_size([620.0, 560.0])
                .min_size([420.0, 240.0])
                .constrain_to(desktop),
        };
        self.show_window(ctx, "library_window", window, true, |app, ui| {
            app.show_library(ui, ctx)
        });
        self.config.show_library = open;
    }

    /// Asks for the window's least size when it has changed.
    fn set_min_size(&mut self, ctx: &egui::Context, size: egui::Vec2) {
        let size = size.ceil();
        if self.min_size != Some(size) {
            self.min_size = Some(size);
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(size));
        }
    }

    /// The drag handle between the tiled library and waveform.
    fn split_handle(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        egui::Area::new(egui::Id::new("tile_split"))
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::drag());
                let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
                if resp.hovered() || resp.dragged() {
                    let stroke = ui.visuals().widgets.hovered.fg_stroke;
                    let y = rect.center().y;
                    ui.painter()
                        .hline(rect.center().x - 20.0..=rect.center().x + 20.0, y, stroke);
                }
                if resp.dragged() {
                    self.config.tile_waveform_height -= resp.drag_delta().y;
                }
            });
    }

    /// Shows a window and returns where it went. Floating windows get grid
    /// snaps applied and recorded (see `layout`); `resizable` ones also snap
    /// their size. Tiled windows have ids of their own, so the floating
    /// layout is still there when tiling is turned off.
    fn show_window(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        window: egui::Window<'_>,
        resizable: bool,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) -> Option<egui::Rect> {
        // No collapse arrows: the windows are opened and closed whole.
        let window = window.collapsible(false);
        if self.config.tile_windows {
            let id = egui::Id::new(id).with("tiled");
            return window
                .id(id)
                .show(ctx, |ui| add(self, ui))
                .map(|shown| shown.response.rect);
        }
        let id = egui::Id::new(id);
        let window = self.snapper.prepare(id, window.id(id));
        let shown = window.show(ctx, |ui| add(self, ui))?;
        self.snapper.shown(layout::Shown {
            id,
            rect: shown.response.rect,
            resizable,
        });
        Some(shown.response.rect)
    }

    /// Drives screenshot mode: play, wait, capture, quit.
    fn take_screenshot(&mut self, ctx: &egui::Context) {
        let Some(shot) = self.screenshot.as_mut() else {
            return;
        };
        match shot.step(ctx) {
            screenshot::Step::Play => {
                self.apply(Command::Play, ctx);
                // Silent, while the volume slider still shows the saved level.
                self.engine.set_volume(0.0);
            }
            screenshot::Step::Wait => {}
            screenshot::Step::Done(result) => {
                match result {
                    Ok(path) => eprintln!("unamp: saved screenshot to {}", path.display()),
                    Err(e) => eprintln!("unamp: screenshot failed: {e}"),
                }
                self.apply(Command::Quit, ctx);
            }
        }
    }

    fn show_equalizer(&mut self, ui: &mut egui::Ui, curve_height: f32) {
        let before = self.eq.snapshot();
        let mut snap = before;
        let mut commands = Vec::new();

        ui.horizontal(|ui| {
            ui.toggle_value(&mut snap.enabled, "ON")
                .on_hover_text("Enable the equalizer");
            let loaded = self.config.eq_profile.as_deref();
            let current = self.eq_profiles.label(loaded, &snap);
            let button = ui
                .button(format!("{current} ⏷"))
                .on_hover_text("Presets and saved profiles");
            egui::Popup::menu(&button)
                .style(patina::menu::style)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| eq_profiles::menu(ui, &self.eq_profiles, loaded, &mut snap, &mut commands));
            if ui.button("Reset").clicked() {
                eq_profiles::reset(&mut snap, &mut commands);
            }
        });
        ui.add_space(4.0);
        let sample_rate = self.engine.tap().lock().map(|t| t.sample_rate).unwrap_or(0);
        eq_curve(
            ui,
            curve_height,
            &snap,
            if sample_rate > 0 {
                sample_rate as f32
            } else {
                44_100.0
            },
        );
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            eq_slider(ui, &mut snap.preamp, "PRE");
            ui.separator();
            for (gain, label) in snap.gains.iter_mut().zip(eq::LABELS) {
                eq_slider(ui, gain, label);
            }
        });

        let ctx = ui.ctx().clone();
        if snap != before {
            self.apply(Command::SetEq(snap), &ctx);
        }
        for command in commands {
            self.apply(command, &ctx);
        }
    }
}

/// One vertical EQ slider with its label underneath. Double-click resets it.
fn eq_slider(ui: &mut egui::Ui, value: &mut f32, label: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(38.0, 150.0),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.spacing_mut().slider_width = 120.0;
            let resp = ui.add(
                egui::Slider::new(value, -eq::MAX_DB..=eq::MAX_DB)
                    .vertical()
                    .show_value(false)
                    .trailing_fill(true),
            );
            if resp.double_clicked() {
                *value = 0.0;
            }
            resp.on_hover_text(format!("{label}: {:+.1} dB (double-click to reset)", value));
            ui.label(egui::RichText::new(label).small().monospace());
        },
    );
}

/// The equalizer's actual frequency response, 20 Hz – 20 kHz on a log axis.
fn eq_curve(ui: &mut egui::Ui, height: f32, snap: &EqSnapshot, sample_rate: f32) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        visuals.widgets.inactive.corner_radius,
        visuals.extreme_bg_color,
    );
    // Overlapping boosted bands sum past a single band's range.
    let range_db = eq::MAX_DB * 2.0;
    let y_for = |db: f32| rect.center().y - (db / range_db).clamp(-1.0, 1.0) * rect.height() / 2.0;
    painter.hline(
        rect.x_range(),
        y_for(0.0),
        visuals.widgets.noninteractive.bg_stroke,
    );

    let (lo, hi) = (20f32.ln(), 20_000f32.ln());
    let x_for = |f: f32| rect.left() + (f.ln() - lo) / (hi - lo) * rect.width();
    let at = |i: usize| eq::graph_freq(i as f32 / 96.0);
    for f in eq::FREQS {
        painter.vline(
            x_for(f),
            rect.y_range(),
            egui::Stroke::new(1.0, visuals.faint_bg_color),
        );
    }
    let points: Vec<egui::Pos2> = (0..=96)
        .map(|i| {
            let f = at(i);
            egui::pos2(x_for(f), y_for(eq::response_db(snap, f, sample_rate)))
        })
        .collect();
    let color = if snap.enabled {
        visuals.selection.bg_fill
    } else {
        visuals.weak_text_color()
    };
    painter.add(egui::Shape::line(points, egui::Stroke::new(2.0, color)));
}

/// A single line of text that scrolls when it doesn't fit, like the
/// classic song-title ticker.
fn marquee(ui: &mut egui::Ui, text: &str, scrolling: bool, color: egui::Color32) {
    let font = egui::FontId::proportional(16.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let height = galley.size().y;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);

    if galley.size().x <= rect.width() {
        painter.galley(rect.min, galley, color);
        return;
    }
    let gap = 60.0;
    let span = galley.size().x + gap;
    let offset = if scrolling {
        ((ui.input(|i| i.time) * 40.0) as f32) % span
    } else {
        0.0
    };
    painter.galley(rect.min - egui::vec2(offset, 0.0), galley.clone(), color);
    painter.galley(rect.min + egui::vec2(span - offset, 0.0), galley, color);
}

/// Loads the skin's classic `.wsz` (if it names one), noting failures.
fn load_classic(skin: &Skin, ctx: &egui::Context, errors: &mut Vec<String>) -> Option<ClassicSkin> {
    let file = skin::classic(skin)?;
    let path = skin.path.as_ref()?.parent()?.join(file);
    match ClassicSkin::load(&path, ctx) {
        Ok(classic) => Some(classic),
        Err(e) => {
            errors.push(format!("{}: {e}", skin.name));
            None
        }
    }
}

/// The volume the engine should play at: nothing while muted.
fn effective_volume(config: &AppConfig) -> f32 {
    if config.muted { 0.0 } else { config.volume }
}

/// Speaker icon for the mute button: crossed out when muted (or at zero),
/// else one, two or three waves by level.
fn speaker_icon(config: &AppConfig) -> &'static str {
    match effective_volume(config) {
        v if v <= 0.0 => "\u{1F507}",
        v if v < 0.34 => "\u{1F508}",
        v if v < 0.67 => "\u{1F509}",
        _ => "\u{1F50A}",
    }
}

fn version_label() -> String {
    format!("UnAmp v{}", env!("CARGO_PKG_VERSION"))
}

impl eframe::App for UnAmpApp {
    /// Playback housekeeping. eframe calls this before every frame and also
    /// while the window is hidden (as long as a repaint is requested), so
    /// tracks keep advancing and media controls keep working when UnAmp is
    /// minimised or on another workspace.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.engine.poll();
        self.poll_now_playing(ctx);
        if self.engine.take_finished() {
            self.next(true, ctx);
        }
        if let Some(path) = self.engine.take_not_found() {
            self.track_not_found(path, ctx);
        }
        self.poll_finder(ctx);
        self.poll_playlists(ctx);
        for command in self.mpris.commands() {
            self.apply_mpris(command, ctx);
        }
        let (state, position) = self.mpris_state();
        self.mpris.update(state, position);
        self.save_session();
        self.take_screenshot(ctx);
        if self.engine.state() == PlayState::Playing {
            // Keeps logic() running while hidden, to catch the end of a track.
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, eframe_frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;

        // The content rect, not viewport().inner_rect: on Wayland a window
        // can't know its position, so inner_rect is always None there.
        let size = ctx.content_rect().size();
        self.config.window_width = Some(size.x);
        self.config.window_height = Some(size.y);

        self.follow_theme(ctx);
        self.library.poll(ctx);
        self.handle_keys(ctx);
        self.update_window_title(ctx);

        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let playing = self.engine.state() == PlayState::Playing;
        self.visualizer.update(dt, playing);
        if playing || self.visualizer.is_animating() {
            ctx.request_repaint();
        } else if self.engine.state() == PlayState::Paused {
            // Keep the paused time display blinking.
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        let custom_frame = !self.config.system_title_bar;
        let radius = if custom_frame {
            frame::corner_radius(ctx, self.palette.frame.radius)
        } else {
            0
        };
        if custom_frame {
            // The skin draws the window's frame, so ask the compositor for
            // its drop shadow (a no-op after the first time, and off KDE/Patina).
            frame::shadow::request(eframe_frame);
        }
        let title = self.window_title.clone();
        let frame_style = self.palette.frame;
        egui::Panel::top("menu")
            .frame(frame::header_frame(ui.style(), &frame_style, radius))
            .show(ui, |ui| {
                // Menus on the left. The right side, for a productivity app's
                // output actions, stays empty: UnAmp is for listening
                // (Patina's ADR-0006).
                let menus = self.menus();
                let mut chosen = None;
                let left = |ui: &mut egui::Ui| chosen = menus.show(ui);
                TitleBar::new(&title, &frame_style)
                    .custom(custom_frame)
                    .menu_bar(true)
                    .span(frame::header_span(ui))
                    .show(ui, left, |_| {});
                if let Some(action) = chosen {
                    self.apply_menu(action, ctx);
                }
            });

        egui::Panel::bottom("status")
            .frame(
                egui::Frame::side_top_panel(ui.style())
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .corner_radius(egui::CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: radius,
                        se: radius,
                    }),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Window size in physical pixels, styled like the version label.
                    let size = ctx.content_rect().size() * ctx.pixels_per_point();
                    ui.label(
                        egui::RichText::new(format!(
                            "{} \u{00D7} {}",
                            size.x.round(),
                            size.y.round()
                        ))
                        .weak()
                        .small(),
                    )
                    .on_hover_text("Window size in pixels");
                    let error = self
                        .engine
                        .error
                        .as_ref()
                        .or(self.playlists.error.as_ref())
                        .or(self.session_error.as_ref())
                        .or(self.eq_profiles_error.as_ref())
                        .or(self.library.network_error.as_ref());
                    let looking = self.finder.is_walking();
                    if error.is_some() || looking || self.engine.state() == PlayState::Loading {
                        ui.separator();
                    }
                    if let Some(err) = error {
                        ui.colored_label(ui.visuals().error_fg_color, err);
                    } else if looking {
                        ui.spinner();
                        ui.label("Looking for moved tracks\u{2026}");
                    } else if self.engine.state() == PlayState::Loading {
                        ui.spinner();
                        ui.label("Opening…");
                    }
                    // The Skins menu holds only controls (Patina's ADR-0017).
                    if !self.skin_errors.is_empty() {
                        ui.separator();
                        let count = self.skin_errors.len();
                        let text = if count == 1 { "1 skin problem".to_string() } else { format!("{count} skin problems") };
                        ui.colored_label(ui.visuals().error_fg_color, text)
                            .on_hover_text(self.skin_errors.join("\n"));
                    }
                    if let Some(notice) = &self.skin_notice {
                        ui.separator();
                        ui.add(egui::Label::new(egui::RichText::new(notice).weak().small()).truncate())
                            .on_hover_text(notice);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(version_label()).weak().small());
                    });
                });
            });

        let tiled = self.config.tile_windows;
        let snapping = self.config.snap_to_grid && !tiled;
        let dragging = ctx.dragged_id().is_some();
        let in_panes = self.in_panes();
        // Panes go edge to edge.
        let central = egui::Frame::central_panel(ui.style());
        let central = if in_panes { central.inner_margin(0) } else { central };
        // The desktop the windows float on, or that the tiles fill.
        let desktop = egui::CentralPanel::default()
            .frame(central)
            .show(ui, |ui| {
                if in_panes {
                    self.show_panes(ui, ctx);
                    return;
                }
                // A whisper of the text colour over the background, so the
                // watermark stays faint whatever the skin's contrast.
                let visuals = ui.visuals();
                let watermark = egui::Color32::from(egui::lerp(
                    egui::Rgba::from(visuals.panel_fill)..=egui::Rgba::from(visuals.text_color()),
                    0.06,
                ));
                if snapping && dragging {
                    paint_grid(ui, ui.max_rect().min, watermark);
                }
                if !tiled {
                    ui.centered_and_justified(|ui| {
                        ui.label(egui::RichText::new("UnAmp").size(64.0).color(watermark));
                    });
                }
            })
            .response
            .rect;
        if !in_panes {
            self.show_windows(ctx, desktop);
        }
        self.snapper
            .finish(ctx, desktop.min + egui::vec2(10.0, 10.0), snapping);

        if custom_frame {
            frame::edges(ctx, radius, self.palette.frame.border);
        }
        track_list::show_dragged(ctx);
        let song = self.engine.current();
        self.song_window.show(ctx, song, self.art.as_ref(), frame_style, custom_frame);
        self.library.show_dialogs(ctx);
        let opened = self.playlist.opened().map(|o| &o.saved);
        if let Some(command) = self.playlists.show_dialog(ctx, self.playlist.tracks(), opened) {
            self.apply(command, ctx);
        }
        duplicates::show(ctx, &mut self.duplicates, &mut self.playlist);
    }

    /// Transparent behind UnAmp's own frame, so its rounded corners show the
    /// desktop; the panels paint everything else.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        frame::clear_color(visuals, !self.config.system_title_bar)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Called for every window. The end of a drag belongs to the one it
        // began in, and Patina gives it to whichever asks first.
        let pressed = |e: &egui::Event| matches!(e, egui::Event::PointerButton { pressed: true, .. });
        if raw_input.events.iter().any(pressed) {
            self.pressed_in = raw_input.viewport_id;
        }
        if raw_input.viewport_id == self.pressed_in {
            frame::release_grab(ctx, raw_input);
        }
        patina::ime::drop_repeated_preedits(ctx, raw_input);
        patina::kinetic::glide(ctx, raw_input);
    }

    fn on_exit(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        self.playlists.flush();
        self.poll_playlists(&egui::Context::default());
        self.save_session();
        self.config.browse_path = Some(self.library.current_dir.clone());
        if !self.first_panes {
            self.config.panes = Some(self.panes.entry(Some));
        }
        self.config.save();
    }
}

/// What the menu bar's items do: a command, or a setting of the app's own.
#[derive(Debug, Clone, PartialEq)]
enum MenuAction {
    Do(Command),
    SystemTitleBar,
    PlaylistEditor,
    /// Open or close a tab of the pane area.
    Pane(Item),
    ResetLayout,
    TileWindows,
    SnapToGrid,
    /// Switch to the skin of this name.
    Skin(String),
    ReloadSkins,
    CopySkins,
    OpenSkinsFolder,
}

/// The tabs a window is in the pane area.
fn window_items(window: Window) -> &'static [Item] {
    match window {
        Window::Player => &[Item::Player],
        Window::Equalizer => &[Item::Equalizer],
        Window::Playlist => &[Item::Queue, Item::Playlist],
        Window::Library => &[Item::Library],
        Window::Waveform => &[Item::Waveform],
    }
}

/// Where the classic-skin windows go.
enum ClassicPlace {
    /// Floating windows, stacked from this point by default.
    Floating(egui::Pos2),
    /// Pinned flush down the tiled layout's column from this point.
    Tiled(egui::Pos2),
}

/// A window pinned into the tiled layout: not movable or resizable (the
/// caller fixes its position or rect), and without a shadow over its
/// neighbours.
fn pinned<'a>(window: egui::Window<'a>, ctx: &egui::Context) -> egui::Window<'a> {
    window
        .resizable(false)
        .constrain(false)
        .frame(egui::Frame::window(&ctx.global_style()).shadow(egui::Shadow::NONE))
}

/// Faint dots on the snapping grid, shown while a window is being dragged.
fn paint_grid(ui: &egui::Ui, origin: egui::Pos2, color: egui::Color32) {
    let rect = ui.max_rect();
    let painter = ui.painter();
    let color = color.gamma_multiply(2.5);
    let step = layout::GRID * 2.0;
    let mut y = origin.y + 10.0;
    while y < rect.bottom() {
        let mut x = origin.x + 10.0;
        while x < rect.right() {
            painter.circle_filled(egui::pos2(x, y), 1.0, color);
            x += step;
        }
        y += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(volume: f32, muted: bool) -> AppConfig {
        AppConfig {
            volume,
            muted,
            ..Default::default()
        }
    }

    #[test]
    fn muting_silences_without_losing_the_level() {
        let muted = config(0.7, true);
        assert_eq!(effective_volume(&muted), 0.0);
        assert_eq!(muted.volume, 0.7);
        assert_eq!(effective_volume(&config(0.7, false)), 0.7);
    }

    #[test]
    fn speaker_icon_follows_mute_and_level() {
        assert_eq!(speaker_icon(&config(0.9, true)), "\u{1F507}");
        assert_eq!(speaker_icon(&config(0.0, false)), "\u{1F507}");
        assert_eq!(speaker_icon(&config(0.2, false)), "\u{1F508}");
        assert_eq!(speaker_icon(&config(0.5, false)), "\u{1F509}");
        assert_eq!(speaker_icon(&config(0.9, false)), "\u{1F50A}");
    }
}
