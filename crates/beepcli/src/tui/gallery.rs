//! Image previews and voice note waveforms in the conversation, and the files that can be clicked.

use std::collections::HashMap;
use std::sync::Arc;

use beepcli_core::models::Attachment;
use image::DynamicImage;
use ratatui::layout::{Rect, Size};
use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;
use ratatui_image::{FontSize, Resize};

use super::voice::Waveform;
use crate::media::MediaFile;

/// Largest preview, in terminal cells.
pub const MAX_COLS: u16 = 40;
pub const MAX_ROWS: u16 = 12;
/// Rows kept for a preview whose size is not known yet.
const DEFAULT_ROWS: u16 = 6;
/// Decoded images kept in memory.
const KEEP: usize = 64;

pub enum Preview {
    Loading,
    Ready(Arc<DynamicImage>),
    Failed,
}

enum Wave {
    Loading,
    Ready(Arc<Waveform>),
    Failed,
}

/// A file shown in the conversation, for mouse clicks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub area: Rect,
    pub message_id: String,
    pub index: usize,
}

#[derive(Default)]
pub struct Gallery {
    /// How to draw images; `None` when previews are turned off.
    pub picker: Option<Picker>,
    previews: HashMap<String, Preview>,
    /// Images encoded for the terminal, by URL and size.
    protocols: HashMap<(String, u16, u16), Protocol>,
    /// Previews drawn but not loaded yet, set by the UI.
    pub wanted: Vec<String>,
    /// Files drawn, set by the UI.
    pub links: Vec<Link>,
    /// Waveforms of voice notes, by URL.
    waves: HashMap<String, Wave>,
    /// Waveforms drawn but not loaded yet, set by the UI.
    wanted_waves: Vec<(String, MediaFile)>,
}

/// URL of the image to preview for an attachment: the image itself, or a video's poster frame.
pub fn preview_url(a: &Attachment) -> Option<&str> {
    if a.is_image() {
        a.source()
    } else if a.kind == "video" {
        a.poster_img.as_deref().filter(|u| !u.is_empty())
    } else {
        None
    }
}

impl Gallery {
    pub fn new(picker: Option<Picker>) -> Self {
        Self {
            picker,
            ..Default::default()
        }
    }

    /// Cells taken by the preview of `a` (at most `max_cols` wide), or `None` if it has none.
    pub fn size_for(&self, a: &Attachment, max_cols: u16) -> Option<(String, u16, u16)> {
        let picker = self.picker.as_ref()?;
        let url = preview_url(a)?;
        let dims = match self.previews.get(url) {
            Some(Preview::Failed) => return None,
            Some(Preview::Ready(image)) => Some((f64::from(image.width()), f64::from(image.height()))),
            // A video's size is not the size of its poster, but it has the same shape.
            _ => a.size.as_ref().map(|s| (s.width, s.height)),
        };
        let (cols, rows) = match dims {
            Some((w, h)) if w > 0.0 && h > 0.0 => fit(w, h, picker.font_size(), max_cols.min(MAX_COLS), MAX_ROWS),
            _ => (max_cols.min(MAX_COLS / 2), DEFAULT_ROWS),
        };
        Some((url.to_owned(), cols, rows))
    }

    pub fn is_ready(&self, url: &str) -> bool {
        matches!(self.previews.get(url), Some(Preview::Ready(_)))
    }

    /// Notes that the UI shows the preview of `url`, to load it after the draw.
    pub fn want(&mut self, url: &str) {
        if !self.previews.contains_key(url) && !self.wanted.iter().any(|u| u == url) {
            self.wanted.push(url.to_owned());
        }
    }

    /// URLs to load now; they are marked as loading.
    pub fn take_wanted(&mut self) -> Vec<String> {
        let urls = std::mem::take(&mut self.wanted);
        for url in &urls {
            self.previews.insert(url.clone(), Preview::Loading);
        }
        urls
    }

    pub fn waveform(&self, url: &str) -> Option<&Waveform> {
        match self.waves.get(url) {
            Some(Wave::Ready(wave)) => Some(wave),
            _ => None,
        }
    }

    /// Notes that the UI shows the voice note at `url`, to compute its waveform after the draw.
    pub fn want_wave(&mut self, url: &str, file: &MediaFile) {
        if !self.waves.contains_key(url) && !self.wanted_waves.iter().any(|(u, _)| u == url) {
            self.wanted_waves.push((url.to_owned(), file.clone()));
        }
    }

    /// Waveforms to compute now; they are marked as loading.
    pub fn take_wanted_waves(&mut self) -> Vec<(String, MediaFile)> {
        let wanted = std::mem::take(&mut self.wanted_waves);
        for (url, _) in &wanted {
            self.waves.insert(url.clone(), Wave::Loading);
        }
        wanted
    }

    pub fn wave_loaded(&mut self, url: String, wave: Option<Arc<Waveform>>) {
        self.waves.insert(url, wave.map_or(Wave::Failed, Wave::Ready));
    }

    pub fn loaded(&mut self, url: String, image: Option<Arc<DynamicImage>>) {
        if self.previews.len() >= KEEP {
            // Keep only the images being loaded; the others are loaded again if needed.
            self.previews.retain(|_, p| matches!(p, Preview::Loading));
            self.protocols.clear();
        }
        self.previews.insert(url, image.map_or(Preview::Failed, Preview::Ready));
    }

    /// The image encoded to fit `cols` × `rows` cells, if it is loaded.
    pub fn protocol(&mut self, url: &str, cols: u16, rows: u16) -> Option<&Protocol> {
        let picker = self.picker.as_ref()?;
        let Some(Preview::Ready(image)) = self.previews.get(url) else {
            return None;
        };
        let key = (url.to_owned(), cols, rows);
        if !self.protocols.contains_key(&key) {
            if self.protocols.len() >= KEEP {
                self.protocols.clear();
            }
            let protocol = picker
                .new_protocol((**image).clone(), Size::new(cols, rows), Resize::Fit(None))
                .ok()?;
            self.protocols.insert(key.clone(), protocol);
        }
        self.protocols.get(&key)
    }
}

/// Cells for an image of `w` × `h` pixels, scaled down to fit `max_cols` × `max_rows`.
fn fit(w: f64, h: f64, font: FontSize, max_cols: u16, max_rows: u16) -> (u16, u16) {
    let cols = w / f64::from(font.width.max(1));
    let rows = h / f64::from(font.height.max(1));
    let scale = (f64::from(max_cols) / cols).min(f64::from(max_rows) / rows).min(1.0);
    let cells = |n: f64, max: u16| ((n * scale).round() as u16).clamp(1, max.max(1));
    (cells(cols, max_cols), cells(rows, max_rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_keep_the_shape_of_the_image() {
        let font = FontSize::new(10, 20);
        assert_eq!(fit(400.0, 400.0, font, 40, 12), (24, 12));
        assert_eq!(fit(1600.0, 200.0, font, 40, 12), (40, 3));
        assert_eq!(fit(50.0, 40.0, font, 40, 12), (5, 2));
        assert_eq!(fit(10_000.0, 1.0, font, 40, 12), (40, 1));
    }
}
