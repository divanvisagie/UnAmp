//! The list of tracks both tabs of the Playlist window show: rows to play,
//! remove and drag into order, that takes tracks dragged from the Media
//! Library (see ADR-0036).

use egui::{DragAndDrop, Rect, Stroke};

use crate::library::{self, Dragged, ROW_HEIGHT, Track};
use crate::reorder::{self, DragList, Reorder};

pub enum Action {
    Play(usize),
    Remove(usize),
    ShowInfo(usize),
    /// Move track `from` so it ends up at index `to`.
    Move { from: usize, to: usize },
    /// Put tracks in before track `at`.
    Insert { at: usize, tracks: Vec<Track> },
}

/// Fills the rest of `ui`. `title` names a row and `playing` says whether
/// it's what's playing; `menu` adds a row's own context-menu items between
/// Play and Remove.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    list: DragList,
    tracks: &[Track],
    empty: &str,
    reorder: &mut Reorder,
    title: impl Fn(usize) -> String,
    playing: impl Fn(usize) -> bool,
    mut menu: impl FnMut(&mut egui::Ui, usize),
) -> Option<Action> {
    let area = ui.available_rect_before_wrap();
    let incoming = DragAndDrop::has_payload_of_type::<Dragged>(ui.ctx()) && ui.rect_contains_pointer(area);
    let pointer = ui.input(|i| i.pointer.interact_pos());
    // Where a drop would go, and the line showing it: the end, unless the
    // pointer is on a row.
    let mut gap = (tracks.len(), area.top() + 1.0);
    let mut action = None;

    if tracks.is_empty() {
        ui.centered_and_justified(|ui| ui.label(empty));
    } else {
        let output = egui::ScrollArea::vertical()
            .id_salt(("track_list", list == DragList::Queue))
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, tracks.len(), |ui, range| {
                let mut on_row = false;
                for index in range {
                    let track = &tracks[index];
                    let dragging = reorder.is_dragging(list, index);
                    let resp = if track.missing {
                        let (resp, remove) = library::missing_row(ui, index, &title(index), dragging);
                        if remove {
                            action = Some(Action::Remove(index));
                        }
                        resp
                    } else {
                        let sense = egui::Sense::click_and_drag();
                        library::track_row(ui, index, &title(index), track.duration(), playing(index), dragging, sense)
                    };
                    if !on_row {
                        gap.1 = resp.rect.bottom();
                        if let Some(p) = pointer.filter(|p| resp.rect.y_range().contains(p.y)) {
                            on_row = true;
                            gap = match p.y > resp.rect.center().y {
                                true => (index + 1, resp.rect.bottom()),
                                false => (index, resp.rect.top()),
                            };
                        }
                    }
                    reorder.row_response(ui, list, index, &resp);
                    if resp.double_clicked() {
                        action = Some(Action::Play(index));
                    }
                    patina::menu::context(&resp, |ui| {
                        if ui.button("\u{25B6} Play").clicked() {
                            action = Some(Action::Play(index));
                        }
                        menu(ui, index);
                        if ui.button("\u{2796} Remove").clicked() {
                            action = Some(Action::Remove(index));
                        }
                        if ui.button(library::SHOW_INFO).clicked() {
                            action = Some(Action::ShowInfo(index));
                        }
                    });
                }
                let clip = ui.clip_rect();
                let scroll = match incoming {
                    true => reorder::near_edge(ui, clip, ROW_HEIGHT),
                    false => reorder.edge_scroll(ui, list, clip, ROW_HEIGHT),
                };
                if let Some(dir) = scroll {
                    ui.scroll_with_delta(egui::vec2(0.0, dir * 6.0));
                }
            });
        let line = ui.visuals().selection.bg_fill;
        if let Some((from, to)) = reorder.finish(ui, list, output.inner_rect, line) {
            action = Some(Action::Move { from, to });
        }
    }

    if incoming {
        let stroke = Stroke::new(2.0, ui.visuals().selection.bg_fill);
        ui.painter().with_clip_rect(area.expand(2.0)).hline(area.x_range(), gap.1, stroke);
        if ui.input(|i| i.pointer.any_released())
            && let Some(dragged) = DragAndDrop::take_payload::<Dragged>(ui.ctx())
        {
            action = Some(Action::Insert { at: gap.0, tracks: dragged.0.clone() });
        }
    }
    action
}

/// Names what's being dragged from the Media Library, beside the pointer.
pub fn show_dragged(ctx: &egui::Context) {
    let Some(dragged) = DragAndDrop::payload::<Dragged>(ctx) else {
        return;
    };
    let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let text = match dragged.0.as_slice() {
        [track] => track.title(),
        tracks => format!("{} tracks", tracks.len()),
    };
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("dragged_tracks"));
    let painter = ctx.layer_painter(layer);
    let style = ctx.global_style();
    let visuals = &style.visuals;
    let font = egui::TextStyle::Body.resolve(&style);
    let galley = painter.layout_no_wrap(text, font, visuals.text_color());
    let at = pointer + egui::vec2(14.0, 10.0);
    let back = Rect::from_min_size(at, galley.size()).expand2(egui::vec2(6.0, 3.0));
    painter.rect(back, visuals.menu_corner_radius, visuals.window_fill, visuals.window_stroke, egui::StrokeKind::Inside);
    painter.galley(at, galley, visuals.text_color());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drops one track at `y` on a list of `rows`, returning where it went.
    fn drop_at(rows: usize, y: f32) -> Option<usize> {
        let ctx = egui::Context::default();
        let tracks: Vec<Track> = (0..rows).map(|i| Track::new(format!("{i}.mp3").into())).collect();
        let at = egui::pos2(100.0, y);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut dropped = None;
        let steps = [vec![], vec![egui::Event::PointerMoved(at), button(true)], vec![], vec![button(false)]];
        for (i, events) in steps.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))),
                time: Some(i as f64 * 0.1),
                events,
                ..Default::default()
            };
            let _ = ctx.run_ui(input, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if i == 2 {
                    DragAndDrop::set_payload(ui.ctx(), Dragged(vec![Track::new("new.mp3".into())]));
                }
                let mut reorder = Reorder::default();
                let action =
                    show(ui, DragList::Playlist, &tracks, "", &mut reorder, |i| i.to_string(), |_| false, |_, _| {});
                if let Some(Action::Insert { at, tracks }) = action {
                    assert_eq!(tracks[0].name, "new");
                    dropped = Some(at);
                }
            });
        }
        dropped
    }

    #[test]
    fn tracks_drop_into_the_gap_under_the_pointer() {
        assert_eq!(drop_at(5, ROW_HEIGHT * 2.0 + 3.0), Some(2));
        assert_eq!(drop_at(5, ROW_HEIGHT * 3.0 - 3.0), Some(3));
        assert_eq!(drop_at(5, 280.0), Some(5), "below the last row is the end");
        assert_eq!(drop_at(0, 150.0), Some(0), "an empty list takes them too");
    }
}
