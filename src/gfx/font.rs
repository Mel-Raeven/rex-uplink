//! Font loading, cell metrics and glyph rasterization.
//!
//! JetBrains Mono and the Nerd Font symbols are bundled, matching Ghostty's built-in
//! defaults; system fonts (emoji, CJK, other symbols) fill in through cosmic-text fallback.

use std::collections::HashMap;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent,
    Weight, fontdb,
};

pub const FAMILY: &str = "JetBrains Mono";

const EMBEDDED: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
    include_bytes!("../../assets/fonts/SymbolsNerdFontMono-Regular.ttf"),
];

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

/// A rasterized glyph, RGBA8. Mask glyphs are white with coverage in alpha.
pub struct Raster {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub color: bool,
    pub rgba: Vec<u8>,
}

pub struct Fonts {
    sys: FontSystem,
    swash: SwashCache,
    pub size_px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Distance from the top of the cell to the baseline.
    pub baseline: f32,
    pub underline_pos: f32,
    pub thickness: f32,
    shaped: HashMap<(char, u8), Option<CacheKey>>,
    family: String,
}

impl Fonts {
    /// `family` is a monospace family to use instead of the bundled JetBrains Mono; it falls
    /// back to that if it isn't installed.
    pub fn new(size_px: f32, family: Option<&str>) -> Fonts {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        for f in EMBEDDED {
            db.load_font_data(f.to_vec());
        }
        let family = family
            .filter(|want| db.faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(want))))
            .map(|want| {
                // fontdb matches names exactly, so use the installed spelling.
                db.faces()
                    .flat_map(|f| f.families.iter())
                    .find(|(n, _)| n.eq_ignore_ascii_case(want))
                    .map(|(n, _)| n.clone())
                    .unwrap_or_else(|| want.to_string())
            })
            .unwrap_or_else(|| FAMILY.to_string());
        let sys = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mut fonts = Fonts {
            sys,
            swash: SwashCache::new(),
            size_px,
            cell_w: 1.0,
            cell_h: 1.0,
            baseline: 1.0,
            underline_pos: 1.0,
            thickness: 1.0,
            shaped: HashMap::new(),
            family,
        };
        fonts.measure();
        fonts
    }

    fn measure(&mut self) {
        let size = self.size_px;
        let mut buf = Buffer::new(&mut self.sys, Metrics::new(size, size * 1.3));
        buf.set_size(None, None);
        buf.set_text("M", &Attrs::new().family(Family::Name(&self.family)), Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.sys, false);
        let Some((font_id, advance)) = buf
            .layout_runs()
            .next()
            .and_then(|r| r.glyphs.first().map(|g| (g.font_id, g.w)))
        else {
            return;
        };
        self.cell_w = advance.round().max(1.0);
        if let Some(font) = self.sys.get_font(font_id, Weight::NORMAL) {
            let m = font.as_swash().metrics(&[]);
            let k = size / m.units_per_em as f32;
            let ascent = m.ascent * k;
            let descent = m.descent * k;
            let leading = m.leading * k;
            self.cell_h = (ascent + descent + leading).ceil().max(1.0);
            self.baseline = (ascent + leading / 2.0).round();
            self.thickness = (m.stroke_size * k).round().max(1.0);
            self.underline_pos = (self.baseline - m.underline_offset * k).round();
        }
    }

    fn shape(&mut self, c: char, style: u8) -> Option<CacheKey> {
        if let Some(k) = self.shaped.get(&(c, style)) {
            return *k;
        }
        let attrs = Attrs::new()
            .family(Family::Name(&self.family))
            .weight(if style & BOLD != 0 { Weight::BOLD } else { Weight::NORMAL })
            .style(if style & ITALIC != 0 { Style::Italic } else { Style::Normal });
        let mut buf = Buffer::new(&mut self.sys, Metrics::new(self.size_px, self.cell_h));
        buf.set_size(None, None);
        let mut s = [0u8; 4];
        buf.set_text(c.encode_utf8(&mut s), &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.sys, false);
        let key = buf
            .layout_runs()
            .next()
            .and_then(|r| r.glyphs.first().map(|g| g.physical((0.0, 0.0), 1.0).cache_key))
            .filter(|k| k.glyph_id != 0);
        self.shaped.insert((c, style), key);
        key
    }

    pub fn rasterize(&mut self, c: char, style: u8) -> Option<Raster> {
        let key = self.shape(c, style)?;
        let img = self.swash.get_image_uncached(&mut self.sys, key)?;
        let (w, h) = (img.placement.width, img.placement.height);
        if w == 0 || h == 0 {
            return None;
        }
        let (rgba, color) = match img.content {
            SwashContent::Mask => (img.data.iter().flat_map(|&a| [255, 255, 255, a]).collect(), false),
            SwashContent::Color => (img.data, true),
            // Subpixel masks: use the green channel as plain coverage.
            SwashContent::SubpixelMask => {
                (img.data.chunks_exact(4).flat_map(|p| [255, 255, 255, p[1]]).collect(), false)
            }
        };
        Some(Raster { left: img.placement.left, top: img.placement.top, width: w, height: h, color, rgba })
    }
}
