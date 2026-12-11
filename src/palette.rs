//! The Signal palette (Marathon-inspired: near-black, bone white, acid green, hot pink, cyan),
//! carried over from claudespace's Signal theme and extended to the 256-colour terminal palette.

use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, NamedColor, Rgb},
};

pub const fn hex(v: u32) -> Rgb {
    Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
}

pub struct Theme {
    pub bg: Rgb,
    pub surface: Rgb,
    pub surface2: Rgb,
    pub muted: Rgb,
    pub fg: Rgb,
    pub cursor: Rgb,
    pub accent: Rgb,
    pub accent2: Rgb,
    pub info: Rgb,
    pub border: Rgb,
    pub faint: Rgb,
    pub ansi: [Rgb; 16],
}

pub const SIGNAL: Theme = Theme {
    bg: hex(0x0a0a0b),
    surface: hex(0x121214),
    surface2: hex(0x1d1e20),
    muted: hex(0x9c9d96),
    fg: hex(0xf1f1ec),
    cursor: hex(0xc6ff1a),
    accent: hex(0xc6ff1a),
    accent2: hex(0xff2d6f),
    info: hex(0x34e7ff),
    border: hex(0x34363a),
    faint: hex(0x55565a),
    ansi: [
        hex(0x1d1e20), // black
        hex(0xff3b5c), // red
        hex(0xc6ff1a), // green
        hex(0xffd000), // yellow
        hex(0x4d8dff), // blue
        hex(0xff2d6f), // magenta
        hex(0x34e7ff), // cyan
        hex(0xc9c9c3), // white
        hex(0x55565a), // bright black
        hex(0xff6b7f), // bright red
        hex(0xdcff6b), // bright green
        hex(0xffe36b), // bright yellow
        hex(0x85b0ff), // bright blue
        hex(0xff6b9a), // bright magenta
        hex(0x7ff0ff), // bright cyan
        hex(0xf1f1ec), // bright white
    ],
};

fn dim(c: Rgb) -> Rgb {
    Rgb { r: (c.r as u16 * 2 / 3) as u8, g: (c.g as u16 * 2 / 3) as u8, b: (c.b as u16 * 2 / 3) as u8 }
}

/// The full palette indexed like alacritty's `Colors`: 0..256 indexed, then the named slots.
pub struct Palette([Rgb; 269]);

impl Palette {
    pub fn new(t: &Theme) -> Palette {
        let mut p = [Rgb::default(); 269];
        p[..16].copy_from_slice(&t.ansi);
        let steps = [0u8, 95, 135, 175, 215, 255];
        for i in 0..216 {
            p[16 + i] = Rgb { r: steps[i / 36], g: steps[(i / 6) % 6], b: steps[i % 6] };
        }
        for i in 0..24 {
            let v = 8 + i as u8 * 10;
            p[232 + i] = Rgb { r: v, g: v, b: v };
        }
        p[NamedColor::Foreground as usize] = t.fg;
        p[NamedColor::Background as usize] = t.bg;
        p[NamedColor::Cursor as usize] = t.cursor;
        for i in 0..8 {
            p[NamedColor::DimBlack as usize + i] = dim(t.ansi[i]);
        }
        p[NamedColor::BrightForeground as usize] = t.fg;
        p[NamedColor::DimForeground as usize] = dim(t.fg);
        Palette(p)
    }

    /// Resolve a cell colour, preferring colours the program set (OSC 4/10/11).
    pub fn resolve(&self, c: Color, overrides: &Colors) -> Rgb {
        match c {
            Color::Spec(rgb) => rgb,
            Color::Indexed(i) => overrides[i as usize].unwrap_or(self.0[i as usize]),
            Color::Named(n) => overrides[n as usize].unwrap_or(self.0[n as usize]),
        }
    }
}

pub fn to_f32(c: Rgb, a: f32) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, a]
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b) }
}
