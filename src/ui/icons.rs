//! Line icons, drawn on a 16×16 grid and scaled to any size.

use tiny_skia::{Path, PathBuilder};

use super::paint::{Col, Painter, R, rrect_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// The Homing mark: a keycap with the home-row bump.
    Mark,
    Pointer,
    Scroll,
    Windows,
    Grid,
    Keyboard,
    Apps,
    Chart,
    Sliders,
    Info,
    Check,
    Close,
    Chevron,
    Power,
    Pause,
    Warning,
}

/// Maps grid coordinates to screen coordinates and draws with one colour.
struct Pen<'a, 'b> {
    p: &'a mut Painter<'b>,
    x: f32,
    y: f32,
    k: f32,
    c: Col,
}

impl Pen<'_, '_> {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (self.x + (x - 8.0) * self.k, self.y + (y - 8.0) * self.k)
    }

    fn width(&self) -> f32 {
        1.35 * self.k
    }

    fn path(&self, pts: &[(f32, f32)], close: bool) -> Option<Path> {
        let mut pb = PathBuilder::new();
        for (i, &(x, y)) in pts.iter().enumerate() {
            let (px, py) = self.at(x, y);
            if i == 0 {
                pb.move_to(px, py);
            } else {
                pb.line_to(px, py);
            }
        }
        if close {
            pb.close();
        }
        pb.finish()
    }

    fn stroke(&mut self, pts: &[(f32, f32)], close: bool) {
        if let Some(path) = self.path(pts, close) {
            let w = self.width();
            self.p.stroke_path(&path, w, self.c);
        }
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32)) {
        self.stroke(&[a, b], false);
    }

    fn fill(&mut self, pts: &[(f32, f32)]) {
        if let Some(path) = self.path(pts, true) {
            self.p.fill_path(&path, self.c);
        }
    }

    fn dot(&mut self, x: f32, y: f32, r: f32) {
        let (px, py) = self.at(x, y);
        self.p.circle(px, py, r * self.k, self.c);
    }

    fn ring(&mut self, x: f32, y: f32, r: f32) {
        let (px, py) = self.at(x, y);
        let w = self.width();
        self.p.circle_stroke(px, py, r * self.k, w, self.c);
    }

    fn frame(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        let (px, py) = self.at(x, y);
        let r = R::new(px, py, w * self.k, h * self.k);
        if let Some(path) = rrect_path(r, radius * self.k) {
            let sw = self.width();
            self.p.stroke_path(&path, sw, self.c);
        }
    }

    #[allow(dead_code)]
    fn curve(&mut self, pts: [(f32, f32); 4], width: f32) {
        let [a, b, c, d] = pts.map(|(x, y)| self.at(x, y));
        let mut pb = PathBuilder::new();
        pb.move_to(a.0, a.1);
        pb.cubic_to(b.0, b.1, c.0, c.1, d.0, d.1);
        if let Some(path) = pb.finish() {
            self.p.stroke_path(&path, width * self.k, self.c);
        }
    }
}

/// Points along an arc, angles in radians.
fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<(f32, f32)> {
    const STEPS: usize = 28;
    (0..=STEPS)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / STEPS as f32;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

pub fn draw(p: &mut Painter, icon: Icon, cx: f32, cy: f32, size: f32, c: Col) {
    let mut pen = Pen { p, x: cx, y: cy, k: size / 16.0, c };
    match icon {
        Icon::Mark => {
            pen.frame(2.2, 2.2, 11.6, 11.6, 3.0);
            pen.line((6.2, 10.6), (9.8, 10.6));
        }
        Icon::Pointer => pen.fill(&[
            (4.0, 2.0),
            (12.6, 9.4),
            (8.6, 9.8),
            (10.8, 14.0),
            (9.0, 14.8),
            (6.8, 10.6),
            (4.0, 13.2),
        ]),
        Icon::Scroll => {
            pen.frame(4.6, 1.8, 6.8, 12.4, 3.4);
            pen.line((8.0, 4.6), (8.0, 7.0));
            pen.stroke(&[(5.6, 10.2), (8.0, 12.4), (10.4, 10.2)], false);
        }
        Icon::Windows => {
            pen.frame(1.6, 2.6, 8.4, 6.6, 1.4);
            pen.frame(6.0, 6.8, 8.4, 6.6, 1.4);
        }
        Icon::Grid => {
            pen.frame(2.0, 2.0, 12.0, 12.0, 1.8);
            pen.line((6.0, 2.4), (6.0, 13.6));
            pen.line((10.0, 2.4), (10.0, 13.6));
            pen.line((2.4, 6.0), (13.6, 6.0));
            pen.line((2.4, 10.0), (13.6, 10.0));
        }
        Icon::Keyboard => {
            pen.frame(1.4, 3.8, 13.2, 8.6, 1.6);
            for x in [4.2, 6.8, 9.4, 12.0] {
                pen.dot(x, 6.8, 0.75);
            }
            pen.line((5.2, 9.6), (10.8, 9.6));
        }
        Icon::Apps => {
            for (x, y) in [(2.2, 2.2), (9.0, 2.2), (2.2, 9.0), (9.0, 9.0)] {
                pen.frame(x, y, 4.8, 4.8, 1.3);
            }
        }
        Icon::Chart => {
            pen.line((2.0, 13.8), (14.0, 13.8));
            pen.fill(&[(3.2, 13.2), (3.2, 9.0), (5.6, 9.0), (5.6, 13.2)]);
            pen.fill(&[(6.8, 13.2), (6.8, 4.0), (9.2, 4.0), (9.2, 13.2)]);
            pen.fill(&[(10.4, 13.2), (10.4, 7.0), (12.8, 7.0), (12.8, 13.2)]);
        }
        Icon::Sliders => {
            pen.line((2.0, 4.8), (14.0, 4.8));
            pen.line((2.0, 11.2), (14.0, 11.2));
            pen.dot(5.6, 4.8, 1.9);
            pen.dot(10.6, 11.2, 1.9);
        }
        Icon::Info => {
            pen.ring(8.0, 8.0, 5.9);
            pen.line((8.0, 7.4), (8.0, 11.0));
            pen.dot(8.0, 5.0, 0.95);
        }
        Icon::Check => pen.stroke(&[(3.4, 8.6), (6.6, 11.6), (12.6, 4.6)], false),
        Icon::Close => {
            pen.line((4.4, 4.4), (11.6, 11.6));
            pen.line((11.6, 4.4), (4.4, 11.6));
        }
        Icon::Chevron => pen.stroke(&[(6.0, 3.4), (10.6, 8.0), (6.0, 12.6)], false),
        Icon::Power => {
            pen.stroke(&arc(8.0, 8.6, 5.4, -50f32.to_radians(), 230f32.to_radians()), false);
            pen.line((8.0, 1.8), (8.0, 7.6));
        }
        Icon::Pause => {
            pen.fill(&[(4.2, 3.0), (6.8, 3.0), (6.8, 13.0), (4.2, 13.0)]);
            pen.fill(&[(9.2, 3.0), (11.8, 3.0), (11.8, 13.0), (9.2, 13.0)]);
        }
        Icon::Warning => {
            pen.stroke(&[(8.0, 2.0), (14.4, 13.4), (1.6, 13.4)], true);
            pen.line((8.0, 6.4), (8.0, 9.6));
            pen.dot(8.0, 11.6, 0.9);
        }
    }
}
