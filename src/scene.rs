//! What goes on the overlay: labels, outlines, the hint bar and the window
//! cards, and how each one is drawn.
//!
//! Modes build a list of [`Sprite`]s in screen coordinates. The overlay
//! draws the ones on each monitor and uploads only the pixels that changed.

use crate::a11y::Rect;
use crate::config::Theme;
use crate::ui::{Col, FontKind, Fonts, Painter, R};

pub const ACCENT: Col = Col(59, 130, 246, 255);
pub const ACCENT_SOFT: Col = Col(59, 130, 246, 40);
pub const MATCH: Col = Col(255, 196, 64, 255);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelStyle {
    pub theme: Theme,
    /// Text size in device pixels.
    pub size: f32,
}

impl LabelStyle {
    pub fn height(&self) -> f32 {
        (self.size * 1.5).round()
    }
    fn pad(&self) -> f32 {
        (self.size * 0.42).round()
    }
}

/// Colours of one label theme: fill top and bottom, edge, text, typed text.
struct Palette {
    top: Col,
    bottom: Col,
    edge: Col,
    text: Col,
    typed: Col,
    shadow: Col,
}

fn palette(t: Theme) -> Palette {
    match t {
        Theme::Dark => Palette {
            top: Col(44, 44, 50, 248),
            bottom: Col(26, 26, 30, 248),
            edge: Col(255, 255, 255, 34),
            text: Col(246, 246, 248, 255),
            typed: Col(246, 246, 248, 92),
            shadow: Col(0, 0, 0, 70),
        },
        Theme::Light => Palette {
            top: Col(255, 255, 255, 250),
            bottom: Col(236, 237, 240, 250),
            edge: Col(0, 0, 0, 40),
            text: Col(26, 26, 30, 255),
            typed: Col(26, 26, 30, 80),
            shadow: Col(0, 0, 0, 50),
        },
        Theme::Classic => Palette {
            top: Col(255, 230, 120, 252),
            bottom: Col(250, 200, 60, 252),
            edge: Col(160, 118, 10, 150),
            text: Col(48, 34, 0, 255),
            typed: Col(48, 34, 0, 90),
            shadow: Col(0, 0, 0, 60),
        },
        Theme::Glass => Palette {
            top: Col(40, 40, 48, 170),
            bottom: Col(18, 18, 22, 170),
            edge: Col(255, 255, 255, 80),
            text: Col(255, 255, 255, 255),
            typed: Col(255, 255, 255, 100),
            shadow: Col(0, 0, 0, 40),
        },
    }
}

#[derive(Debug, Clone)]
pub enum Kind {
    /// A key label. `typed` characters are already typed and shown faded.
    Label { text: String, typed: usize, style: LabelStyle, selected: bool },
    /// A rounded outline, optionally filled.
    Ring { color: Col, width: f32, radius: f32, fill: Option<Col> },
    /// A round number badge (scroll areas).
    Badge { text: String, size: f32, active: bool },
    /// The bar at the bottom that says what you can type.
    Hint { parts: Vec<HintPart>, size: f32 },
}

#[derive(Debug, Clone)]
pub enum HintPart {
    /// What the user has typed.
    Query(String),
    /// A key, drawn as a little keycap.
    Key(String),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Sprite {
    /// Where it goes, in root-window pixels.
    pub rect: Rect,
    pub kind: Kind,
}

/// Size of a label for `text`.
pub fn label_size(fonts: &mut Fonts, text: &str, style: &LabelStyle) -> (i32, i32) {
    let w = fonts.width(FontKind::Bold, &text.to_uppercase(), style.size);
    let h = style.height();
    let w = (w + style.pad() * 2.0).max(h);
    (w.ceil() as i32, h as i32)
}

/// Extra pixels drawn around a sprite (shadows, glows).
pub fn margin(kind: &Kind) -> i32 {
    match kind {
        Kind::Label { .. } => 3,
        Kind::Hint { .. } => 10,
        Kind::Ring { width, .. } => *width as i32 + 1,
        Kind::Badge { .. } => 2,
    }
}

/// Draws one sprite with `origin` (the monitor's top-left) subtracted.
pub fn draw(p: &mut Painter, s: &Sprite, origin: (i32, i32)) {
    let r = R::new(
        (s.rect.x - origin.0) as f32,
        (s.rect.y - origin.1) as f32,
        s.rect.w as f32,
        s.rect.h as f32,
    );
    match &s.kind {
        Kind::Label { text, typed, style, selected } => {
            draw_label(p, r, text, *typed, style, *selected);
        }
        Kind::Ring { color, width, radius, fill } => {
            if let Some(f) = fill {
                p.rrect(r, *radius, *f);
            }
            p.rrect_stroke(r, *radius, *width, *color);
        }
        Kind::Badge { text, size, active } => {
            let rad = r.h * 0.5;
            p.rrect(R::new(r.x, r.y + 1.0, r.w, r.h), rad, Col(0, 0, 0, 70));
            p.rrect(r, rad, if *active { ACCENT } else { Col(30, 30, 34, 235) });
            p.rrect_stroke(r, rad, 1.0, Col(255, 255, 255, if *active { 90 } else { 50 }));
            p.text_center(r, text, FontKind::Bold, *size, Col(255, 255, 255, 255));
        }
        Kind::Hint { parts, size } => draw_hint(p, r, parts, *size),
    }
}

fn draw_label(p: &mut Painter, r: R, text: &str, typed: usize, style: &LabelStyle, selected: bool) {
    let pal = palette(style.theme);
    let rad = (r.h * 0.3).round();
    // A soft shadow: two offset layers.
    p.rrect(R::new(r.x - 0.5, r.y + 1.0, r.w + 1.0, r.h + 1.5), rad + 1.0, pal.shadow.fade(0.6));
    p.rrect(R::new(r.x, r.y + 0.5, r.w, r.h + 0.5), rad, pal.shadow);
    let (top, bottom, text_col, typed_col) = if selected {
        (
            Col(84, 150, 255, 255),
            Col(46, 110, 230, 255),
            Col(255, 255, 255, 255),
            Col(255, 255, 255, 110),
        )
    } else {
        (pal.top, pal.bottom, pal.text, pal.typed)
    };
    p.rrect_vgrad(r, rad, top, bottom);
    p.rrect_stroke(r, rad, 1.0, if selected { Col(255, 255, 255, 90) } else { pal.edge });
    let up = text.to_uppercase();
    let tw = p.text_w(&up, FontKind::Bold, style.size);
    let mut x = r.cx() - tw * 0.5;
    let cy = r.cy() + 0.5;
    for (i, ch) in up.chars().enumerate() {
        let col = if i < typed { typed_col } else { text_col };
        let s = ch.to_string();
        x += p.text_vc(x, cy, &s, FontKind::Bold, style.size, col);
    }
}

fn keycap_w(p: &mut Painter, k: &str, size: f32) -> f32 {
    p.text_w(k, FontKind::Bold, size * 0.85) + size * 0.9
}

/// Width the hint bar needs.
pub fn hint_width(fonts: &mut Fonts, parts: &[HintPart], size: f32) -> f32 {
    let mut pm = tiny_skia::Pixmap::new(1, 1).expect("1x1 pixmap");
    let mut p = Painter::new(&mut pm, fonts, 1.0);
    hint_layout(&mut p, parts, size) + size * 2.2
}

fn hint_layout(p: &mut Painter, parts: &[HintPart], size: f32) -> f32 {
    let gap = size * 0.45;
    let mut w = 0.0;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            w += gap;
        }
        w += match part {
            HintPart::Query(q) => p.text_w(q, FontKind::Semi, size * 1.05) + size * 0.4,
            HintPart::Key(k) => keycap_w(p, k, size),
            HintPart::Text(t) => p.text_w(t, FontKind::Medium, size),
        };
    }
    w
}

fn draw_hint(p: &mut Painter, r: R, parts: &[HintPart], size: f32) {
    let rad = r.h * 0.5;
    p.rrect(R::new(r.x, r.y + 2.0, r.w, r.h), rad, Col(0, 0, 0, 60));
    p.rrect_vgrad(r, rad, Col(42, 42, 48, 244), Col(24, 24, 28, 244));
    p.rrect_stroke(r, rad, 1.0, Col(255, 255, 255, 30));
    let content = hint_layout(p, parts, size);
    let mut x = r.cx() - content * 0.5;
    let cy = r.cy();
    let gap = size * 0.45;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            x += gap;
        }
        match part {
            HintPart::Query(q) => {
                let w = p.text_vc(x, cy, q, FontKind::Semi, size * 1.05, Col(255, 255, 255, 255));
                // A caret after the query.
                let cx = x + w + size * 0.2;
                p.line(cx, cy - size * 0.55, cx, cy + size * 0.55, 1.5, ACCENT);
                x += w + size * 0.4;
            }
            HintPart::Key(k) => {
                let w = keycap_w(p, k, size);
                let kr = R::new(x, cy - size * 0.72, w, size * 1.44);
                p.rrect(kr, size * 0.3, Col(255, 255, 255, 26));
                p.rrect_stroke(kr, size * 0.3, 1.0, Col(255, 255, 255, 40));
                p.text_center(kr, k, FontKind::Bold, size * 0.85, Col(240, 240, 245, 255));
                x += w;
            }
            HintPart::Text(t) => {
                x += p.text_vc(x, cy, t, FontKind::Medium, size, Col(205, 205, 212, 255));
            }
        }
    }
}
