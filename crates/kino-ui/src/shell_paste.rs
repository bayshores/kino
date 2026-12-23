//! Paste (Cmd+V) of media: files copied in Finder and copied pictures, such as a screenshot.
//! On Home they join the new video; in an open video they go into its media and wait on the note.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{AppContext as _, ClipboardEntry, ClipboardItem, Context, Image, ImageFormat};

use super::KinoWorkspaceView;
use crate::input::ActiveTextField;
use crate::live_bridge::FilesFor;
use crate::state::{AppScreen, DrawerTab, NoteFile, OverlayState, StageMode};

/// Copied pictures kept on disk. A video has its own copy, so the oldest ones can go.
const KEPT_PICTURES: usize = 40;

/// The media on a clipboard.
#[derive(Debug, PartialEq)]
enum Media {
    Files(Vec<PathBuf>),
    Pictures(Vec<Image>),
}

/// The media in a copied item. Copied files come with their paths as text, so files go before
/// text; words copied with a picture of them (a table cell) stay words.
fn media_in(item: &ClipboardItem) -> Option<Media> {
    let mut files = Vec::new();
    let mut pictures = Vec::new();
    let mut words = false;
    for entry in item.entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) => {
                files.extend(paths.paths().iter().filter(|p| p.is_file()).cloned());
            }
            ClipboardEntry::Image(picture) => pictures.push(picture.clone()),
            ClipboardEntry::String(text) => words |= !text.text().trim().is_empty(),
        }
    }
    if !files.is_empty() {
        Some(Media::Files(files))
    } else if !pictures.is_empty() && !words {
        Some(Media::Pictures(pictures))
    } else {
        None
    }
}

/// Writes a copied picture into `dir` as a file kino can import, and deletes the oldest ones.
fn keep_picture(dir: &Path, picture: &Image) -> io::Result<PathBuf> {
    let (ending, bytes) = match picture.format {
        ImageFormat::Png
        | ImageFormat::Jpeg
        | ImageFormat::Webp
        | ImageFormat::Gif
        | ImageFormat::Svg => (picture.format.extension(), picture.bytes.clone()),
        // A kind the media library does not take (macOS apps often copy TIFF).
        _ => {
            let mut png = io::Cursor::new(Vec::new());
            image::load_from_memory(&picture.bytes)
                .and_then(|read| read.write_to(&mut png, image::ImageFormat::Png))
                .map_err(io::Error::other)?;
            ("png", png.into_inner())
        }
    };
    kino_store::ensure_private_dir(dir)?;
    let mut number = 1;
    let (path, mut file) = loop {
        let path = dir.join(format!("Pasted picture {number}.{ending}"));
        match fs::File::create_new(&path) {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    };
    file.write_all(&bytes)?;
    delete_oldest(dir, &path)?;
    Ok(path)
}

fn delete_oldest(dir: &Path, newest: &Path) -> io::Result<()> {
    let mut kept: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)?
        .flatten()
        .filter(|entry| entry.path() != newest)
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    kept.sort();
    let extra = (kept.len() + 1).saturating_sub(KEPT_PICTURES);
    for (_, path) in kept.into_iter().take(extra) {
        fs::remove_file(path)?;
    }
    Ok(())
}

impl KinoWorkspaceView {
    /// Pastes copied media, or answers `false` when the paste is for the text field. Only Home's
    /// prompt, the note and a page with no field in use take media.
    pub(super) fn paste_media(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let takes_media = matches!(
            self.active_field,
            ActiveTextField::None
                | ActiveTextField::NewVideoPrompt
                | ActiveTextField::ChatComposer
                | ActiveTextField::StageNote
        );
        if !takes_media
            || self.state.screen != AppScreen::YourVideo
            || !matches!(self.state.overlay, OverlayState::None)
        {
            return false;
        }
        match media_in(item) {
            None => return false,
            Some(Media::Files(files)) => self.attach_files(files),
            Some(Media::Pictures(pictures)) => {
                let project = self.state.project.id.clone();
                let on_home = self.state.stage_mode == StageMode::NewVideo;
                let dir = std::env::temp_dir().join("kino-pasted");
                let written = cx.background_spawn(async move {
                    pictures
                        .iter()
                        .map(|picture| keep_picture(&dir, picture))
                        .collect::<io::Result<Vec<_>>>()
                });
                cx.spawn(async move |weak, cx| {
                    let written = written.await;
                    let _ = weak.update(cx, |this, cx| {
                        // Another page or video opened meanwhile: the picture is not for it.
                        if on_home != (this.state.stage_mode == StageMode::NewVideo)
                            || (!on_home && this.state.project.id != project)
                        {
                            return;
                        }
                        match written {
                            Ok(files) => this.attach_files(files),
                            Err(error) => {
                                eprintln!("kino: the copied picture was not added: {error}");
                                this.state.status_flash =
                                    Some("The copied picture could not be read.".to_string());
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
        true
    }

    /// Home: the files join the new video. An open video: they go into its media, then wait on
    /// the note (`show_note_files`).
    fn attach_files(&mut self, files: Vec<PathBuf>) {
        if self.state.stage_mode == StageMode::NewVideo {
            for file in files {
                let file = file.display().to_string();
                if !self.state.new_video_attachments.contains(&file) {
                    self.state.new_video_attachments.push(file);
                }
            }
        } else if !self.engine_off() {
            self.add_files(files, FilesFor::Note);
        }
    }

    /// Puts files that reached the media of `project_id` on the note, with the caret in it.
    pub(super) fn show_note_files(&mut self, project_id: &str, files: Vec<NoteFile>) {
        if !self.video_on_screen() || self.state.project.id != project_id {
            return;
        }
        self.state.note_files.extend(files);
        self.state.drawer_open = true;
        self.state.drawer_idle_rail = false;
        self.state.drawer_tab = DrawerTab::Chat;
        if !self.active_field.is_active() {
            self.active_field = ActiveTextField::ChatComposer;
            self.pending_focus_window = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::register_workspace_keybindings;
    use super::*;
    use crate::state::AppState;
    use crate::theme::BundledFonts;
    use gpui::{ExternalPaths, VisualContext as _};
    use smallvec::smallvec;

    fn copied(entries: Vec<ClipboardEntry>) -> ClipboardItem {
        ClipboardItem { entries }
    }

    fn picture(format: ImageFormat, as_kind: image::ImageFormat) -> Image {
        let mut bytes = io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 4, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut bytes, as_kind)
            .expect("picture");
        Image::from_bytes(format, bytes.into_inner())
    }

    fn temp_folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kino-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("folder");
        dir
    }

    #[test]
    fn a_copied_tiff_is_kept_as_a_png_and_the_oldest_pictures_go() {
        let dir = temp_folder("paste-keep");
        let tiff = picture(ImageFormat::Tiff, image::ImageFormat::Tiff);
        let first = keep_picture(&dir, &tiff).expect("kept");
        assert_eq!(first.file_name().unwrap(), "Pasted picture 1.png");
        assert_eq!(image::image_dimensions(&first).expect("png"), (8, 4));
        let png = picture(ImageFormat::Png, image::ImageFormat::Png);
        for _ in 0..KEPT_PICTURES {
            keep_picture(&dir, &png).expect("kept");
        }
        assert_eq!(fs::read_dir(&dir).expect("folder").count(), KEPT_PICTURES);
        assert!(!first.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn pasted_files_join_a_new_video_and_words_stay_words(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let dir = temp_folder("paste-files");
        let clip = dir.join("clip.mp4");
        fs::write(&clip, b"film").expect("file");
        let mut state = AppState::demo_populated();
        state.settings.reduce_motion = true;
        state.stage_mode = StageMode::NewVideo;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.focus(&view);
        let words = |text: &str| {
            ClipboardItem::new_string(text.to_string())
                .entries
                .remove(0)
        };
        let file = ClipboardEntry::ExternalPaths(ExternalPaths(smallvec![clip.clone()]));
        view.update(cx, |v, _| {
            v.active_field = ActiveTextField::NewVideoPrompt;
            v.state.new_video_prompt.clear();
            v.state.new_video_attachments.clear();
        });

        // Finder copies a file with its path as text: the file is what is pasted, once.
        cx.write_to_clipboard(copied(vec![file.clone(), words("clip.mp4")]));
        cx.simulate_keystrokes("cmd-v cmd-v");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_attachments, [clip.display().to_string()]);
            assert_eq!(v.state.new_video_prompt, "");
        });

        // Words with a picture of them are words. A picture alone becomes a file.
        let shot = ClipboardEntry::Image(picture(ImageFormat::Png, image::ImageFormat::Png));
        cx.write_to_clipboard(copied(vec![words("a launch film"), shot.clone()]));
        cx.simulate_keystrokes("cmd-v");
        cx.write_to_clipboard(copied(vec![shot]));
        cx.simulate_keystrokes("cmd-v");
        cx.run_until_parked();
        let pasted = view.read_with(cx, |v, _| {
            assert_eq!(v.state.new_video_prompt, "a launch film");
            assert_eq!(v.state.new_video_attachments.len(), 2);
            PathBuf::from(&v.state.new_video_attachments[1])
        });
        assert_eq!(image::image_dimensions(&pasted).expect("png"), (8, 4));

        // A search field takes the words only.
        cx.write_to_clipboard(copied(vec![file, words("clip.mp4")]));
        view.update(cx, |v, _| {
            v.state.new_video_attachments.clear();
            v.open_tools();
        });
        cx.simulate_keystrokes("cmd-v");
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.tool_query, "clip.mp4");
            assert!(v.state.new_video_attachments.is_empty());
        });
        let _ = fs::remove_file(pasted);
        let _ = fs::remove_dir_all(&dir);
    }
}
