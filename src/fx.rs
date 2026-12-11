//! Animations: short-lived effects on parts of the screen. Shader effects (CRT open, scan,
//! glitch, flash, alarm) become `post::Region`s; decode-from-noise is done on the CPU while
//! drawing glyphs (see `ui::Painter::glyph`).

use std::time::{Duration, Instant};

use crate::{
    gfx::post::{MAX_REGIONS, Region, kind},
    mux::Rect,
};

/// The part of the screen an effect plays on; resolved to a rectangle every frame, so effects
/// follow the layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Everything right of the sidebar: tabs, panes and the status bar.
    Main,
    /// The pane area only.
    Panes,
    Sidebar,
    TabBar,
    StatusBar,
    Pane(String),
    Session(String),
    Toast,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A `post::kind` constant.
    Shader(f32),
    Decode,
}

impl Kind {
    pub const CRT_OPEN: Kind = Kind::Shader(kind::CRT_OPEN);
    pub const SCAN_RIGHT: Kind = Kind::Shader(kind::SCAN_RIGHT);
    pub const SCAN_DOWN: Kind = Kind::Shader(kind::SCAN_DOWN);
    pub const GLITCH: Kind = Kind::Shader(kind::GLITCH);
    pub const FLASH: Kind = Kind::Shader(kind::FLASH);
    pub const ALARM: Kind = Kind::Shader(kind::ALARM);

    /// Effects that reveal their area; until they start, the area stays hidden.
    fn reveals(self) -> bool {
        matches!(self, Kind::Decode) || self == Kind::CRT_OPEN || self == Kind::SCAN_RIGHT || self == Kind::SCAN_DOWN
    }
}

struct Anim {
    target: Target,
    kind: Kind,
    start: Instant,
    dur: Duration,
    seed: u32,
    intensity: f32,
}

/// A decode in progress over `rect`: glyphs inside it resolve out of noise.
#[derive(Clone, Copy, Debug)]
pub struct Decode {
    pub rect: Rect,
    pub a: f32,
    pub tick: u32,
    pub seed: u32,
}

#[derive(Default)]
pub struct Fx {
    anims: Vec<Anim>,
    seed: u32,
    /// Off: `play` does nothing.
    pub disabled: bool,
}

impl Fx {
    /// Start `kind` on `target` after `delay_ms`, lasting `ms`. Replaces the same effect on
    /// the same target rather than stacking it.
    pub fn play(&mut self, target: Target, kind: Kind, delay_ms: u64, ms: u64) {
        self.play_k(target, kind, delay_ms, ms, 1.0);
    }

    pub fn play_k(&mut self, target: Target, kind: Kind, delay_ms: u64, ms: u64, intensity: f32) {
        if self.disabled {
            return;
        }
        self.anims.retain(|a| !(a.target == target && a.kind == kind));
        self.seed = self.seed.wrapping_add(0x9E37_79B9);
        self.anims.push(Anim {
            target,
            kind,
            start: Instant::now() + Duration::from_millis(delay_ms),
            dur: Duration::from_millis(ms.max(1)),
            seed: self.seed >> 8,
            intensity,
        });
    }

    /// Drop every effect on `target` (it no longer exists).
    pub fn forget(&mut self, target: &Target) {
        self.anims.retain(|a| a.target != *target);
    }

    pub fn busy(&self) -> bool {
        !self.anims.is_empty()
    }

    /// This frame's shader regions and decodes. `resolve` maps targets to rectangles; effects
    /// whose target is gone are skipped.
    pub fn frame(&mut self, now: Instant, resolve: impl Fn(&Target) -> Option<Rect>) -> (Vec<Region>, Vec<Decode>) {
        self.anims.retain(|a| now < a.start + a.dur);
        let mut regions = Vec::new();
        let mut decodes = Vec::new();
        for a in &self.anims {
            let pending = now < a.start;
            if pending && !a.kind.reveals() {
                continue;
            }
            let Some(rect) = resolve(&a.target) else { continue };
            let elapsed = now.saturating_duration_since(a.start);
            let t = (elapsed.as_secs_f32() / a.dur.as_secs_f32()).clamp(0.0, 1.0);
            match a.kind {
                Kind::Decode => {
                    decodes.push(Decode { rect, a: t, tick: (elapsed.as_millis() / 40) as u32, seed: a.seed });
                }
                Kind::Shader(k) if regions.len() < MAX_REGIONS => {
                    regions.push(Region {
                        rect: [rect.x, rect.y, rect.w, rect.h],
                        p: [k, t, (a.seed & 0xffff) as f32, a.intensity],
                    });
                }
                Kind::Shader(_) => {}
            }
        }
        (regions, decodes)
    }
}

pub const NOISE: &[char] = &[
    '▓', '▒', '░', '█', '▚', '▞', '▖', '▘', '▗', '▝', '/', '\\', '+', '=', '#', '%', '0', '1', '<', '>', '_', '|', '×',
    '◢', '◣',
];

pub fn hash(a: u32, b: u32, c: u32) -> u32 {
    let mut h = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77) ^ c.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

pub fn unit(h: u32) -> f32 {
    (h & 0xffff) as f32 / 65535.0
}

/// What a decode does to the character at cell (col, row) of a `cols`×`rows` area.
pub enum Decoded {
    /// Not yet reached: draw nothing.
    Blank,
    /// Resolving: draw this noise glyph, `k` of the way from hot to the real colour.
    Noise(char, f32),
    /// Done: draw the real character.
    Real,
}

/// Every character resolves out of cycling noise glyphs, sweeping left to right (the
/// claudespace decode).
pub fn decode_cell(d: &Decode, col: u32, row: u32, cols: f32, rows: f32) -> Decoded {
    let dx = col as f32 / cols.max(1.0);
    let dy = row as f32 / rows.max(1.0);
    let r = unit(hash(col, row, d.seed));
    let start = (dx * 0.5 + dy * 0.2 + r * 0.18).min(0.82);
    let end = start + 0.14;
    if d.a < start {
        Decoded::Blank
    } else if d.a < end {
        let k = (d.a - start) / (end - start);
        Decoded::Noise(NOISE[hash(col, row, d.tick ^ d.seed) as usize % NOISE.len()], k * 0.6)
    } else {
        Decoded::Real
    }
}
