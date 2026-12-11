//! Drawing helpers: text, frames and terminal grids, all emitted as instanced quads.

use alacritty_terminal::{
    index::Point,
    term::cell::Flags,
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use unicode_width::UnicodeWidthChar;

use crate::{
    fx::{self, Decode, Decoded},
    gfx::{
        Gpu, Inst, KIND_COLOR, KIND_MASK,
        font::{self, Fonts},
    },
    mux::Rect,
    palette::{self, Palette, Theme},
    term::RemoteTerminal,
};

pub struct Painter<'a> {
    pub insts: &'a mut Vec<Inst>,
    pub gpu: &'a mut Gpu,
    pub fonts: &'a mut Fonts,
    pub scale: f32,
    /// Decodes in progress; glyphs inside them resolve out of noise.
    pub decodes: &'a [Decode],
    /// The colour noise glyphs start out in.
    pub hot: [f32; 4],
}

pub enum CursorStyle {
    /// Focused pane, cursor visible this blink phase.
    Solid,
    /// Focused pane, blinked off.
    Off,
    /// Unfocused pane or window.
    Hollow,
}

impl Painter<'_> {
    pub fn cw(&self) -> f32 {
        self.fonts.cell_w
    }
    pub fn ch(&self) -> f32 {
        self.fonts.cell_h
    }
    /// One device-independent pixel, at least one physical pixel.
    pub fn px(&self) -> f32 {
        self.scale.round().max(1.0)
    }

    pub fn rect(&mut self, r: Rect, c: Rgb, a: f32) {
        if r.w > 0.0 && r.h > 0.0 {
            self.insts.push(Inst::rect(r.x, r.y, r.w, r.h, palette::to_f32(c, a)));
        }
    }

    pub fn frame(&mut self, r: Rect, t: f32, c: Rgb, a: f32) {
        self.rect(Rect::new(r.x, r.y, r.w, t), c, a);
        self.rect(Rect::new(r.x, r.bottom() - t, r.w, t), c, a);
        self.rect(Rect::new(r.x, r.y, t, r.h), c, a);
        self.rect(Rect::new(r.right() - t, r.y, t, r.h), c, a);
    }

    pub fn glyph(&mut self, c: char, style: u8, x: f32, y: f32, color: [f32; 4]) {
        if c == ' ' || c == '\0' {
            return;
        }
        let (mut c, mut color) = (c, color);
        if !self.decodes.is_empty() && c.width() == Some(1) {
            let (cw, ch) = (self.cw(), self.ch());
            let (cx, cy) = (x + cw * 0.5, y + ch * 0.5);
            if let Some(d) = self.decodes.iter().find(|d| d.rect.contains(cx, cy)) {
                let col = ((x - d.rect.x) / cw).max(0.0) as u32;
                let row = ((y - d.rect.y) / ch).max(0.0) as u32;
                match fx::decode_cell(d, col, row, d.rect.w / cw, d.rect.h / ch) {
                    Decoded::Blank => return,
                    Decoded::Noise(n, k) => {
                        c = n;
                        color = std::array::from_fn(|i| self.hot[i] + (color[i] - self.hot[i]) * k);
                    }
                    Decoded::Real => {}
                }
            }
        }
        if let Some(g) = self.gpu.glyph(self.fonts, c, style) {
            let (gx, gy) = ((x + g.left).round(), (y + self.fonts.baseline - g.top).round());
            self.insts.push(Inst {
                pos: [gx, gy],
                size: [g.w, g.h],
                uv: g.uv,
                color,
                kind: if g.color { KIND_COLOR } else { KIND_MASK },
            });
        }
    }

    /// Width of `s` in cells.
    pub fn cells(s: &str) -> usize {
        s.chars().map(|c| c.width().unwrap_or(0)).sum()
    }

    /// Draw text on the cell grid starting at (x, y); stops before `max_w` pixels, ending in
    /// an ellipsis if it had to cut. Returns the x after the last character.
    pub fn text(&mut self, x: f32, y: f32, s: &str, c: Rgb, style: u8, max_w: f32) -> f32 {
        let cw = self.cw();
        let max_cells = (max_w / cw).floor().max(0.0) as usize;
        let total = Self::cells(s);
        let color = palette::to_f32(c, 1.0);
        let mut used = 0;
        let mut cx = x;
        for ch in s.chars() {
            let w = ch.width().unwrap_or(0);
            if w == 0 {
                continue;
            }
            if total > max_cells && used + w >= max_cells {
                if max_cells > 0 {
                    self.glyph('…', style, cx, y, color);
                    cx += cw;
                }
                break;
            }
            if used + w > max_cells {
                break;
            }
            self.glyph(ch, style, cx, y, color);
            cx += w as f32 * cw;
            used += w;
        }
        cx
    }

    /// Draw a terminal's visible grid with its top-left at (x, y). Returns the cursor's cell,
    /// for placing input-method text.
    pub fn terminal(
        &mut self,
        t: &RemoteTerminal,
        x0: f32,
        y0: f32,
        pal: &Palette,
        th: &Theme,
        cursor_style: CursorStyle,
    ) -> Option<Rect> {
        let (cw, ch) = (self.cw(), self.ch());
        let (underline_pos, thickness) = (self.fonts.underline_pos, self.fonts.thickness);
        let content = t.term.renderable_content();
        let colors = content.colors;
        let cursor = content.cursor;
        let offset = content.display_offset as i32;
        let selection = content.selection;
        let mut cursor_at = None;
        let default_bg = pal.resolve(Color::Named(NamedColor::Background), colors);
        let solid = matches!(cursor_style, CursorStyle::Solid) && cursor.shape == CursorShape::Block;
        let show_cursor = cursor.shape != CursorShape::Hidden && !matches!(cursor_style, CursorStyle::Off);
        let mut cursor_cell: Option<(f32, f32, f32)> = None;
        let mut decorations = Vec::new();

        for cell in content.display_iter {
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let row = cell.point.line.0 + offset;
            let x = x0 + cell.point.column.0 as f32 * cw;
            let y = y0 + row as f32 * ch;
            let w = if flags.contains(Flags::WIDE_CHAR) { cw * 2.0 } else { cw };
            let mut fg = pal.resolve(cell.fg, colors);
            let mut bg = pal.resolve(cell.bg, colors);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = palette::mix(fg, bg, 0.4);
            }
            if selection.is_some_and(|s| s.contains(cell.point)) {
                bg = th.accent;
                fg = th.bg;
            }
            let at_cursor = cell.point == Point::new(cursor.point.line, cursor.point.column);
            if at_cursor && cursor.shape != CursorShape::Hidden {
                cursor_at = Some(Rect::new(x, y, w, ch));
            }
            let is_cursor = show_cursor && at_cursor;
            if is_cursor {
                cursor_cell = Some((x, y, w));
                if solid {
                    bg = th.cursor;
                    fg = th.bg;
                }
            }
            if bg != default_bg || (is_cursor && solid) {
                self.rect(Rect::new(x, y, w, ch), bg, 1.0);
            }
            if flags.contains(Flags::HIDDEN) {
                continue;
            }
            let mut style = 0;
            if flags.contains(Flags::BOLD) {
                style |= font::BOLD;
            }
            if flags.contains(Flags::ITALIC) {
                style |= font::ITALIC;
            }
            let color = palette::to_f32(fg, 1.0);
            if flags.intersects(Flags::ALL_UNDERLINES) {
                decorations.push(Inst::rect(x, y + underline_pos, w, thickness, color));
            }
            if flags.contains(Flags::STRIKEOUT) {
                decorations.push(Inst::rect(x, y + (ch / 2.0).round(), w, thickness, color));
            }
            self.glyph(cell.c, style, x, y, color);
        }
        self.insts.extend(decorations);

        if let Some((x, y, w)) = cursor_cell {
            let t = (1.5 * self.scale).round().max(1.0);
            let r = Rect::new(x, y, w, ch);
            match (cursor_style, cursor.shape) {
                (CursorStyle::Solid, CursorShape::Block) => {}
                (CursorStyle::Solid, CursorShape::Beam) => self.rect(Rect::new(x, y, t * 1.5, ch), th.cursor, 1.0),
                (CursorStyle::Solid, CursorShape::Underline) => {
                    self.rect(Rect::new(x, y + ch - t, w, t), th.cursor, 1.0)
                }
                _ => self.frame(r, t, th.cursor, 0.8),
            }
        }
        cursor_at
    }
}
