mod app;
mod classic;
mod command;
mod config;
mod display;
mod duplicates;
mod eq;
mod eq_profiles;
mod finder;
mod layout;
mod library;
mod locations;
mod metadata;
mod mpris;
mod network;
mod player;
mod playlist;
mod playlist_file;
mod playlists;
mod queue;
mod reorder;
mod screenshot;
mod search;
mod session;
mod skin;
mod song_window;
mod track_list;
mod visualizer;
mod waveform;
mod wsz;

use app::UnAmpApp;
use config::AppConfig;

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/unamp-icon-128.png");

fn build_window_icon() -> egui::IconData {
    let icon = image::load_from_memory_with_format(WINDOW_ICON_PNG, image::ImageFormat::Png)
        .expect("embedded window icon should decode as PNG")
        .into_rgba8();
    let (width, height) = icon.dimensions();

    egui::IconData {
        rgba: icon.into_raw(),
        width,
        height,
    }
}

fn main() -> eframe::Result {
    let config = AppConfig::load();

    let width = config.window_width.unwrap_or(1285.0);
    let height = config.window_height.unwrap_or(860.0);

    let native_options = eframe::NativeOptions {
        // UnAmp draws its own frame unless asked not to (ADR-0020), with
        // Patina's frame (ADR-0030).
        viewport: patina::frame::viewport(
            egui::ViewportBuilder::default()
                .with_title("UnAmp")
                .with_app_id("unamp")
                .with_icon(build_window_icon())
                .with_inner_size([width, height])
                // The app narrows this to its stack of windows from the first
                // frame, hiding the library when there's no room for it.
                .with_min_inner_size([560.0, 600.0]),
            !config.system_title_bar,
        ),
        wgpu_options: patina::frame::wgpu(),
        ..Default::default()
    };

    // Patina's, so the Song Info window can say where it opens and have a shadow.
    patina::frame::child::run_native(
        "unamp",
        native_options,
        Box::new(|cc| Ok(Box::new(UnAmpApp::new(cc, config)))),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_icon_buffer_matches_declared_dimensions() {
        let icon = super::build_window_icon();
        assert_eq!(icon.width, 128);
        assert_eq!(icon.height, 128);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}
