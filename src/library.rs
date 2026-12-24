//! Folder browsing: the sidebar (locations, path bar, subfolders) and the
//! current folder's track list, whose tags are read on a worker thread.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use crate::locations::{self, Location};
use crate::metadata::{self, TrackInfo};
use crate::network::{self, Network};
use crate::playlists::LIBRARY_HINT;
use crate::search::Search;
use patina::tree::FolderTree;

pub const ROW_HEIGHT: f32 = 22.0;
/// Only folders with at most this many subfolders get album sections, so
/// opening a collection's root doesn't list every artist over the network.
const MAX_ALBUM_FOLDERS: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub path: PathBuf,
    pub name: String,
    /// `None` until the tag reader gets to it.
    pub info: Option<TrackInfo>,
    /// Looked for and not found (see `finder`).
    pub missing: bool,
}

impl Track {
    pub fn new(path: PathBuf) -> Self {
        let name = metadata::file_stem(&path);
        Self {
            path,
            name,
            info: None,
            missing: false,
        }
    }

    /// The same track in a file that has moved.
    pub fn move_to(&mut self, path: PathBuf) {
        self.name = metadata::file_stem(&path);
        self.path = path;
        self.missing = false;
    }

    pub fn title(&self) -> String {
        match &self.info {
            Some(info) => info.display_title(&self.path),
            None => self.name.clone(),
        }
    }

    pub fn duration(&self) -> Option<std::time::Duration> {
        self.info.as_ref().and_then(|i| i.duration)
    }
}

/// Tracks being dragged out of the Media Library, as egui's drag payload.
pub struct Dragged(pub Vec<Track>);

/// Gives fresh tags to every copy of the file at `path`, which is therefore
/// there. Returns whether that told us anything new.
pub fn set_info(tracks: &mut [Track], path: &Path, info: &TrackInfo) -> bool {
    let mut changed = false;
    for track in tracks.iter_mut().filter(|t| t.path == path) {
        track.missing = false;
        if track.info.as_ref() != Some(info) {
            track.info = Some(info.clone());
            changed = true;
        }
    }
    changed
}

/// What the user did in a track list.
pub enum TrackAction {
    /// Play this folder from the given track.
    Play(usize),
    /// Put the track right after the one that's playing.
    PlayNext(usize),
    /// Put the track at the end of the queue.
    AddToQueue(usize),
    /// Append the track to the playlist.
    AddToPlaylist(usize),
    /// Play just these tracks (an album section).
    PlayAlbum(Range<usize>),
    /// Put these tracks at the end of the queue.
    QueueAlbum(Range<usize>),
    /// Append these tracks to the playlist.
    AddAlbumToPlaylist(Range<usize>),
    /// Mark this folder as a library, for playlists to be kept in.
    UseAsLibrary(PathBuf),
    /// Open the Song Info window on this song.
    ShowInfo(PathBuf),
}

/// A subfolder of the current folder whose tracks are listed under a
/// header, so an artist folder shows every album at once.
#[derive(Debug, Clone)]
pub struct Section {
    pub dir: PathBuf,
    pub name: String,
    /// Where its tracks sit in `Library::tracks`.
    pub tracks: Range<usize>,
}

/// Labels shared by every track context menu, so they read the same everywhere.
pub const PLAY_NEXT: &str = "\u{23ED} Play next";
pub const ADD_TO_QUEUE: &str = "\u{2795} Add to queue";
pub const ADD_TO_PLAYLIST: &str = "\u{1F3B6} Add to playlist";
pub const SHOW_INFO: &str = "\u{2139} Show info";
const USE_AS_LIBRARY: &str = "\u{1F4DA} Use as library";

enum ScanMsg {
    /// A subfolder's audio files, appended after what's already listed.
    Section {
        generation: u64,
        dir: PathBuf,
        name: String,
        paths: Vec<PathBuf>,
    },
    Info {
        generation: u64,
        index: usize,
        info: TrackInfo,
    },
}

pub struct Library {
    pub current_dir: PathBuf,
    subdirs: Vec<(PathBuf, String)>,
    /// The folder's own tracks, then each section's, in display order.
    pub tracks: Vec<Track>,
    pub sections: Vec<Section>,
    pending_nav: Option<PathBuf>,
    path_edit: String,
    path_error: Option<String>,
    scan_error: Option<String>,
    storage_locations: Vec<Location>,
    network_locations: Vec<Location>,
    /// Bumped on every scan so a slow tag reader for the previous folder is ignored.
    generation: Arc<AtomicU64>,
    tx: mpsc::Sender<ScanMsg>,
    rx: mpsc::Receiver<ScanMsg>,
    selected: Option<usize>,
    /// The sidebar tree, rooted at the current location.
    pub tree: FolderTree,
    /// Search under the tree's root; while active it replaces the track list.
    pub search: Search,
    /// The folder of the search result last clicked, which the tree
    /// highlights instead of the current folder while searching.
    search_focus: Option<PathBuf>,
    /// GVfs, for the network's servers and shares (ADR-0032).
    network: Network,
    /// Network shares mounted through GVfs, by UnAmp or anything else.
    network_mounts: Vec<network::Mount>,
    /// Shown in place of the tracks while browsing the network or a server.
    network_view: Option<NetworkView>,
    /// A share being mounted, to open once it is.
    connecting: Option<String>,
    /// Servers' questions, answered one at a time.
    asking: Vec<Asking>,
    /// Why the last connection or unmount failed, shown in the status bar.
    pub network_error: Option<String>,
    /// The sidebar's locations or the open folder may have changed, and
    /// with them where to look for playlists; taken by the app.
    pub places_changed: bool,
}

/// The network's servers, or a server's shares.
struct NetworkView {
    uri: String,
    /// `None` while GVfs looks.
    listing: Option<Result<Vec<network::Place>, String>>,
}

/// A server's question for the user, being answered.
struct Asking {
    ask: network::Ask,
    user: String,
    domain: String,
    password: String,
    anonymous: bool,
    save: network::Save,
    /// Whether a field has been given the keys.
    focused: bool,
}

impl Library {
    /// Creates a library rooted at `initial_dir`, or ~/Music, or home.
    pub fn new(initial_dir: Option<PathBuf>, ctx: &egui::Context) -> Self {
        let dir = initial_dir.filter(|p| p.is_dir()).unwrap_or_else(|| {
            dirs::audio_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Music")))
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")))
        });
        let (tx, rx) = mpsc::channel();
        let mut lib = Self {
            path_edit: dir.display().to_string(),
            current_dir: dir.clone(),
            subdirs: Vec::new(),
            tracks: Vec::new(),
            sections: Vec::new(),
            pending_nav: None,
            path_error: None,
            scan_error: None,
            storage_locations: Vec::new(),
            network_locations: Vec::new(),
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
            selected: None,
            tree: FolderTree::new(dir.clone(), String::new()),
            search: Search::default(),
            search_focus: None,
            network: Network::new(ctx),
            network_mounts: Vec::new(),
            network_view: None,
            connecting: None,
            asking: Vec::new(),
            network_error: None,
            places_changed: true,
        };
        lib.scan_locations();
        let (root, label) = lib.location_for(&lib.current_dir);
        lib.tree.set_root(root, label);
        lib.tree.reveal(&dir);
        lib.scan(ctx);
        lib
    }

    /// The places the sidebar lists, as (path, label): Home, Music,
    /// Computer, then storage and network mounts.
    fn locations(&self) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        if let Some(home) = dirs::home_dir() {
            out.push((home, "Home".to_string()));
        }
        if let Some(music) = dirs::audio_dir().filter(|p| p.is_dir()) {
            out.push((music, "Music".to_string()));
        }
        out.push((PathBuf::from("/"), "Computer".to_string()));
        for loc in self.storage_locations.iter().chain(&self.network_locations) {
            out.push((loc.path.clone(), loc.label.clone()));
        }
        for mount in &self.network_mounts {
            out.push((mount.path.clone(), mount.name.clone()));
        }
        out
    }

    /// Folders that may be library roots: the sidebar's locations, and the
    /// open folder and those above it.
    pub fn library_candidates(&self) -> impl Iterator<Item = PathBuf> {
        let locations = self.locations().into_iter().map(|(path, _)| path);
        locations.chain(self.current_dir.ancestors().map(Path::to_path_buf))
    }

    /// The open folder, unless the network is shown in its place.
    pub fn open_folder(&self) -> Option<&Path> {
        self.network_view.is_none().then_some(self.current_dir.as_path())
    }

    /// The most specific sidebar location containing `path`, for rooting
    /// the tree when you navigate by path bar.
    fn location_for(&self, path: &Path) -> (PathBuf, String) {
        self.locations()
            .into_iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .unwrap_or_else(|| (PathBuf::from("/"), "Computer".to_string()))
    }

    /// The tracks the list shows: search results while searching, else the folder's.
    /// None while the network is shown, so nothing plays from the folder
    /// behind it.
    pub fn visible_tracks(&self) -> &[Track] {
        if self.search.is_active() {
            &self.search.tracks
        } else if self.network_view.is_some() {
            &[]
        } else {
            &self.tracks
        }
    }

    /// What the track list's header says while the network or a server is
    /// shown in its place.
    pub fn network_title(&self) -> Option<&str> {
        let view = self.network_view.as_ref()?;
        Some(if view.uri == network::ROOT { "Network" } else { &view.uri })
    }

    fn scan_locations(&mut self) {
        // Screenshots for the docs shouldn't show the user's drives and shares.
        if crate::screenshot::requested().is_some() {
            return;
        }
        let home = dirs::home_dir();
        let (storage, network) = locations::mounted_locations(home.as_deref());
        self.storage_locations = storage;
        self.network_locations = network;
    }

    fn scan(&mut self, ctx: &egui::Context) {
        self.subdirs.clear();
        self.tracks.clear();
        self.sections.clear();
        self.scan_error = None;
        self.selected = None;
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;

        let rd = match std::fs::read_dir(&self.current_dir) {
            Ok(rd) => rd,
            Err(e) => {
                self.scan_error = Some(if e.kind() == std::io::ErrorKind::PermissionDenied {
                    "Cannot read this folder: permission denied".to_string()
                } else {
                    format!("Cannot read this folder: {e}")
                });
                return;
            }
        };

        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // d_type from readdir avoids a stat per entry on network mounts;
            // only symlinks need following.
            let is_dir = match entry.file_type() {
                Ok(ft) if ft.is_symlink() => path.is_dir(),
                Ok(ft) => ft.is_dir(),
                Err(_) => false,
            };
            if is_dir {
                self.subdirs.push((path, name));
            } else if metadata::is_audio(&path) {
                self.tracks.push(Track::new(path));
            }
        }
        self.subdirs
            .sort_by_key(|(_, name)| name.to_lowercase());
        self.tracks.sort_by_key(|t| t.name.to_lowercase());

        // One sequential worker per folder: gentle on a NAS. It lists the
        // subfolders first, so the sections settle before tags stream in
        // top to bottom.
        let mut paths: Vec<PathBuf> = self.tracks.iter().map(|t| t.path.clone()).collect();
        let subdirs = if self.subdirs.len() <= MAX_ALBUM_FOLDERS {
            self.subdirs.clone()
        } else {
            Vec::new()
        };
        let current = self.generation.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cancelled = || current.load(Ordering::Relaxed) != generation;
            for (dir, name) in subdirs {
                if cancelled() {
                    return;
                }
                let found = audio_files(&dir);
                if found.is_empty() {
                    continue;
                }
                paths.extend(found.iter().cloned());
                let msg = ScanMsg::Section { generation, dir, name, paths: found };
                if tx.send(msg).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            for (index, path) in paths.iter().enumerate() {
                if cancelled() {
                    return;
                }
                let info = metadata::read_track_info(path);
                if tx.send(ScanMsg::Info { generation, index, info }).is_err() {
                    return;
                }
                if index % 8 == 7 {
                    ctx.request_repaint();
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn navigate(&mut self, dir: PathBuf) {
        self.pending_nav = Some(dir);
    }

    /// Opens a URI: the network or a server is listed in place of the
    /// tracks, and a share is mounted, then opened as a folder.
    fn open_uri(&mut self, uri: &str) {
        let uri = uri.trim().to_string();
        self.network_error = None;
        if network::is_listing(&uri) {
            self.path_edit = uri.clone();
            self.path_error = None;
            self.network.list(&uri);
            self.network_view = Some(NetworkView { uri, listing: None });
        } else {
            self.network.mount(&uri);
            self.connecting = Some(uri);
        }
    }

    /// The GVfs share whose folder is `dir`, if it's one's top.
    fn mount_at(&self, dir: &Path) -> Option<&network::Mount> {
        self.network_mounts.iter().find(|m| m.path == dir)
    }

    fn network_event(&mut self, event: network::Event) {
        match event {
            network::Event::Listed { uri, result } => {
                if let Some(view) = self.network_view.as_mut().filter(|v| v.uri == uri) {
                    view.listing = Some(result);
                }
            }
            network::Event::Mounted { uri, result } => {
                if self.connecting.as_ref() != Some(&uri) {
                    return;
                }
                self.connecting = None;
                match result {
                    Ok(path) => self.navigate(path),
                    Err(Some(e)) => {
                        self.network_error = Some(format!("Couldn't connect to {uri}: {e}"))
                    }
                    Err(None) => {}
                }
            }
            network::Event::Unmounted { result } => {
                if let Err(Some(e)) = result {
                    self.network_error = Some(format!("Couldn't unmount: {e}"));
                }
            }
            network::Event::Mounts(mounts) => {
                // Out of a share that's gone, to its server.
                let gone = self
                    .network_mounts
                    .iter()
                    .find(|m| {
                        self.network_view.is_none()
                            && self.current_dir.starts_with(&m.path)
                            && !mounts.iter().any(|n| n.path == m.path)
                    })
                    .map(|m| network::server_of(&m.uri));
                // Screenshots for the docs shouldn't show the user's shares.
                if crate::screenshot::requested().is_none() {
                    self.network_mounts = mounts;
                    self.places_changed = true;
                }
                if let Some(server) = gone {
                    self.open_uri(&server);
                }
            }
            network::Event::Ask(ask) => {
                let (user, domain) = match &ask.kind {
                    network::AskKind::Password { user, domain, .. } => {
                        (user.clone(), domain.clone())
                    }
                    network::AskKind::Question(_) => Default::default(),
                };
                self.asking.push(Asking {
                    ask,
                    user,
                    domain,
                    password: String::new(),
                    anonymous: false,
                    save: network::Save::ForSession,
                    focused: false,
                });
            }
            network::Event::Withdrawn(id) => self.asking.retain(|a| a.ask.id != id),
        }
    }

    /// Applies pending navigation and incoming tags. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for event in self.network.events() {
            self.network_event(event);
        }
        if let Some(dir) = self.pending_nav.take() {
            self.network_view = None;
            self.search_focus = None;
            self.current_dir = dir;
            self.path_edit = self.current_dir.display().to_string();
            self.path_error = None;
            self.scan_locations();
            if !self.current_dir.starts_with(self.tree.root()) {
                let (root, label) = self.location_for(&self.current_dir);
                self.tree.set_root(root, label);
            }
            // Entering a folder re-lists it, so the tree picks up changes.
            self.tree.refresh(&self.current_dir);
            self.tree.reveal(&self.current_dir);
            self.scan(ctx);
            self.places_changed = true;
        }
        self.tree.poll();
        let now = ctx.input(|i| i.time);
        self.search.poll(self.tree.root(), now, ctx);
        let current = self.generation.load(Ordering::Relaxed);
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                ScanMsg::Section { generation, dir, name, paths } if generation == current => {
                    let start = self.tracks.len();
                    self.tracks.extend(paths.into_iter().map(Track::new));
                    let tracks = start..self.tracks.len();
                    self.sections.push(Section { dir, name, tracks });
                }
                ScanMsg::Info { generation, index, info } if generation == current => {
                    if let Some(track) = self.tracks.get_mut(index) {
                        track.info = Some(info);
                    }
                }
                _ => {}
            }
        }
    }

    /// Renders the left-hand sidebar: locations, the saved playlists (drawn
    /// by `playlists`), path bar, subfolders. Returns a folder to use as a
    /// library, if one was picked in the tree.
    pub fn show_sidebar(&mut self, ui: &mut egui::Ui, playlists: impl FnOnce(&mut egui::Ui)) -> Option<PathBuf> {
        // Long folder or share names are cut short with "…" (the full path
        // is on hover) instead of widening the window over its neighbours.
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let mut nav_to: Option<PathBuf> = None;
        // A clicked location becomes the tree's root, even if it's inside another.
        let mut new_root: Option<(PathBuf, String)> = None;

        ui.label(egui::RichText::new("LOCATIONS").weak().small());
        let mut places: Vec<(PathBuf, &str, &str)> = Vec::new();
        if let Some(home) = dirs::home_dir() {
            places.push((home, "\u{1F3E0}", "Home"));
        }
        if let Some(music) = dirs::audio_dir().filter(|p| p.is_dir()) {
            places.push((music, "\u{1F3B5}", "Music"));
        }
        places.push((PathBuf::from("/"), "\u{1F4BB}", "Computer"));
        // Nothing local is current while the network is shown.
        let local = self.network_view.is_none();
        for (path, icon, label) in places {
            let is_current = local && path == self.tree.root();
            if ui
                .selectable_label(is_current, format!("{icon} {label}"))
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                new_root = Some((path.clone(), label.to_string()));
                nav_to = Some(path);
            }
        }
        ui.add_space(8.0);

        if !self.storage_locations.is_empty() {
            ui.label(egui::RichText::new("STORAGE").weak().small());
            for loc in &self.storage_locations {
                let is_current = local && loc.path == self.tree.root();
                if ui
                    .selectable_label(is_current, format!("\u{1F4BE} {}", loc.label))
                    .on_hover_text(&loc.detail)
                    .clicked()
                {
                    new_root = Some((loc.path.clone(), loc.label.clone()));
                    nav_to = Some(loc.path.clone());
                }
            }
            ui.add_space(8.0);
        }

        // The network through GVfs, Linux's (ADR-0032), then what's mounted:
        // classic mounts, then GVfs shares, which can be unmounted here.
        let browsable = cfg!(target_os = "linux");
        if browsable || !self.network_locations.is_empty() {
            ui.label(egui::RichText::new("NETWORK").weak().small());
        }
        let mut open_uri: Option<String> = None;
        let mut unmount: Option<String> = None;
        if browsable
            && ui
                .selectable_label(!local, "\u{1F5A7} Network")
                .on_hover_text("Servers on the network, and their shares")
                .clicked()
        {
            open_uri = Some(network::ROOT.to_string());
        }
        for loc in &self.network_locations {
            let is_current = local && loc.path == self.tree.root();
            if ui
                .selectable_label(is_current, format!("\u{1F310} {}", loc.label))
                .on_hover_text(&loc.detail)
                .clicked()
            {
                new_root = Some((loc.path.clone(), loc.label.clone()));
                nav_to = Some(loc.path.clone());
            }
        }
        for mount in &self.network_mounts {
            let is_current = local && mount.path == self.tree.root();
            // The unmount button first, at the right, so a long name is cut
            // short before it rather than pushing it out.
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new("\u{23CF}").frame(false))
                    .on_hover_text(format!("Unmount {}", mount.name))
                    .clicked()
                {
                    unmount = Some(mount.uri.clone());
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui
                        .selectable_label(is_current, format!("\u{1F310} {}", mount.name))
                        .on_hover_text(&mount.uri)
                        .clicked()
                    {
                        new_root = Some((mount.path.clone(), mount.name.clone()));
                        nav_to = Some(mount.path.clone());
                    }
                });
            });
        }
        if let Some(uri) = &self.connecting {
            ui.label(egui::RichText::new(format!("Connecting to {uri}\u{2026}")).weak().small());
        }
        if browsable || !self.network_locations.is_empty() {
            ui.add_space(8.0);
        }

        playlists(ui);
        ui.add_space(8.0);

        ui.separator();
        ui.add_space(4.0);

        // Editable path bar + up button
        ui.horizontal(|ui| {
            // Up from a share's top is its server, and from a server the network.
            let up_uri = match &self.network_view {
                Some(view) if view.uri != network::ROOT => Some(network::server_of(&view.uri)),
                Some(_) => None,
                None => self
                    .mount_at(&self.current_dir)
                    .map(|m| network::server_of(&m.uri)),
            };
            let has_parent = up_uri.is_some() || (local && self.current_dir.parent().is_some());
            if ui
                .add_enabled(has_parent, egui::Button::new("\u{2B06}"))
                .on_hover_text("Parent folder")
                .clicked()
            {
                if let Some(uri) = up_uri {
                    open_uri = Some(uri);
                } else if let Some(p) = self.current_dir.parent() {
                    nav_to = Some(p.to_path_buf());
                }
            }

            let resp = ui.add(
                patina::dialog::text_edit(ui, &mut self.path_edit)
                    .desired_width(ui.available_width())
                    .font(egui::TextStyle::Monospace),
            );
            if resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && network::is_uri(&self.path_edit)
            {
                open_uri = Some(self.path_edit.trim().to_string());
            } else if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let candidate =
                    locations::expand_typed_path(&self.path_edit, dirs::home_dir().as_deref());
                if candidate.is_dir() {
                    nav_to = Some(candidate);
                } else if candidate.is_file() {
                    if let Some(parent) = candidate.parent() {
                        nav_to = Some(parent.to_path_buf());
                    }
                } else {
                    self.path_error = Some(format!("No such folder: {}", candidate.display()));
                }
            }
            if resp.changed() {
                self.path_error = None;
            }
        });
        if let Some(err) = &self.path_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        ui.add_space(4.0);
        ui.separator();

        ui.add_space(4.0);
        ui.label(egui::RichText::new("FOLDERS").weak().small());
        let highlight = match &self.search_focus {
            Some(folder) if self.search.is_active() => folder,
            _ if !local => Path::new(""),
            _ => &self.current_dir,
        };
        let mut library = None;
        let mut menu = |ui: &mut egui::Ui, path: &Path, _folder: bool| {
            if ui.button(USE_AS_LIBRARY).on_hover_text(LIBRARY_HINT).clicked() {
                library = Some(path.to_path_buf());
            }
        };
        if let Some(path) = self.tree.show_with_menu(ui, highlight, &mut menu) {
            nav_to = Some(path);
        }

        if let Some((root, label)) = new_root {
            self.tree.set_root(root, label);
        }
        if let Some(nav) = nav_to {
            self.navigate(nav);
        }
        if let Some(uri) = open_uri {
            self.open_uri(&uri);
        }
        if let Some(uri) = unmount {
            self.network.unmount(&uri);
        }
        library
    }

    /// The network's servers or a server's shares, as rows: a server opens
    /// its shares, a share mounts and opens.
    fn show_network(&mut self, ui: &mut egui::Ui) {
        let Some(view) = &self.network_view else {
            return;
        };
        let mut open: Option<String> = None;
        match &view.listing {
            None => {
                ui.centered_and_justified(|ui| ui.label("Looking\u{2026}"));
            }
            Some(Err(e)) => {
                ui.centered_and_justified(|ui| ui.label(format!("Can't list {}: {e}", view.uri)));
            }
            Some(Ok(places)) if places.iter().all(|p| p.hidden()) => {
                ui.centered_and_justified(|ui| {
                    ui.label(if view.uri == network::ROOT {
                        "No servers found. Type one into the path bar, as smb://host/"
                    } else {
                        "No shares on this server"
                    })
                });
            }
            Some(Ok(places)) => {
                let shown: Vec<&network::Place> = places.iter().filter(|p| !p.hidden()).collect();
                egui::ScrollArea::vertical()
                    .id_salt("network_rows")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, shown.len(), |ui, range| {
                        for i in range {
                            let place = shown[i];
                            let connecting = self.connecting.as_ref() == Some(&place.uri);
                            if place_row(ui, i, place, connecting)
                                .on_hover_text(&place.uri)
                                .clicked()
                            {
                                open = Some(place.uri.clone());
                            }
                        }
                    });
            }
        }
        if let Some(uri) = open {
            self.open_uri(&uri);
        }
    }

    /// A server's question: a password, as Nautilus asks for one, or a
    /// choice such as whether to trust a host.
    pub fn show_dialogs(&mut self, ctx: &egui::Context) {
        let Some(asking) = self.asking.first_mut() else {
            return;
        };
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::new(("ask", asking.ask.id))).show(ctx, |ui| {
            ui.set_width(380.0);
            let mut lines = asking.ask.message.lines().filter(|l| !l.trim().is_empty());
            ui.heading(lines.next().unwrap_or("Connect"));
            for line in lines {
                ui.label(line);
            }
            ui.add_space(8.0);
            match &asking.ask.kind {
                network::AskKind::Password {
                    need_user,
                    need_domain,
                    need_password,
                    anonymous,
                    can_save,
                    ..
                } => {
                    if *anonymous {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut asking.anonymous, false, "Registered user");
                            ui.radio_value(&mut asking.anonymous, true, "Anonymous");
                        });
                        ui.add_space(4.0);
                    }
                    ui.add_enabled_ui(!asking.anonymous, |ui| {
                        // The keys go to the first field that wants something.
                        let mut focus = !std::mem::replace(&mut asking.focused, true);
                        egui::Grid::new("credentials")
                            .num_columns(2)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                let mut field =
                                    |ui: &mut egui::Ui, label: &str, text: &mut String, password: bool| {
                                        ui.label(label);
                                        let edit = patina::dialog::text_edit(ui, text);
                                        let resp = ui.add(edit.password(password).desired_width(260.0));
                                        if focus && (text.is_empty() || password) {
                                            resp.request_focus();
                                            focus = false;
                                        }
                                        ui.end_row();
                                    };
                                if *need_user {
                                    field(ui, "Username", &mut asking.user, false);
                                }
                                if *need_domain {
                                    field(ui, "Domain", &mut asking.domain, false);
                                }
                                if *need_password {
                                    field(ui, "Password", &mut asking.password, true);
                                }
                            });
                        if *can_save {
                            ui.add_space(6.0);
                            ui.radio_value(
                                &mut asking.save,
                                network::Save::Never,
                                "Forget password immediately",
                            );
                            ui.radio_value(
                                &mut asking.save,
                                network::Save::ForSession,
                                "Remember until you log out",
                            );
                            ui.radio_value(
                                &mut asking.save,
                                network::Save::Permanently,
                                "Remember forever",
                            );
                        }
                    });
                    ui.add_space(12.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        patina::dialog::buttons(ui);
                        if ui.add(patina::dialog::primary(ui, "Connect")).clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            answer = Some(network::Answer::Password {
                                anonymous: asking.anonymous,
                                user: asking.user.clone(),
                                domain: asking.domain.clone(),
                                password: std::mem::take(&mut asking.password),
                                save: asking.save,
                            });
                        }
                        if ui.button("Cancel").clicked() {
                            answer = Some(network::Answer::Cancel);
                        }
                    });
                }
                network::AskKind::Question(choices) => {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        patina::dialog::buttons(ui);
                        for (i, choice) in choices.iter().enumerate().rev() {
                            if ui.button(choice).clicked() {
                                answer = Some(network::Answer::Choice(i));
                            }
                        }
                    });
                }
            }
        });
        if modal.should_close() {
            answer = answer.or(Some(network::Answer::Cancel));
        }
        if let Some(answer) = answer {
            let asking = self.asking.remove(0);
            if matches!(answer, network::Answer::Cancel) && self.asking.is_empty() {
                self.connecting = None;
            }
            self.network.answer(asking.ask.id, answer);
        }
    }

    /// Renders the current folder's tracks, or the search results while
    /// searching. Double-click plays the list from that track; the context
    /// menu queues or adds to the playlist instead.
    pub fn show_tracks(&mut self, ui: &mut egui::Ui, playing: Option<&Path>) -> Option<TrackAction> {
        if self.network_view.is_some() {
            self.show_network(ui);
            return None;
        }
        let searching = self.search.is_active();
        if searching && self.search.tracks.is_empty() {
            ui.centered_and_justified(|ui| {
                if self.search.running {
                    ui.label("Searching…");
                } else if self.search.folders.is_empty() {
                    ui.label(format!("Nothing matches in {}", self.tree.root_label()));
                } else {
                    ui.label("No tracks match, only folders (above)");
                }
            });
            return None;
        }
        if let Some(err) = self.scan_error.as_ref().filter(|_| !searching) {
            ui.centered_and_justified(|ui| ui.label(err.as_str()));
            return None;
        }
        if !searching && self.tracks.is_empty() && self.subdirs.is_empty() {
            ui.centered_and_justified(|ui| ui.label("This folder is empty"));
            return None;
        }

        let mut action = None;
        let mut open_folder = None;
        let mut focus = None;
        let list: &[Track] = if searching { &self.search.tracks } else { &self.tracks };
        let rows = if searching {
            (0..list.len()).map(|index| Row::Track { index, number: index }).collect()
        } else {
            folder_rows(&self.subdirs, &self.sections, list.len())
        };
        let root = self.tree.root();
        let sections = &self.sections;
        let selected = &mut self.selected;
        egui::ScrollArea::vertical()
            .id_salt(if searching { "search_rows" } else { "folder_rows" })
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                for row in &rows[range] {
                    let (index, number) = match *row {
                        Row::Folder(i) => {
                            let (path, name) = &self.subdirs[i];
                            let resp = folder_row(ui, i, name).on_hover_text(path.display().to_string());
                            if resp.clicked() {
                                open_folder = Some(path.clone());
                            }
                            patina::menu::context(&resp, |ui| {
                                if ui.button("\u{1F4C2} Open").clicked() {
                                    open_folder = Some(path.clone());
                                }
                                if ui.button(USE_AS_LIBRARY).on_hover_text(LIBRARY_HINT).clicked() {
                                    action = Some(TrackAction::UseAsLibrary(path.clone()));
                                }
                            });
                            continue;
                        }
                        Row::Header(s) => {
                            let section = &sections[s];
                            let tracks = &list[section.tracks.clone()];
                            let resp = section_header(ui, &section.name, tracks)
                                .on_hover_text("Double-click to play this album, or drag it into a playlist");
                            if resp.drag_started() {
                                resp.dnd_set_drag_payload(Dragged(tracks.to_vec()));
                            }
                            if resp.double_clicked() {
                                action = Some(TrackAction::PlayAlbum(section.tracks.clone()));
                            }
                            patina::menu::context(&resp, |ui| {
                                if ui.button("\u{25B6} Play album").clicked() {
                                    action = Some(TrackAction::PlayAlbum(section.tracks.clone()));
                                }
                                if ui.button(ADD_TO_QUEUE).clicked() {
                                    action = Some(TrackAction::QueueAlbum(section.tracks.clone()));
                                }
                                if ui.button(ADD_TO_PLAYLIST).clicked() {
                                    action =
                                        Some(TrackAction::AddAlbumToPlaylist(section.tracks.clone()));
                                }
                                if ui.button("\u{1F4C2} Open folder").clicked() {
                                    open_folder = Some(section.dir.clone());
                                }
                            });
                            continue;
                        }
                        Row::Track { index, number } => (index, number),
                    };
                    let track = &list[index];
                    // Results come from all over, so show where each one lives.
                    let title = match track.path.parent().and_then(|p| p.strip_prefix(root).ok()) {
                        Some(folder) if searching && !folder.as_os_str().is_empty() => {
                            format!("{}  —  {}", track.title(), folder.display())
                        }
                        _ => track.title(),
                    };
                    let resp = track_row(
                        ui,
                        number,
                        &title,
                        track.duration(),
                        playing == Some(track.path.as_path()),
                        *selected == Some(index),
                        egui::Sense::click_and_drag(),
                    );
                    if resp.drag_started() {
                        resp.dnd_set_drag_payload(Dragged(vec![track.clone()]));
                    }
                    if resp.double_clicked() {
                        action = Some(TrackAction::Play(index));
                    } else if resp.clicked() {
                        *selected = Some(index);
                        if searching {
                            focus = track.path.parent().map(Path::to_path_buf);
                        }
                    }
                    patina::menu::context(&resp, |ui| {
                        if ui.button("\u{25B6} Play").clicked() {
                            action = Some(TrackAction::Play(index));
                        }
                        if ui.button(PLAY_NEXT).clicked() {
                            action = Some(TrackAction::PlayNext(index));
                        }
                        if ui.button(ADD_TO_QUEUE).clicked() {
                            action = Some(TrackAction::AddToQueue(index));
                        }
                        if ui.button(ADD_TO_PLAYLIST).clicked() {
                            action = Some(TrackAction::AddToPlaylist(index));
                        }
                        if ui.button(SHOW_INFO).clicked() {
                            action = Some(TrackAction::ShowInfo(track.path.clone()));
                        }
                    });
                }
            });
        if let Some(path) = open_folder {
            self.navigate(path);
        }
        // Point the tree at a clicked result's folder without leaving the search.
        if let Some(folder) = focus {
            self.tree.reveal(&folder);
            self.search_focus = Some(folder);
        }
        action
    }
}

/// One row of the folder view.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    /// A subfolder, by index into `subdirs`.
    Folder(usize),
    /// An album section's header, by index into `sections`.
    Header(usize),
    /// A track by index into the list, numbered from 0 within its section.
    Track { index: usize, number: usize },
}

/// The folder view, top to bottom: subfolders that aren't albums (nothing
/// playable directly inside), the folder's own tracks, then each album
/// under its header.
fn folder_rows(subdirs: &[(PathBuf, String)], sections: &[Section], track_count: usize) -> Vec<Row> {
    let mut rows: Vec<Row> = (0..subdirs.len())
        .filter(|&i| !sections.iter().any(|s| s.dir == subdirs[i].0))
        .map(Row::Folder)
        .collect();
    let loose = sections.first().map_or(track_count, |s| s.tracks.start);
    rows.extend((0..loose).map(|index| Row::Track { index, number: index }));
    for (s, section) in sections.iter().enumerate() {
        rows.push(Row::Header(s));
        let start = section.tracks.start;
        rows.extend(section.tracks.clone().map(|index| Row::Track { index, number: index - start }));
    }
    rows
}

/// A folder's audio files, sorted by name like the folder view.
fn audio_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter(|e| !e.file_type().is_ok_and(|ft| ft.is_dir()))
        .map(|e| e.path())
        .filter(|p| metadata::is_audio(p))
        .collect();
    files.sort_by_key(|p| metadata::file_stem(p).to_lowercase());
    files
}

/// An album section's header: the folder name in bold over a rule, with
/// the track count and total length on the right.
fn section_header(ui: &mut egui::Ui, name: &str, tracks: &[Track]) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::click_and_drag());
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    if resp.hovered() {
        painter.rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.widgets.hovered.weak_bg_fill);
    }
    let y = rect.bottom() - 0.5;
    painter.line_segment(
        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        visuals.widgets.noninteractive.bg_stroke,
    );
    let mut body = egui::TextStyle::Body.resolve(ui.style());
    body.size += 1.0;
    let total: std::time::Duration = tracks.iter().filter_map(Track::duration).sum();
    let summary = match tracks.len() {
        1 => "1 track".to_string(),
        n => format!("{n} tracks"),
    };
    let summary = if total.is_zero() {
        summary
    } else {
        format!("{summary} · {}", metadata::format_duration(total))
    };
    let summary_galley = painter.layout_no_wrap(
        summary,
        egui::TextStyle::Small.resolve(ui.style()),
        visuals.weak_text_color(),
    );
    let right = rect.right() - 8.0 - summary_galley.size().x;
    painter.galley(
        egui::pos2(right, rect.center().y - summary_galley.size().y / 2.0),
        summary_galley,
        visuals.weak_text_color(),
    );
    let name_rect = egui::Rect::from_min_max(rect.min, egui::pos2(right - 12.0, rect.bottom()));
    ui.painter_at(name_rect).text(
        egui::pos2(rect.left() + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("\u{1F4BF} {name}"),
        body,
        visuals.strong_text_color(),
    );
    resp
}

/// A subfolder row in the track list: folder icon and name, opened with
/// a single click like the tree.
/// A server or share in the network view, drawn as a folder row is.
fn place_row(
    ui: &mut egui::Ui,
    row: usize,
    place: &network::Place,
    connecting: bool,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    if resp.hovered() {
        painter.rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.widgets.hovered.weak_bg_fill);
    } else if row % 2 == 1 {
        painter.rect_filled(rect, 0.0, visuals.faint_bg_color);
    }
    let icon = if place.is_server() { "\u{1F5A7}" } else { "\u{1F4C1}" };
    let suffix = if connecting { "  \u{2026}" } else { "" };
    let body = egui::TextStyle::Body.resolve(ui.style());
    painter.text(
        egui::pos2(rect.left() + 54.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("{icon} {}{suffix}", place.name),
        body,
        visuals.text_color(),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn folder_row(ui: &mut egui::Ui, row: usize, name: &str) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::click());
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    if resp.hovered() {
        painter.rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.widgets.hovered.weak_bg_fill);
    } else if row % 2 == 1 {
        painter.rect_filled(rect, 0.0, visuals.faint_bg_color);
    }
    let body = egui::TextStyle::Body.resolve(ui.style());
    painter.text(
        egui::pos2(rect.left() + 54.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("\u{1F4C1} {name}"),
        body,
        visuals.text_color(),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One list row: number, title and duration, highlighted when it's the
/// playing track. Shared by the folder view and the playlist.
pub fn track_row(
    ui: &mut egui::Ui,
    index: usize,
    title: &str,
    duration: Option<std::time::Duration>,
    is_playing: bool,
    is_selected: bool,
    sense: egui::Sense,
) -> egui::Response {
    let duration = duration.map(metadata::format_duration).unwrap_or_default();
    paint_row(ui, index, title, &duration, 0.0, is_playing, is_selected, sense)
}

/// A track that wasn't found, greyed out. Returns its response, and whether
/// its Remove button was clicked.
pub fn missing_row(ui: &mut egui::Ui, index: usize, title: &str, is_selected: bool) -> (egui::Response, bool) {
    const REMOVE_WIDTH: f32 = 64.0;
    let resp = ui
        .scope(|ui| {
            let weak = ui.visuals().weak_text_color();
            ui.visuals_mut().override_text_color = Some(weak);
            let sense = egui::Sense::click_and_drag();
            paint_row(ui, index, title, "Not found", REMOVE_WIDTH, false, is_selected, sense)
        })
        .inner;
    let button = egui::Rect::from_min_max(
        egui::pos2(resp.rect.right() - REMOVE_WIDTH, resp.rect.top() + 1.0),
        egui::pos2(resp.rect.right() - 4.0, resp.rect.bottom() - 1.0),
    );
    // A child, so the row's own place in the list isn't disturbed.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button).id_salt(("remove", index)));
    child.spacing_mut().button_padding = egui::vec2(2.0, 0.0);
    child.spacing_mut().interact_size.y = button.height();
    let text = egui::RichText::new("Remove").small();
    let remove = child.add_sized(button.size(), egui::Button::new(text).small()).clicked();
    (resp, remove)
}

/// A row with `end` at its right, clear of the last `reserved` points.
#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &mut egui::Ui,
    index: usize,
    title: &str,
    end: &str,
    reserved: f32,
    is_playing: bool,
    is_selected: bool,
    sense: egui::Sense,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), sense);
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);

    if is_selected {
        painter.rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.selection.bg_fill);
    } else if resp.hovered() {
        painter.rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.widgets.hovered.weak_bg_fill);
    } else if index % 2 == 1 {
        painter.rect_filled(rect, 0.0, visuals.faint_bg_color);
    }

    let text_color = if is_selected {
        visuals.selection.stroke.color
    } else if is_playing {
        visuals.hyperlink_color
    } else {
        visuals.text_color()
    };
    let body = egui::TextStyle::Body.resolve(ui.style());
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let y = rect.center().y;

    let marker = if is_playing { "\u{25B6}" } else { "" };
    painter.text(
        egui::pos2(rect.left() + 6.0, y),
        egui::Align2::LEFT_CENTER,
        marker,
        body.clone(),
        text_color,
    );
    painter.text(
        egui::pos2(rect.left() + 46.0, y),
        egui::Align2::RIGHT_CENTER,
        format!("{}.", index + 1),
        mono.clone(),
        text_color,
    );
    let right = rect.right() - reserved;
    painter.text(
        egui::pos2(right - 8.0, y),
        egui::Align2::RIGHT_CENTER,
        end,
        mono,
        text_color,
    );
    // Title, clipped before the duration column.
    let title_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 54.0, rect.top()),
        egui::pos2(right - 62.0 - 8.0, rect.bottom()),
    );
    ui.painter_at(title_rect).text(
        egui::pos2(title_rect.left(), y),
        egui::Align2::LEFT_CENTER,
        title,
        body,
        text_color,
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn albums_follow_loose_tracks_and_replace_their_folder_rows() {
        let subdirs = vec![
            (PathBuf::from("/a/Album"), "Album".to_string()),
            (PathBuf::from("/a/Scans"), "Scans".to_string()),
        ];
        let sections = vec![Section { dir: PathBuf::from("/a/Album"), name: "Album".into(), tracks: 1..3 }];
        assert_eq!(
            folder_rows(&subdirs, &sections, 3),
            vec![
                Row::Folder(1),
                Row::Track { index: 0, number: 0 },
                Row::Header(0),
                Row::Track { index: 1, number: 0 },
                Row::Track { index: 2, number: 1 },
            ]
        );
    }
}
