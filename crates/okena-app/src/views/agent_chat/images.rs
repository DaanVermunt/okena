//! Images in a message. In the message box each is one character of its own,
//! drawn as a chip, so every edit (vim's too) treats it as a letter. Sent, it is
//! the mention of an uploaded file (`@<path>`), which Claude reads as an image.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use gpui_component::h_flex;
use gpui_component::input::{InlineToken, InputContent};
use okena_core::claude_remote::UPLOAD_FILE_PREFIX;
use okena_core::theme::ThemeColors;

/// The characters that stand for images: Unicode's last private-use plane,
/// which icon fonts leave alone.
const PLACES: std::ops::RangeInclusive<u32> = 0x10_0000..=0x10_FFFD;
/// How an image reads in a message already sent. The no-break spaces keep it
/// apart from the word, and are its padding.
const LABEL: &str = "\u{a0}Image\u{a0}";
/// How large the picture under the pointer gets.
const PREVIEW: (f32, f32) = (480.0, 360.0);

/// The images pasted into one message box, by the character that stands for
/// each.
#[derive(Clone, Default)]
pub(super) struct Images {
    held: HashMap<char, Arc<Image>>,
    /// Counts on when a message is gone, so a vim register that still holds an
    /// old image never shows another.
    added: u32,
}

impl Images {
    /// Hold `image`, and return the character that stands for it.
    pub fn add(&mut self, image: Image) -> Option<char> {
        let place = char::from_u32(PLACES.start() + self.added).filter(|c| is_place(*c))?;
        self.added += 1;
        self.held.insert(place, Arc::new(image));
        Some(place)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Image>> {
        self.held.get(&id.chars().next()?).cloned()
    }

    /// The images of `text`, in no order.
    pub fn of(&self, text: &str) -> HashMap<char, Arc<Image>> {
        text.chars().filter_map(|c| Some((c, self.held.get(&c)?.clone()))).collect()
    }

    /// Let go of the images that `text` does not hold.
    pub fn keep_only(&mut self, text: &str) {
        self.held = self.of(text);
    }

    /// `text` without the characters of images that are gone.
    pub fn without_lost(&self, text: &str) -> String {
        text.chars().filter(|c| !is_place(*c) || self.held.contains_key(c)).collect()
    }

    /// `text` with each image marked as one, for the message box to draw.
    pub fn content(&self, text: &str) -> InputContent {
        text.char_indices().filter(|(_, c)| self.held.contains_key(c)).fold(
            InputContent::new(text.to_string()),
            |content, (at, c)| {
                let token = InlineToken::new(c.to_string(), c.to_string()).with_label("Image");
                content.clone().with_token(at..at + c.len_utf8(), token).unwrap_or(content)
            },
        )
    }
}

fn is_place(c: char) -> bool {
    PLACES.contains(&u32::from(c))
}

/// The images a paste brings: a copied picture, or copied image files. None
/// when it is anything else, which is for the text box to paste.
pub(super) fn from_clipboard(item: &ClipboardItem) -> Vec<Image> {
    let mut images = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) if !image.bytes.is_empty() => images.push(image.clone()),
            ClipboardEntry::ExternalPaths(paths) => {
                images.extend(paths.paths().iter().filter_map(|path| read_image(path)));
            }
            _ => {}
        }
    }
    images
}

fn read_image(path: &Path) -> Option<Image> {
    let format = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        _ => return None,
    };
    Some(Image::from_bytes(format, std::fs::read(path).ok()?))
}

/// The image in a format Claude reads: its file extension and bytes.
pub(super) fn for_claude(image: &Image) -> Result<(&'static str, Vec<u8>), String> {
    if matches!(
        image.format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp
    ) {
        return Ok((image.format.extension(), image.bytes.clone()));
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::load_from_memory(&image.bytes)
        .and_then(|decoded| decoded.write_to(&mut png, image::ImageFormat::Png))
        .map_err(|error| format!("this image can't be read: {error}"))?;
    Ok(("png", png.into_inner()))
}

/// The message as Claude gets it: each image the mention of its file. Always
/// with a space after it, also at the end: Claude's file picker stays open on a
/// mention that ends the prompt, and takes the Enter that should send it.
pub(super) fn with_mentions(text: &str, paths: &HashMap<char, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().filter(|c| !is_place(*c) || paths.contains_key(c)).peekable();
    while let Some(c) = chars.next() {
        let Some(path) = paths.get(&c) else {
            out.push(c);
            continue;
        };
        if out.chars().next_back().is_some_and(|before| !before.is_whitespace()) {
            out.push(' ');
        }
        out.push('@');
        out.push_str(path);
        if chars.peek().is_none_or(|after| !after.is_whitespace()) {
            out.push(' ');
        }
    }
    out
}

/// A sent message with a label for each uploaded image it mentions, and the
/// images' paths in that order.
pub(super) fn labelled(text: &str) -> (String, Vec<PathBuf>) {
    let mut paths = Vec::new();
    let shown = text
        .split_inclusive(char::is_whitespace)
        .map(|word| {
            let mention = word.trim_end();
            match mention.strip_prefix('@').map(PathBuf::from).filter(|path| is_upload(path)) {
                Some(path) => {
                    paths.push(path);
                    format!("{LABEL}{}", &word[mention.len()..])
                }
                None => word.to_string(),
            }
        })
        .collect();
    (shown, paths)
}

fn is_upload(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|n| n.starts_with(UPLOAD_FILE_PREFIX))
        && path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            matches!(e, "png" | "jpg" | "jpeg" | "gif" | "webp")
        })
}

/// An image in the message box.
pub(super) fn chip(image: Option<Arc<Image>>, selected: bool, height: Pixels, t: &ThemeColors) -> impl IntoElement + use<> {
    h_flex()
        .id("chat-image")
        .h(height)
        .px(px(5.0))
        .gap(px(4.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(t.border))
        .bg(rgb(if selected { t.bg_selection } else { t.bg_secondary }))
        .text_color(rgb(t.text_secondary))
        .child(svg().path("icons/image.svg").flex_shrink_0().size(px(12.0)).text_color(rgb(t.text_muted)))
        .child("Image")
        .when_some(image, |d, image| {
            d.tooltip(move |_, cx| Preview::view(image.clone().into(), cx))
        })
}

/// Text of a sent message as it is copied: an image can't come along.
pub(super) fn copied(text: &str) -> String {
    text.replace(LABEL, "[Image]")
}

/// A sent message's text, `shown` as [`labelled`] made it (it may be cut short),
/// with the characters `selected` highlighted, and its layout. `local` when its
/// files are on this machine, so they can be shown.
pub(super) fn sent_text(
    id: SharedString,
    shown: &str,
    paths: Vec<PathBuf>,
    local: bool,
    selected: Option<(usize, usize)>,
    t: &ThemeColors,
) -> (AnyElement, TextLayout) {
    let labels: Vec<std::ops::Range<usize>> = shown
        .match_indices(LABEL)
        .take(paths.len())
        .map(|(at, label)| at..at + label.len())
        .collect();
    let style = HighlightStyle {
        color: Some(rgb(t.text_secondary).into()),
        background_color: Some(rgb(t.bg_hover).into()),
        ..Default::default()
    };
    let text = super::select::styled(shown, labels.iter().map(|range| (range.clone(), style)).collect(), selected);
    let layout = text.layout().clone();
    if labels.is_empty() {
        return (text.into_any_element(), layout);
    }
    let text = InteractiveText::new(id, text)
        .tooltip(move |at, _, cx| {
            let path = paths.get(labels.iter().position(|range| range.contains(&at))?)?;
            (local && path.is_file()).then(|| Preview::view(path.clone().into(), cx))
        });
    (text.into_any_element(), layout)
}

/// The picture itself, while the pointer is on its chip.
struct Preview(ImageSource);

impl Preview {
    fn view(source: ImageSource, cx: &mut App) -> AnyView {
        cx.new(|_| Self(source)).into()
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::theme(cx);
        div()
            .p(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.bg_primary))
            .shadow_md()
            .child(
                img(self.0.clone())
                    .object_fit(ObjectFit::Contain)
                    .max_w(px(PREVIEW.0))
                    .max_h(px(PREVIEW.1)),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the gpui glob would shadow `#[test]`.
    use super::{Images, LABEL, for_claude, from_clipboard, labelled, with_mentions};
    use gpui::{ClipboardItem, Image, ImageFormat};
    use std::path::PathBuf;

    fn image(byte: u8) -> Image {
        Image::from_bytes(ImageFormat::Png, vec![byte])
    }

    #[test]
    fn an_image_is_sent_as_a_mention_with_room_around_it() {
        let mut images = Images::default();
        let (a, b) = (images.add(image(1)).expect("a"), images.add(image(2)).expect("b"));
        let paths = [(a, "/t/a.png".to_string()), (b, "/t/b.png".to_string())].into_iter().collect();
        assert_eq!(with_mentions(&format!("see{a}and\n{b}"), &paths), "see @/t/a.png and\n@/t/b.png ");
        assert_eq!(with_mentions(&format!("{a} {b} ok"), &paths), "@/t/a.png @/t/b.png ok");
        assert_eq!(with_mentions("no images", &paths), "no images");
    }

    #[test]
    fn an_image_that_is_gone_leaves_nothing_behind() {
        let mut images = Images::default();
        let old = images.add(image(1)).expect("old");
        images.keep_only("");
        let new = images.add(image(2)).expect("new");
        assert_ne!(old, new);
        assert_eq!(images.without_lost(&format!("a{old}b{new}")), format!("ab{new}"));
        let content = images.content(&format!("a{old}b{new}"));
        assert_eq!(content.tokens().len(), 1);
    }

    #[test]
    fn a_sent_image_reads_as_a_label() {
        let sent = "what is @/tmp/okena-remote-paste-1f-0.png on\nthis? @/tmp/other.png";
        let (shown, paths) = labelled(sent);
        assert_eq!(shown, format!("what is {LABEL} on\nthis? @/tmp/other.png"));
        assert_eq!(paths, [PathBuf::from("/tmp/okena-remote-paste-1f-0.png")]);
    }

    #[test]
    fn copied_image_files_are_images_and_other_files_are_not() {
        let dir = tempfile::tempdir().expect("dir");
        let paths = ["shot.PNG", "notes.txt"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"x").expect("write");
            path
        });
        let copied = ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(paths.into_iter().collect()))],
        };
        assert_eq!(from_clipboard(&copied).len(), 1);
        assert!(from_clipboard(&ClipboardItem::new_string("text".into())).is_empty());
    }

    #[test]
    fn a_format_claude_cannot_read_becomes_png() {
        let mut tiff = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut tiff, image::ImageFormat::Tiff)
            .expect("tiff");
        let (extension, bytes) =
            for_claude(&Image::from_bytes(ImageFormat::Tiff, tiff.into_inner())).expect("png");
        assert_eq!(extension, "png");
        assert!(bytes.starts_with(b"\x89PNG"));
        assert_eq!(for_claude(&image(7)), Ok(("png", vec![7])));
        assert!(for_claude(&Image::from_bytes(ImageFormat::Tiff, vec![0])).is_err());
    }
}
