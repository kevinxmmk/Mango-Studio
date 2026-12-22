// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The workspace picture: the one the user picked (Settings > Theme ▸ Background,
//! `crate::background`), else a `.flstheme`'s (`BackPicFilename` while `BackMode` shows a
//! picture, `Palette::wallpaper`). Read from disk and drawn over the workspace colour, behind
//! the windows; the user's is dimmed toward that colour by the Background dim slider.
// spec: ui/flstheme.md §1, §3
//
// Lemon Studio choices (the spec gives the keys, not the drawing): the picture covers the workspace right of the
// browser, scaled to fill it with its proportions kept and centred, the overflow cut off; the logo watermark and the
// version line are left out over it. PNG and JPEG files are read; another format, or a file that is missing or does not
// decode, leaves the plain colour. A relative name is the theme file's folder's: a theme taken in from a file (Load
// theme..., a drop, the user's `themes` folder) has its names made absolute against that file's folder, since the
// applied theme is kept as `current.flstheme` in the user folder; a name still relative there is that folder's.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use os_ui::Rect;

use crate::app::Ui;

/// The theme keys that name files (spec §1).
const FILE_KEYS: [&str; 2] = ["BackPicFilename", "BackHTMLFileName"];

/// Pictures larger than this on either side are not read (a theme's).
const MAX_SIDE: usize = 8192;
/// The user's background picture is held to less: a phone photo past this on either side is
/// not read, so decoding one cannot take the memory a 50-megapixel picture would.
const USER_MAX_SIDE: usize = 6144;
/// A picture file larger than this is not read at all.
const MAX_BYTES: u64 = 48 * 1024 * 1024;
/// The picture kept decoded is shrunk to fit this box (its proportions kept): the workspace
/// it covers is no larger, and a phone does not hold a full-size photo for it.
const HELD_MAX: usize = 2560;

/// A decoded picture: width, height and `0x00RRGGBB` pixels.
type Image = (usize, usize, Vec<u32>);

/// A theme's file name `name` as a path: Windows separators read as separators everywhere, a relative name joined to
/// `dir` (the theme file's folder).
pub fn resolve(name: &str, dir: Option<&Path>) -> PathBuf {
    let name = name.trim();
    let p = if cfg!(windows) { PathBuf::from(name) } else { PathBuf::from(name.replace('\\', "/")) };
    match dir {
        Some(d) if p.is_relative() => d.join(p),
        _ => p,
    }
}

/// `text` (a `.flstheme` read from a file in `dir`) with its relative file names made absolute against `dir`; the rest of
/// the text as it was.
pub fn absolute_names(text: &str, dir: &Path) -> String {
    let mut out = text.to_string();
    for key in FILE_KEYS {
        let Some(name) = os_theme::fl::get_key(text, key).filter(|n| !n.is_empty()) else { continue };
        if resolve(name, None).is_relative() {
            out = os_theme::fl::set_key(&out, key, &resolve(name, Some(dir)).to_string_lossy());
        }
    }
    out
}

/// A PNG or JPEG file's picture; `None` for another format, a file that is missing or does not decode, or one larger
/// than `max_side` on either side or `MAX_BYTES` on disk.
/// Whether the user's background picture at `path` is one the painter will read: a PNG
/// or JPEG within the user's caps (48 MB, 6144 px a side). "Choose picture..."
/// (`crate::background`) asks before taking a file in, so a refusal is said at the pick
/// instead of the picture silently leaving the plain colour.
pub(crate) fn readable_user_picture(path: &Path) -> bool {
    read_capped(path, USER_MAX_SIDE).is_some()
}

fn read_capped(path: &Path, max_side: usize) -> Option<Image> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    decode_capped(&std::fs::read(path).ok()?, max_side)
}

/// `read_capped` on the file's bytes.
fn decode_capped(bytes: &[u8], max_side: usize) -> Option<Image> {
    let fits = |w: usize, h: usize| w > 0 && h > 0 && w <= max_side && h <= max_side;
    if bytes.len() > 24 && bytes.starts_with(b"\x89PNG") {
        // The IHDR chunk's width and height come first, big-endian.
        let side = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        if !fits(side(16), side(20)) {
            return None;
        }
        return os_ui::Canvas::decode_png(bytes);
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut d = jpeg_decoder::Decoder::new(bytes);
    d.read_info().ok()?;
    let info = d.info()?;
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    if !fits(w, h) {
        return None;
    }
    let data = d.decode().ok()?;
    let rgb = |r: u8, g: u8, b: u8| u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    use jpeg_decoder::PixelFormat;
    let px: Vec<u32> = match info.pixel_format {
        PixelFormat::RGB24 => data.as_chunks::<3>().0.iter().map(|p| rgb(p[0], p[1], p[2])).collect(),
        PixelFormat::L8 => data.iter().map(|&l| rgb(l, l, l)).collect(),
        // Big-endian: the high byte first.
        PixelFormat::L16 => data.as_chunks::<2>().0.iter().map(|p| rgb(p[0], p[0], p[0])).collect(),
        PixelFormat::CMYK32 => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let ink = |c: u8| ((255 - u32::from(c)) * (255 - u32::from(p[3])) / 255) as u8;
                rgb(ink(p[0]), ink(p[1]), ink(p[2]))
            })
            .collect(),
    };
    (px.len() == w * h).then_some((w, h, px))
}

/// `px` (`w` x `h`) cut to the proportions of `dw` x `dh` around its centre, then resampled to that size.
pub fn cover(w: usize, h: usize, px: &[u32], dw: usize, dh: usize) -> Vec<u32> {
    let (cw, ch) = if w * dh > h * dw { ((h * dw / dh).clamp(1, w), h) } else { (w, (w * dh / dw).clamp(1, h)) };
    let (x0, y0) = ((w - cw) / 2, (h - ch) / 2);
    let cut: Vec<u32> = (y0..y0 + ch).flat_map(|y| px[y * w + x0..y * w + x0 + cw].iter().copied()).collect();
    os_ui::resample(cw, ch, &cut, dw, dh)
}

/// `image` shrunk to fit `HELD_MAX` on either side, its proportions kept; one that already
/// fits is itself.
fn shrink(image: Image) -> Image {
    let (w, h, px) = image;
    if w <= HELD_MAX && h <= HELD_MAX {
        return (w, h, px);
    }
    let (dw, dh) = if w >= h { (HELD_MAX, (h * HELD_MAX / w).max(1)) } else { ((w * HELD_MAX / h).max(1), HELD_MAX) };
    (dw, dh, os_ui::resample(w, h, &px, dw, dh))
}

/// The picture last asked for: its key (the theme's name for it, or the user's choice), the picture (`None`: not
/// readable) and its copy scaled to the size it was last drawn at.
struct Held {
    name: String,
    image: Option<Image>,
    scaled: Option<Image>,
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

/// Drops the picture read last, so the next paint reads its file again (a theme file taken in anew).
pub fn forget() {
    HELD.with(|h| *h.borrow_mut() = None);
}

/// Draws the workspace picture over `work` (the workspace right of the browser), covering
/// it: the user's chosen background (`crate::background`, dimmed toward the workspace
/// colour), else the applied theme's. False when there is none or it cannot be read: the
/// plain colour shows.
pub fn paint(ui: &mut Ui, work: Rect) -> bool {
    // The user's choice wins over the theme's picture; one that cannot be read leaves the
    // plain colour rather than falling back to the theme's.
    let (key, path, max_side, dim) = match crate::background::chosen() {
        Some(_) => {
            let Some(path) = crate::background::chosen_path() else { return false };
            // Keyed by the file, not only the name: the same name can sit in both
            // Backgrounds folders, and the copy resolved can change under it.
            (format!("background:{}", path.display()), path, USER_MAX_SIDE, crate::background::dim())
        }
        None => {
            let Some(name) = ui.t.wallpaper.as_deref() else { return false };
            // A name still relative is the user folder's, where `current.flstheme` is.
            (name.to_string(), resolve(name, crate::app::theme_dir().as_deref()), MAX_SIDE, 0)
        }
    };
    let k = ui.c.scale;
    let (dw, dh) = ((work.w * k).round().max(1.0) as usize, (work.h * k).round().max(1.0) as usize);
    let painted = HELD.with(|held| {
        let mut held = held.borrow_mut();
        if held.as_ref().is_none_or(|h| h.name != key) {
            // Read once per picture, and kept shrunk (`shrink`).
            let image = read_capped(&path, max_side).map(shrink);
            *held = Some(Held { name: key, image, scaled: None });
        }
        let h = held.as_mut().expect("just set");
        let Some((w, ht, px)) = &h.image else { return false };
        if h.scaled.as_ref().is_none_or(|s| (s.0, s.1) != (dw, dh)) {
            h.scaled = Some((dw, dh, cover(*w, *ht, px, dw, dh)));
        }
        let (sw, sh, spx) = h.scaled.as_ref().expect("just set");
        ui.c.image(work, *sw, *sh, spx);
        true
    });
    // The dim is a wash of the workspace colour over the picture, so moving the slider
    // never rescales it.
    let alpha = crate::background::dim_alpha(dim);
    if painted && alpha > 0 {
        ui.c.fill_rect(work, ui.t.workspace.with_alpha(alpha));
    }
    painted
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A relative name is the theme file's folder's, with `\` read as a separator; absolute names and the rest of the
    /// text stay as they were.
    #[test]
    fn relative_names_are_made_absolute() {
        let dir = std::env::temp_dir().join("lemon-themes");
        let text = "\u{feff}Hue=4\r\nBackPicFilename=..\\Pictures\\wall.jpg\r\nBackHTMLFileName=\r\nBackMode=2\r\n";
        let out = absolute_names(text, &dir);
        let want = dir.join("..").join("Pictures").join("wall.jpg");
        assert_eq!(os_theme::fl::get_key(&out, "BackPicFilename").map(PathBuf::from), Some(want.clone()));
        assert_eq!(os_theme::fl::remove_key(&out, "BackPicFilename"), os_theme::fl::remove_key(text, "BackPicFilename"));
        assert_eq!(resolve("..\\Pictures\\wall.jpg", Some(&dir)), want);
        let abs = std::env::temp_dir().join("wall.png");
        let text = format!("BackPicFilename={}\n", abs.display());
        assert_eq!(absolute_names(&text, &dir), text, "an absolute name is kept");
        assert_eq!(resolve(&abs.to_string_lossy(), Some(&dir)), abs);
    }

    /// PNG and JPEG pictures decode (a JPEG's colours within its compression); other bytes do not.
    #[test]
    fn png_and_jpeg_pictures_decode() {
        let mut pm = tiny_skia::Pixmap::new(3, 2).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(0x10, 0x80, 0xf0, 0xff));
        let (w, h, px) = decode_capped(&pm.encode_png().unwrap(), MAX_SIDE).expect("png");
        assert_eq!((w, h), (3, 2));
        assert!(px.iter().all(|&p| p == 0x1080f0));
        let (w, h, px) = decode_capped(JPEG_RED_8X8, MAX_SIDE).expect("jpeg");
        assert_eq!((w, h, px.len()), (8, 8, 64));
        let near = |p: u32| ((p >> 16) & 0xff) > 0xe0 && ((p >> 8) & 0xff) < 0x20 && (p & 0xff) < 0x20;
        assert!(px.iter().all(|&p| near(p)), "{:06x}", px[0]);
        assert!(decode_capped(b"GIF89a....", MAX_SIDE).is_none());
        assert!(decode_capped(&JPEG_RED_8X8[..40], MAX_SIDE).is_none(), "a cut file");
        assert!(read_capped(Path::new("/no/such/picture.png"), MAX_SIDE).is_none());
    }

    /// A picture past the side cap is not read, whichever format says so in its header; one
    /// at the cap is.
    #[test]
    fn a_picture_past_the_side_cap_is_not_read() {
        assert!(decode_capped(JPEG_RED_8X8, 8).is_some(), "at the cap");
        assert!(decode_capped(JPEG_RED_8X8, 7).is_none(), "past it");
        // A PNG header naming a huge picture: refused on the header, before any decoding.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&7000u32.to_be_bytes());
        png.extend_from_slice(&100u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        assert!(decode_capped(&png, USER_MAX_SIDE).is_none(), "7000 wide is past the user's cap");
    }

    /// The picture kept decoded fits the held box with its proportions kept; a small one is
    /// itself.
    #[test]
    fn the_held_picture_is_shrunk_to_fit() {
        let (w, h, px) = shrink((5120, 2880, vec![7; 5120 * 2880]));
        assert_eq!((w, h, px.len()), (HELD_MAX, 1440, HELD_MAX * 1440));
        let (w, h, _) = shrink((1000, 4000, vec![7; 1000 * 4000]));
        assert_eq!((w, h), (640, HELD_MAX));
        assert_eq!(shrink((736, 414, vec![7; 736 * 414])).0, 736, "already fits");
    }

    /// Cover keeps the picture's proportions: a wide picture loses its sides, a tall one its top and bottom.
    #[test]
    fn cover_cuts_to_the_target_proportions() {
        // 4 x 1: columns 0 1 2 3.
        let px = [0u32, 1, 2, 3];
        assert_eq!(cover(4, 1, &px, 2, 1), vec![1, 2], "the middle two columns");
        let px = [0u32, 1, 2, 3];
        assert_eq!(cover(1, 4, &px, 1, 2), vec![1, 2], "the middle two rows");
        assert_eq!(cover(2, 2, &[5, 5, 5, 5], 4, 4), vec![5; 16]);
    }

    /// An 8 x 8 baseline JPEG, pure red (made for this test).
    const JPEG_RED_8X8: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43,
        0x00, 0x03, 0x02, 0x02, 0x03, 0x02, 0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04, 0x05, 0x0a, 0x07,
        0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d, 0x0e, 0x12, 0x10, 0x0d, 0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10,
        0x11, 0x13, 0x14, 0x15, 0x15, 0x15, 0x0c, 0x0f, 0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x03, 0x04,
        0x04, 0x05, 0x04, 0x05, 0x09, 0x05, 0x05, 0x09, 0x14, 0x0d, 0x0b, 0x0d, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14,
        0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x08, 0x03,
        0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc4, 0x00, 0x15, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x07, 0x09, 0xff, 0xc4, 0x00, 0x14, 0x11, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0x3a, 0x03, 0x15, 0x4d, 0xff, 0xd9,
    ];
}
