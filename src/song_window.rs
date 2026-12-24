//! Song info: a window of its own, on the desktop and not inside UnAmp's,
//! showing a song's cover and what its file says about it: the playing song,
//! or one chosen from a list.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use eframe::egui;
use patina::frame::child::{self, Opens};
use patina::frame::{self, FrameStyle, TitleBar};

use crate::metadata;

const TITLE: &str = "Song Info";
const COVER: f32 = 340.0;
const SIZE: egui::Vec2 = egui::vec2(780.0, 430.0);

/// A line of information: its name and value.
type Row = (&'static str, String);

/// What's read from a song's file, with the cover if it was asked for.
type Details = (Vec<Row>, Option<egui::TextureHandle>);

/// What the window draws. It's drawn apart from the main window, so this is
/// a copy, replaced when something in it changes.
#[derive(Clone, PartialEq)]
struct Contents {
    heading: String,
    rows: Vec<Row>,
    cover: Option<egui::TextureHandle>,
    frame: FrameStyle,
    custom_frame: bool,
}

pub struct SongWindow {
    open: bool,
    /// Where it opens off Wayland, over the middle of UnAmp's; on Wayland it
    /// asks for the middle of the screen (`child::opens`).
    position: Option<egui::Pos2>,
    icon: Arc<egui::IconData>,
    /// The song to stay on, or `None` to follow the one that's playing.
    chosen: Option<PathBuf>,
    /// The song shown, and its details once they've been read.
    song: Option<PathBuf>,
    rows: Vec<Row>,
    /// A chosen song's cover; the playing one's is the player's.
    cover: Option<egui::TextureHandle>,
    reading: Option<mpsc::Receiver<Details>>,
    drawn: Option<Arc<Contents>>,
    /// Set by the window when it's closed.
    closed: Arc<AtomicBool>,
}

fn id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("song_info")
}

impl SongWindow {
    pub fn new(icon: egui::IconData) -> Self {
        Self {
            open: false,
            position: None,
            icon: Arc::new(icon),
            chosen: None,
            song: None,
            rows: Vec::new(),
            cover: None,
            reading: None,
            drawn: None,
            closed: Arc::default(),
        }
    }

    /// Opens the window, or brings it to the front, on the `chosen` song or
    /// else on whichever is playing.
    pub fn open(&mut self, ctx: &egui::Context, chosen: Option<PathBuf>) {
        if self.chosen != chosen {
            self.chosen = chosen;
            self.forget();
        }
        if self.open {
            ctx.send_viewport_cmd_to(id(), egui::ViewportCommand::Focus);
        } else {
            let main = ctx.input(|i| i.viewport().outer_rect);
            self.position = main.map(|main| centred_over(main, SIZE));
        }
        self.open = true;
    }

    /// Drops what was read, to read it afresh.
    fn forget(&mut self) {
        self.song = None;
        self.rows.clear();
        self.cover = None;
        self.reading = None;
    }

    /// Keeps the window up to date with the song it shows, given the one
    /// that's `playing` and its cover. Called every frame: a window that
    /// isn't asked for closes.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        playing: Option<&Path>,
        playing_cover: Option<&egui::TextureHandle>,
        frame: FrameStyle,
        custom_frame: bool,
    ) {
        if self.closed.swap(false, Ordering::Relaxed) {
            self.open = false;
        }
        if !self.open {
            // Read afresh next time, as tags may have been edited since.
            self.forget();
            self.drawn = None;
            return;
        }
        let song = self.chosen.as_deref().or(playing);
        if self.song.as_deref() != song {
            let song = song.map(Path::to_path_buf);
            self.forget();
            self.reading = song.clone().map(|song| read(song, self.chosen.is_some(), ctx.clone()));
            self.song = song;
        }
        if let Some((rows, cover)) = self.reading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.rows = rows;
            self.cover = cover;
            self.reading = None;
        }
        let cover = if self.chosen.is_some() { self.cover.as_ref() } else { playing_cover };

        let title = self.rows.iter().find(|(name, _)| *name == "Title").map(|(_, title)| title.clone());
        let contents = Contents {
            heading: match &self.song {
                Some(song) => title.unwrap_or_else(|| metadata::file_stem(song)),
                None => "Nothing playing".to_string(),
            },
            rows: self.rows.clone(),
            cover: cover.cloned(),
            frame,
            custom_frame,
        };
        let drawn = match &self.drawn {
            Some(drawn) if **drawn == contents => drawn.clone(),
            _ => {
                ctx.request_repaint_of(id());
                self.drawn.insert(Arc::new(contents)).clone()
            }
        };

        let mut builder = egui::ViewportBuilder::default()
            .with_title(format!("{} - UnAmp", drawn.heading))
            .with_app_id("unamp")
            .with_icon(self.icon.clone())
            .with_inner_size(SIZE)
            .with_min_inner_size([460.0, 260.0]);
        if let Some(position) = self.position {
            builder = builder.with_position(position);
        }
        let closed = self.closed.clone();
        ctx.show_viewport_deferred(id(), frame::viewport(builder, custom_frame), move |ui, class| {
            child::opens(ui.ctx(), class, Opens::Centred);
            if drawn.custom_frame {
                child::shadow(ui.ctx(), class);
            }
            draw(ui, &drawn);
            let close = ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
            if close {
                closed.store(true, Ordering::Relaxed);
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        });
    }
}

/// The top left of a window of `size` in the middle of `main`, not off the
/// screen's top or left.
fn centred_over(main: egui::Rect, size: egui::Vec2) -> egui::Pos2 {
    (main.center() - size / 2.0).max(egui::Pos2::ZERO)
}

/// Reads a song's details on a thread, as it may be on a slow share.
fn read(song: PathBuf, with_cover: bool, ctx: egui::Context) -> mpsc::Receiver<Details> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rows = metadata::read_details(&song);
        let art = with_cover.then(|| metadata::album_art_bytes(&song)).flatten();
        let cover = art.as_deref().and_then(metadata::decode_art).map(|img| metadata::art_texture(&ctx, &img));
        let _ = tx.send((rows, cover));
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    });
    rx
}

fn draw(ui: &mut egui::Ui, contents: &Contents) {
    let ctx = ui.ctx().clone();
    let style = &contents.frame;
    let radius = if contents.custom_frame { frame::corner_radius(&ctx, style.radius) } else { 0 };
    if contents.custom_frame {
        egui::Panel::top("song_info_title")
            .frame(frame::header_frame(ui.style(), style, radius))
            .show(ui, |ui| TitleBar::new(TITLE, style).show(ui, |_| {}, |_| {}));
    }
    let corners = egui::CornerRadius { nw: 0, ne: 0, sw: radius, se: radius };
    egui::CentralPanel::default()
        .frame(egui::Frame::central_panel(ui.style()).inner_margin(16).corner_radius(corners))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                // The cover grows with the window, leaving the text its half.
                let room = ui.available_size();
                let side = room.y.min((room.x / 2.0).max(COVER.min(room.x * 0.45)));
                show_cover(ui, contents.cover.as_ref(), side);
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&contents.heading).strong().size(20.0)).wrap());
                        ui.add_space(8.0);
                        show_rows(ui, &contents.rows);
                    });
                });
            });
        });
    if contents.custom_frame {
        frame::edges(&ctx, radius, style.border);
    }
}

fn show_cover(ui: &mut egui::Ui, cover: Option<&egui::TextureHandle>, side: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    match cover {
        Some(cover) => {
            let size = cover.size_vec2();
            let size = size * (side / size.max_elem());
            // Against the top, in line with the text.
            let place = egui::Align2::CENTER_TOP.align_size_within_rect(size, rect);
            egui::Image::new(cover).paint_at(ui, place);
        }
        None => {
            let visuals = ui.visuals();
            ui.painter().rect_filled(rect, visuals.widgets.inactive.corner_radius, visuals.extreme_bg_color);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "\u{1F3B5}",
                egui::FontId::proportional(side / 3.0),
                visuals.weak_text_color(),
            );
        }
    }
}

fn show_rows(ui: &mut egui::Ui, rows: &[Row]) {
    let names = 96.0;
    for (name, value) in rows {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(names, 18.0), egui::Sense::hover());
            ui.painter().text(
                rect.left_top(),
                egui::Align2::LEFT_TOP,
                name,
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().weak_text_color(),
            );
            // Selectable, to copy.
            ui.add(egui::Label::new(value).wrap());
        });
        ui.add_space(2.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_song_stays_while_others_play() {
        let ctx = egui::Context::default();
        let mut window = SongWindow::new(egui::IconData::default());
        let mut shown = |chosen: Option<&str>, playing: &str| {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                window.open(ui.ctx(), chosen.map(PathBuf::from));
                window.show(ui.ctx(), Some(Path::new(playing)), None, FrameStyle::from_visuals(&egui::Visuals::dark()), true);
            });
            window.song.clone().unwrap()
        };
        assert_eq!(shown(None, "a.mp3"), Path::new("a.mp3"));
        assert_eq!(shown(None, "b.mp3"), Path::new("b.mp3"), "follows the playing song");
        assert_eq!(shown(Some("c.mp3"), "b.mp3"), Path::new("c.mp3"));
        assert_eq!(shown(Some("c.mp3"), "a.mp3"), Path::new("c.mp3"));
        assert_eq!(shown(None, "a.mp3"), Path::new("a.mp3"), "the cover goes back to following");
    }

    #[test]
    fn opens_over_the_middle_of_the_main_window() {
        let main = |x, y| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(1280.0, 830.0));
        assert_eq!(centred_over(main(100.0, 50.0), SIZE), egui::pos2(350.0, 250.0));
        assert_eq!(centred_over(main(-600.0, 0.0), SIZE).x, 0.0);
    }
}
