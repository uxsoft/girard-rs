//! Terminal colors: an ANSI palette per appearance around the theme's
//! foreground and background, xterm's 256-color cube, and per-cell styling.

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui_kit::{Hsla, Rgba};

/// Dimmed text keeps this much of its color.
const DIM_OPACITY: f32 = 0.66;

const DARK: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666,
    0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
];
const LIGHT: [u32; 16] = [
    0x000000, 0xcd3131, 0x00bc00, 0x949800, 0x0451a5, 0xbc05bc, 0x0598bc, 0x555555, 0x666666,
    0xcd3131, 0x14ce14, 0xb5ba00, 0x0451a5, 0xbc05bc, 0x0598bc, 0xa5a5a5,
];

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    ansi: [Hsla; 16],
    pub foreground: Hsla,
    pub background: Hsla,
    pub cursor: Hsla,
}

impl Palette {
    pub fn new(dark: bool, foreground: Hsla, background: Hsla) -> Self {
        let ansi = if dark { DARK } else { LIGHT }.map(|hex| gpui_kit::rgb(hex).into());
        Self {
            ansi,
            foreground,
            background,
            cursor: foreground,
        }
    }

    /// Color `index` in alacritty's numbering: 16 ANSI colors, the 256-color
    /// cube and ramp, then foreground, background, cursor, dim and bright
    /// variants.
    pub fn indexed(&self, index: usize) -> Hsla {
        match index {
            0..16 => self.ansi[index],
            16..256 => rgb_to_hsla(cube(index as u8)),
            256 | 267 => self.foreground,
            257 => self.background,
            258 => self.cursor,
            259..267 => self.ansi[index - 259].opacity(DIM_OPACITY),
            268 => self.foreground.opacity(DIM_OPACITY),
            _ => self.foreground,
        }
    }

    /// [`Self::indexed`] for programs that ask for a color (OSC 4/10/11).
    pub fn rgb(&self, index: usize) -> Rgb {
        let rgba = self.indexed(index).to_rgb();
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        Rgb {
            r: byte(rgba.r),
            g: byte(rgba.g),
            b: byte(rgba.b),
        }
    }
}

/// The xterm color of a cube (16–231) or grayscale (232–255) index.
fn cube(index: u8) -> Rgb {
    if index >= 232 {
        let v = 8 + 10 * (index - 232);
        return Rgb { r: v, g: v, b: v };
    }
    let i = index - 16;
    let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    Rgb {
        r: level(i / 36),
        g: level(i / 6 % 6),
        b: level(i % 6),
    }
}

fn rgb_to_hsla(rgb: Rgb) -> Hsla {
    Rgba {
        r: rgb.r as f32 / 255.,
        g: rgb.g as f32 / 255.,
        b: rgb.b as f32 / 255.,
        a: 1.,
    }
    .into()
}

/// A color by index: what the program set, else the palette's.
fn indexed(index: usize, set: &Colors, palette: &Palette) -> Hsla {
    set[index].map_or_else(|| palette.indexed(index), rgb_to_hsla)
}

fn resolve(color: Color, bold: bool, set: &Colors, palette: &Palette) -> Hsla {
    match color {
        Color::Spec(rgb) => rgb_to_hsla(rgb),
        Color::Indexed(i) => {
            let i = i as usize;
            indexed(if bold && i < 8 { i + 8 } else { i }, set, palette)
        }
        Color::Named(named) => {
            let i = named as usize;
            let i = match named {
                _ if bold && i < 8 => i + 8,
                NamedColor::Foreground if bold => NamedColor::BrightForeground as usize,
                _ => i,
            };
            indexed(i, set, palette)
        }
    }
}

/// The background where the program hasn't set one.
pub fn default_background(set: &Colors, palette: &Palette) -> Hsla {
    indexed(NamedColor::Background as usize, set, palette)
}

/// A cell's text and background colors after bold, dim, inverse and hidden.
pub fn cell_colors(
    fg: Color,
    bg: Color,
    flags: Flags,
    set: &Colors,
    palette: &Palette,
) -> (Hsla, Hsla) {
    let mut fg = resolve(fg, flags.contains(Flags::BOLD), set, palette);
    let mut bg = resolve(bg, false, set, palette);
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if flags.contains(Flags::DIM) {
        fg = fg.opacity(DIM_OPACITY);
    }
    if flags.contains(Flags::HIDDEN) {
        fg = bg;
    }
    (fg, bg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> Palette {
        Palette::new(
            true,
            gpui_kit::rgb(0xeeeeee).into(),
            gpui_kit::rgb(0x111111).into(),
        )
    }

    #[::core::prelude::v1::test]
    fn cube_and_ramp_match_xterm() {
        assert_eq!(cube(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            cube(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(cube(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(cube(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            cube(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }

    #[::core::prelude::v1::test]
    fn styles_change_cell_colors() {
        let p = palette();
        let set = Colors::default();
        let fg = Color::Named(NamedColor::Foreground);
        let bg = Color::Named(NamedColor::Background);
        assert_eq!(
            cell_colors(fg, bg, Flags::empty(), &set, &p),
            (p.foreground, p.background)
        );
        assert_eq!(
            cell_colors(fg, bg, Flags::INVERSE, &set, &p),
            (p.background, p.foreground)
        );
        let (dim, _) = cell_colors(fg, bg, Flags::DIM, &set, &p);
        assert_eq!(dim, p.foreground.opacity(DIM_OPACITY));
        // Bold makes the first eight colors bright.
        let red = Color::Named(NamedColor::Red);
        assert_eq!(
            cell_colors(red, bg, Flags::BOLD, &set, &p).0,
            p.indexed(NamedColor::BrightRed as usize)
        );
        assert_eq!(default_background(&set, &p), p.background);
    }

    #[::core::prelude::v1::test]
    fn program_colors_override_the_palette() {
        let p = palette();
        let mut set = Colors::default();
        set[1] = Some(Rgb { r: 1, g: 2, b: 3 });
        let (fg, _) = cell_colors(
            Color::Indexed(1),
            Color::Named(NamedColor::Background),
            Flags::empty(),
            &set,
            &p,
        );
        assert_eq!(fg, rgb_to_hsla(Rgb { r: 1, g: 2, b: 3 }));
        assert_eq!(
            p.rgb(257),
            Rgb {
                r: 0x11,
                g: 0x11,
                b: 0x11
            }
        );
    }
}
