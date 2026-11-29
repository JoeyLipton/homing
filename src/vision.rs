//! Finding clickable-looking things in a picture of a window, for apps that
//! don't tell the accessibility system what's in them (terminals, games,
//! some custom-drawn apps).
//!
//! There's no machine learning here, just classic image processing that
//! runs in a few milliseconds:
//!
//! 1. Mark pixels where brightness changes sharply (edges of text, icons
//!    and buttons).
//! 2. Smear those marks sideways a little, so the letters of a word, or
//!    the parts of an icon, join up into one blob.
//! 3. Each blob that's a sensible size for something you'd click becomes a
//!    target.

use crate::a11y::Rect;

/// A greyscale picture.
pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Gray {
    /// From 32-bit pixels in X's byte order (BGRx on little-endian).
    pub fn from_bgrx(w: usize, h: usize, data: &[u8], lsb_first: bool) -> Gray {
        let mut px = Vec::with_capacity(w * h);
        for p in data.as_chunks::<4>().0.iter().take(w * h) {
            let (b, g, r) = if lsb_first { (p[0], p[1], p[2]) } else { (p[3], p[2], p[1]) };
            px.push(((r as u32 * 77 + g as u32 * 150 + b as u32 * 29) >> 8) as u8);
        }
        px.resize(w * h, 0);
        Gray { w, h, px }
    }
}

pub struct Params {
    /// Device pixels per logical pixel.
    pub scale: f32,
}

/// Targets found in `img`, in image coordinates.
pub fn detect(img: &Gray, p: &Params) -> Vec<Rect> {
    let (w, h) = (img.w, img.h);
    if w < 8 || h < 8 {
        return Vec::new();
    }
    let mut edges = edge_map(img);
    // Long straight edges are the borders of bars and panels (a status line,
    // a toolbar), not things to click. Left in, they'd join up with the
    // words inside them into one huge blob.
    let long = (40.0 * p.scale).round() as usize;
    drop_long_runs(&mut edges, w, h, long);
    // Letters in a word are a few pixels apart; words further. Join the
    // first, not the second.
    let gap_x = (5.0 * p.scale).round() as usize;
    let gap_y = (2.0 * p.scale).round() as usize;
    let joined = close_rows(&edges, w, h, gap_x);
    let joined = close_cols(&joined, w, h, gap_y);
    let boxes = components(&joined, w, h);

    let min = (7.0 * p.scale) as i32;
    let max_h = (90.0 * p.scale) as i32;
    let max_w = (w as i32 * 2 / 3).max(min);
    let mut out: Vec<Rect> = boxes
        .into_iter()
        .filter(|b| b.w >= min.min(b.h * 2) && b.h >= min)
        .filter(|b| b.w >= 3 && b.h >= 3)
        .filter(|b| b.h <= max_h && b.w <= max_w)
        // Long thin things are rules and borders.
        .filter(|b| b.w <= b.h * 40)
        .collect();
    // Tall blobs whose edges are nearly all upright are the sides of
    // buttons standing next to each other, not something to click: text and
    // icons always have some flat strokes too.
    out.retain(|b| !(b.h * 2 > b.w * 3 && mostly_upright(img, &edges, b)));
    out = merge_overlapping(out);
    // Pad a little, like a real button around its text.
    let pad = (2.0 * p.scale) as i32;
    out.iter_mut().for_each(|b| *b = Rect::new(b.x - pad, b.y - pad, b.w + 2 * pad, b.h + 2 * pad));
    out.retain(|b| b.x >= -pad && b.y >= -pad);
    out.truncate(600);
    out
}

/// 1 where the brightness changes sharply.
fn edge_map(img: &Gray) -> Vec<u8> {
    let (w, h) = (img.w, img.h);
    let px = &img.px;
    let mut out = vec![0u8; w * h];
    const T: i32 = 28;
    for y in 1..h - 1 {
        let row = y * w;
        for x in 1..w - 1 {
            let i = row + x;
            let dx = (px[i + 1] as i32 - px[i - 1] as i32).abs();
            let dy = (px[i + w] as i32 - px[i - w] as i32).abs();
            if dx + dy > T {
                out[i] = 1;
            }
        }
    }
    out
}

/// Clears horizontal and vertical runs of ones longer than `max`.
fn drop_long_runs(m: &mut [u8], w: usize, h: usize, max: usize) {
    let orig = m.to_vec();
    for y in 0..h {
        let mut x = 0;
        while x < w {
            if orig[y * w + x] == 0 {
                x += 1;
                continue;
            }
            let start = x;
            while x < w && orig[y * w + x] == 1 {
                x += 1;
            }
            if x - start > max {
                m[y * w + start..y * w + x].fill(0);
            }
        }
    }
    for x in 0..w {
        let mut y = 0;
        while y < h {
            if orig[y * w + x] == 0 {
                y += 1;
                continue;
            }
            let start = y;
            while y < h && orig[y * w + x] == 1 {
                y += 1;
            }
            if y - start > max {
                for yy in start..y {
                    m[yy * w + x] = 0;
                }
            }
        }
    }
}

/// Fills runs of up to `gap` zeros between ones in each row.
fn close_rows(m: &[u8], w: usize, h: usize, gap: usize) -> Vec<u8> {
    let mut out = m.to_vec();
    for y in 0..h {
        let row = &mut out[y * w..(y + 1) * w];
        let mut last: Option<usize> = None;
        for x in 0..w {
            if m[y * w + x] == 1 {
                if let Some(l) = last
                    && x - l > 1
                    && x - l <= gap + 1
                {
                    row[l + 1..x].fill(1);
                }
                last = Some(x);
            }
        }
    }
    out
}

/// Same, down each column.
fn close_cols(m: &[u8], w: usize, h: usize, gap: usize) -> Vec<u8> {
    let mut out = m.to_vec();
    for x in 0..w {
        let mut last: Option<usize> = None;
        for y in 0..h {
            if m[y * w + x] == 1 {
                if let Some(l) = last
                    && y - l > 1
                    && y - l <= gap + 1
                {
                    for yy in l + 1..y {
                        out[yy * w + x] = 1;
                    }
                }
                last = Some(y);
            }
        }
    }
    out
}

/// Bounding boxes of 4-connected blobs of ones.
fn components(m: &[u8], w: usize, h: usize) -> Vec<Rect> {
    let mut label = vec![u32::MAX; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if m[start] == 0 || label[start] != u32::MAX {
            continue;
        }
        let id = out.len() as u32;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let mut count = 0usize;
        stack.push(start);
        label[start] = id;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            count += 1;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            let mut visit = |j: usize| {
                if m[j] == 1 && label[j] == u32::MAX {
                    label[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        let r = Rect::new(x0 as i32, y0 as i32, (x1 - x0 + 1) as i32, (y1 - y0 + 1) as i32);
        // A few stray pixels are noise, not something to click. A tall blob
        // that's empty down the middle is two upright strokes, like the
        // edges of two buttons side by side, not a thing of its own.
        if count >= 8 && !(r.h * 2 > r.w * 3 && hollow_middle(&label, id, w, x0, x1, y0, y1)) {
            out.push(r);
        }
    }
    out
}

/// Whether nearly every edge pixel inside `r` (of those left after long
/// lines were cleared) is part of an upright line: brightness changing
/// from left to right rather than top to bottom.
fn mostly_upright(img: &Gray, edges: &[u8], r: &Rect) -> bool {
    let (w, h) = (img.w as i32, img.h as i32);
    let (mut across, mut down) = (0u32, 0u32);
    for y in r.y.max(1)..r.bottom().min(h - 1) {
        for x in r.x.max(1)..r.right().min(w - 1) {
            let i = (y * w + x) as usize;
            if edges[i] == 0 {
                continue;
            }
            let px = &img.px;
            let dx = (px[i + 1] as i32 - px[i - 1] as i32).abs();
            let dy = (px[i + img.w] as i32 - px[i - img.w] as i32).abs();
            if dx > dy {
                across += 1;
            } else {
                down += 1;
            }
        }
    }
    across > 0 && down * 5 < across
}

/// Whether the middle third of a blob's columns holds less than a fifth
/// of the pixels it could.
fn hollow_middle(
    label: &[u32],
    id: u32,
    w: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> bool {
    let width = x1 - x0 + 1;
    if width < 6 {
        return false;
    }
    let (m0, m1) = (x0 + width / 3, x1 - width / 3);
    let mut hits = 0;
    for y in y0..=y1 {
        for x in m0..=m1 {
            if label[y * w + x] == id {
                hits += 1;
            }
        }
    }
    hits * 5 < (m1 - m0 + 1) * (y1 - y0 + 1)
}

/// Joins boxes that overlap, so a button's border and its text become one.
fn merge_overlapping(mut boxes: Vec<Rect>) -> Vec<Rect> {
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < boxes.len() {
            let mut j = i + 1;
            while j < boxes.len() {
                if boxes[i].intersect(&boxes[j]).is_some() {
                    let (a, b) = (boxes[i], boxes.swap_remove(j));
                    let x = a.x.min(b.x);
                    let y = a.y.min(b.y);
                    boxes[i] = Rect::new(
                        x,
                        y,
                        a.right().max(b.right()) - x,
                        a.bottom().max(b.bottom()) - y,
                    );
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: usize, h: usize) -> Gray {
        Gray { w, h, px: vec![240; w * h] }
    }

    fn fill(img: &mut Gray, x: usize, y: usize, w: usize, h: usize, v: u8) {
        for yy in y..y + h {
            for xx in x..x + w {
                img.px[yy * img.w + xx] = v;
            }
        }
    }

    /// Draws something word-like: a few letter-sized blocks with small gaps.
    fn word(img: &mut Gray, x: usize, y: usize, letters: usize) {
        for i in 0..letters {
            fill(img, x + i * 9, y, 6, 12, 20);
        }
    }

    #[test]
    fn finds_words_and_icons() {
        let mut img = canvas(400, 200);
        word(&mut img, 20, 20, 5); // "Hello"
        word(&mut img, 120, 20, 4); // "File", a word gap away
        fill(&mut img, 300, 100, 24, 24, 60); // an icon
        let found = detect(&img, &Params { scale: 1.0 });
        assert_eq!(found.len(), 3, "{found:?}");
        // The first word is one box, not five letters.
        assert!(found.iter().any(|b| b.x <= 20 && b.right() >= 20 + 4 * 9 + 6 && b.right() < 120));
    }

    #[test]
    fn ignores_rules_and_huge_panels() {
        let mut img = canvas(400, 300);
        fill(&mut img, 0, 150, 400, 2, 0); // a horizontal rule
        fill(&mut img, 10, 10, 380, 130, 90); // a big panel
        let found = detect(&img, &Params { scale: 1.0 });
        assert!(found.iter().all(|b| b.h < 100 && b.w < 300), "{found:?}");
    }

    #[test]
    fn finds_words_inside_a_coloured_bar() {
        // A tmux-style status line: a band across the whole picture with two
        // words in it, close to its top and bottom edges.
        let mut img = canvas(600, 120);
        fill(&mut img, 0, 90, 600, 18, 70);
        for (x, letters) in [(10, 4), (480, 6)] {
            for i in 0..letters {
                fill(&mut img, x + i * 9, 93, 6, 12, 230);
            }
        }
        let found = detect(&img, &Params { scale: 1.0 });
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|b| b.w < 100), "{found:?}");
    }

    #[test]
    fn the_edges_of_neighbouring_buttons_are_not_a_target() {
        // Two buttons' facing edges, a few pixels apart, joined at the ends.
        let mut img = canvas(200, 100);
        fill(&mut img, 80, 20, 2, 40, 120);
        fill(&mut img, 92, 20, 2, 40, 120);
        fill(&mut img, 80, 20, 14, 2, 120);
        // And a real word next to them.
        for i in 0..4 {
            fill(&mut img, 120 + i * 9, 34, 6, 12, 20);
        }
        let found = detect(&img, &Params { scale: 1.0 });
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].x >= 110, "{found:?}");
    }

    #[test]
    fn the_sides_of_buttons_next_to_each_other_are_not_a_target() {
        // Two button edges with shading between them: upright lines only.
        let mut img = canvas(200, 100);
        fill(&mut img, 80, 20, 3, 40, 120);
        fill(&mut img, 83, 20, 6, 40, 200);
        fill(&mut img, 89, 20, 3, 40, 120);
        let found = detect(&img, &Params { scale: 1.0 });
        assert!(found.is_empty(), "{found:?}");
        // A tall icon with flat strokes stays.
        let mut img = canvas(200, 100);
        for y in [20, 30, 40, 50] {
            fill(&mut img, 80, y, 12, 4, 30);
        }
        fill(&mut img, 80, 20, 3, 34, 30);
        assert_eq!(detect(&img, &Params { scale: 1.0 }).len(), 1);
    }

    #[test]
    fn flat_pictures_have_nothing() {
        assert!(detect(&canvas(300, 300), &Params { scale: 1.0 }).is_empty());
        assert!(detect(&canvas(4, 4), &Params { scale: 1.0 }).is_empty());
    }

    #[test]
    fn grey_from_x_pixels() {
        let g = Gray::from_bgrx(2, 1, &[255, 255, 255, 0, 0, 0, 0, 0], true);
        assert_eq!(g.px, [255, 0]);
    }
}
