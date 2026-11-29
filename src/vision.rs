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
//!
//! Then two checks for things that only look clickable:
//!
//! - Pictures (photos, thumbnails, a wallpaper) are grainy or smoothly
//!   shaded in every direction, while text, icons and buttons are flat
//!   colour with sharp edges. Shapes inside a picture aren't labelled; a
//!   picture the size of a thumbnail gets one label of its own, and one
//!   that fills most of the window is just a background.
//! - Shapes far fainter than the clearest ones in the window are something
//!   showing through or a texture, not a thing to click.

use crate::a11y::Rect;

/// A greyscale picture, with its colours when they're known.
pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    /// Red, green and blue for each pixel; empty if unknown.
    pub rgb: Vec<[u8; 3]>,
}

impl Gray {
    /// From 32-bit pixels in X's byte order (BGRx on little-endian).
    pub fn from_bgrx(w: usize, h: usize, data: &[u8], lsb_first: bool) -> Gray {
        let mut px = Vec::with_capacity(w * h);
        let mut rgb = Vec::with_capacity(w * h);
        for p in data.as_chunks::<4>().0.iter().take(w * h) {
            let (b, g, r) = if lsb_first { (p[0], p[1], p[2]) } else { (p[3], p[2], p[1]) };
            px.push(((r as u32 * 77 + g as u32 * 150 + b as u32 * 29) >> 8) as u8);
            rgb.push([r, g, b]);
        }
        px.resize(w * h, 0);
        rgb.resize(w * h, [0; 3]);
        Gray { w, h, px, rgb }
    }

    /// How different two pixels are: their biggest difference in any
    /// colour, or in brightness when the colours aren't known.
    fn differ(&self, a: usize, b: usize) -> i32 {
        if self.rgb.len() == self.px.len() {
            let (p, q) = (self.rgb[a], self.rgb[b]);
            (0..3).map(|c| (p[c] as i32 - q[c] as i32).abs()).max().unwrap_or(0)
        } else {
            (self.px[a] as i32 - self.px[b] as i32).abs()
        }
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
    let boxes = split_lines(img, &edges, components(&joined, w, h));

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
    // A thumbnail-sized picture is one thing to click; a picture filling
    // much of the window is a background (a wallpaper behind a terminal's
    // text, or the one picture an image viewer shows).
    let whole = (w * h) as i64;
    let (pics, backgrounds): (Vec<Rect>, Vec<Rect>) =
        pictures(img, p.scale).into_iter().partition(|r| r.area() * 100 <= whole * 35);
    out.retain(|b| !pics.iter().any(|r| r.contains_point(b.cx(), b.cy())));
    drop_faint(img, &mut out, &backgrounds);
    // Pad a little, like a real button around its text.
    let pad = (2.0 * p.scale) as i32;
    out.iter_mut().for_each(|b| *b = Rect::new(b.x - pad, b.y - pad, b.w + 2 * pad, b.h + 2 * pad));
    out.retain(|b| b.x >= -pad && b.y >= -pad);
    out.extend(pics);
    out.truncate(600);
    out
}

/// Cuts shapes that are two or more lines of text run together (lines in a
/// terminal can sit so close that joining up a word's letters joins the
/// lines too) at the empty rows between the lines. Only shapes nearly two
/// lines tall or more, measured against the usual height of what's found.
fn split_lines(img: &Gray, edges: &[u8], boxes: Vec<Rect>) -> Vec<Rect> {
    let w = img.w;
    let mut heights: Vec<i32> = boxes.iter().map(|b| b.h).collect();
    if heights.len() < 4 {
        return boxes;
    }
    heights.sort_unstable();
    let line = heights[heights.len() / 2].max(4);
    let mut out = Vec::with_capacity(boxes.len());
    for b in boxes {
        if b.h * 10 < line * 18 {
            out.push(b);
            continue;
        }
        // The background: the most common shade around the shape's outline
        // (its box reaches a pixel past the ink). A row between lines is
        // (nearly) all background.
        let mut hist = [0u32; 256];
        let mut tally = |x: i32, y: i32| hist[img.px[y as usize * w + x as usize] as usize] += 1;
        for x in b.x..b.right() {
            tally(x, b.y);
            tally(x, b.bottom() - 1);
        }
        for y in b.y..b.bottom() {
            tally(b.x, y);
            tally(b.right() - 1, y);
        }
        let bg = (0..256).max_by_key(|&v| hist[v]).unwrap_or(0) as i32;
        let count = |y: i32| {
            let row = y as usize * w;
            (b.x..b.right()).filter(|&x| (img.px[row + x as usize] as i32 - bg).abs() > 30).count()
                as i32
        };
        let empty = (b.w / 12).max(1);
        let piece = line * 6 / 10;
        let mut top = b.y;
        let mut cuts = Vec::new();
        for y in b.y..b.bottom() {
            if y - top >= piece && b.bottom() - y >= piece && count(y) <= empty {
                cuts.push(y);
                top = y + 1;
            }
        }
        if cuts.is_empty() {
            out.push(b);
            continue;
        }
        cuts.push(b.bottom());
        let mut from = b.y;
        for to in cuts {
            // Shrink each piece to its own edges.
            let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
            for y in from..to {
                for x in b.x..b.right() {
                    if edges[y as usize * w + x as usize] == 1 {
                        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
                    }
                }
            }
            if x0 <= x1 {
                out.push(Rect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1));
            }
            from = to + 1;
        }
    }
    out
}

/// Areas that look like pictures: in small tiles, neighbouring pixels are
/// rarely the same and often a little different, across and down. Text,
/// icons and buttons are mostly flat colour with sharp steps, and a
/// gradient on a button changes in one direction only.
fn pictures(img: &Gray, scale: f32) -> Vec<Rect> {
    let t = ((16.0 * scale).round() as usize).max(8);
    let (w, h) = (img.w, img.h);
    let (cols, rows) = (w / t, h / t);
    if cols < 2 || rows < 2 {
        return Vec::new();
    }
    let px = &img.px;
    let mut photo = vec![false; cols * rows];
    for ty in 0..rows {
        for tx in 0..cols {
            let (x0, y0) = (tx * t, ty * t);
            // Same, a little different (up to 10 levels): across, then down.
            let (mut same_x, mut near_x, mut same_y, mut near_y) = (0, 0, 0, 0);
            for y in y0..y0 + t {
                for x in x0..x0 + t {
                    let v = px[y * w + x] as i32;
                    if x + 1 < x0 + t {
                        match (px[y * w + x + 1] as i32 - v).abs() {
                            0 => same_x += 1,
                            1..=10 => near_x += 1,
                            _ => {}
                        }
                    }
                    if y + 1 < y0 + t {
                        match (px[(y + 1) * w + x] as i32 - v).abs() {
                            0 => same_y += 1,
                            1..=10 => near_y += 1,
                            _ => {}
                        }
                    }
                }
            }
            let pairs = t * (t - 1);
            photo[ty * cols + tx] = same_x * 2 < pairs
                && same_y * 2 < pairs
                && near_x * 4 >= pairs
                && near_y * 4 >= pairs;
        }
    }
    let min = (24.0 * scale) as i32;
    let mut out = Vec::new();
    for (x0, y0, x1, y1, n) in tile_regions(&photo, cols, rows) {
        let (tw, th) = (x1 - x0 + 1, y1 - y0 + 1);
        // A stray tile or two is texture in an icon, not a picture; and a
        // picture fills most of its box.
        if tw < 2 || th < 2 || n * 2 < tw * th {
            continue;
        }
        // Tiles on a picture's edge are half picture, half not, so grow by
        // a tile and let the splitting trim back to the real edge.
        let (gx0, gy0) = (x0.saturating_sub(1) * t, y0.saturating_sub(1) * t);
        let (gx1, gy1) = (((x1 + 2) * t).min(w), ((y1 + 2) * t).min(h));
        let r = Rect::new(gx0 as i32, gy0 as i32, (gx1 - gx0) as i32, (gy1 - gy0) as i32);
        for part in split_picture(img, r) {
            if part.w >= min && part.h >= min {
                out.push(part);
            }
        }
    }
    out
}

/// Connected groups of `true` tiles: their first and last column and row,
/// and how many tiles they have.
fn tile_regions(m: &[bool], cols: usize, rows: usize) -> Vec<(usize, usize, usize, usize, usize)> {
    let mut seen = vec![false; m.len()];
    let mut out = Vec::new();
    for start in 0..m.len() {
        if !m[start] || seen[start] {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1, mut n) = (usize::MAX, usize::MAX, 0, 0, 0);
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % cols, i / cols);
            n += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            let near = [
                (x > 0).then(|| i - 1),
                (x + 1 < cols).then(|| i + 1),
                (y > 0).then(|| i - cols),
                (y + 1 < rows).then(|| i + cols),
            ];
            for j in near.into_iter().flatten() {
                if m[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        out.push((x0, y0, x1, y1, n));
    }
    out
}

/// Splits an area of pictures into the pictures: they're separated by a
/// gap (a column or row of one flat colour) or by a seam (a column or row
/// where nearly every pixel jumps to a different picture). Trims the
/// flat edges off too.
fn split_picture(img: &Gray, r: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    for part in split_along(img, r, false) {
        out.extend(split_along(img, part, true));
    }
    out
}

/// One pass of `split_picture`: between columns (`rows` false) or rows.
fn split_along(img: &Gray, r: Rect, rows: bool) -> Vec<Rect> {
    let w = img.w;
    let idx = |x: i32, y: i32| y as usize * w + x as usize;
    let (len, across) = if rows { (r.h, r.w) } else { (r.w, r.h) };
    if len <= 0 || across <= 0 {
        return Vec::new();
    }
    // Pixel j of line i (a column, or a row), the next one along the line,
    // and the one beside it on the next line.
    let at = |i: i32, j: i32| if rows { (r.x + j, r.y + i) } else { (r.x + i, r.y + j) };
    let along = |(x, y): (i32, i32)| if rows { (x + 1, y) } else { (x, y + 1) };
    let next = |(x, y): (i32, i32)| if rows { (x, y + 1) } else { (x + 1, y) };
    let inside = |(x, y): (i32, i32)| x < img.w as i32 && y < img.h as i32;
    // For each line: how much of it is one flat colour, and how different
    // the next line is, on average.
    let mut flat = vec![0i32; len as usize];
    let mut step = vec![0i32; len as usize];
    for i in 0..len {
        let (mut f, mut d) = (0, 0);
        for j in 0..across {
            let p = at(i, j);
            let a = along(p);
            if a.0 < r.right() && a.1 < r.bottom() && img.px[idx(a.0, a.1)] == img.px[idx(p.0, p.1)]
            {
                f += 1;
            }
            let n = next(p);
            if inside(n) {
                d += img.differ(idx(n.0, n.1), idx(p.0, p.1));
            }
        }
        flat[i as usize] = f;
        step[i as usize] = d / across;
    }
    let mut sorted = step.clone();
    sorted.sort_unstable();
    let typical = sorted[sorted.len() / 2];
    // A seam between two pictures: the next line is far more different
    // than the picture's usual steps, and all along it, not just where
    // something in the picture has a sharp edge.
    let seam = |i: i32| {
        if step[i as usize] < (typical * 4).max(16) {
            return false;
        }
        let strong = (typical * 2).max(12);
        let mut n = 0;
        for j in 0..across {
            let p = at(i, j);
            let q = next(p);
            if inside(q) && img.differ(idx(q.0, q.1), idx(p.0, p.1)) >= strong {
                n += 1;
            }
        }
        n * 10 >= across * 7
    };
    let is_break = |i: i32| flat[i as usize] * 10 >= across * 9 || seam(i);
    let mut out = Vec::new();
    let mut start: Option<i32> = None;
    for i in 0..=len {
        let brk = i == len || is_break(i);
        match (brk, start) {
            (true, Some(s)) => {
                // A seam's step is to the next line, so this line still
                // belongs to the picture that ends here.
                let end = if i < len { i + 1 } else { i };
                out.push(if rows {
                    Rect::new(r.x, r.y + s, r.w, end - s)
                } else {
                    Rect::new(r.x + s, r.y, end - s, r.h)
                });
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    out
}

/// Drops shapes far fainter than the clearest ones in the window: a
/// wallpaper showing through, a watermark, a texture. Text and buttons
/// stand out. Over a background picture, a shape has to stand out a lot
/// (text over a darkened wallpaper does; the picture's own shapes don't).
fn drop_faint(img: &Gray, boxes: &mut Vec<Rect>, backgrounds: &[Rect]) {
    if boxes.is_empty() {
        return;
    }
    let contrast = |b: &Rect| {
        let (mut lo, mut hi) = (255u8, 0u8);
        for y in b.y.max(0)..b.bottom().min(img.h as i32) {
            for x in b.x.max(0)..b.right().min(img.w as i32) {
                let v = img.px[y as usize * img.w + x as usize];
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        hi.saturating_sub(lo) as i32
    };
    let c: Vec<i32> = boxes.iter().map(contrast).collect();
    let mut sorted = c.clone();
    sorted.sort_unstable();
    let clearest = sorted[(sorted.len() - 1) * 9 / 10];
    // Barely there, or well under a third of the clearest (but anything
    // plainly visible stays).
    let least = (clearest * 3 / 10).clamp(40, 60);
    let over: Vec<bool> = boxes
        .iter()
        .map(|b| backgrounds.iter().any(|r| r.contains_point(b.cx(), b.cy())))
        .collect();
    let stands_out = |i: usize| c[i] * 10 >= clearest * 6;
    // Text over a picture is a few words at least; one bright spot is part
    // of the picture.
    let text_over = (0..boxes.len()).filter(|&i| over[i] && stands_out(i)).count() >= 3;
    let mut i = 0;
    boxes.retain(|_| {
        i += 1;
        let k = i - 1;
        c[k] >= least && (!over[k] || (text_over && stands_out(k)))
    });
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
        Gray { w, h, px: vec![240; w * h], rgb: Vec::new() }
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

    /// A made-up photo: soft shading with grain, so neighbouring pixels are
    /// a little different almost everywhere.
    fn photo(img: &mut Gray, x0: usize, y0: usize, w: usize, h: usize, seed: u32) {
        let mut n = seed.wrapping_mul(2_654_435_761) | 1;
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                n ^= n << 13;
                n ^= n >> 17;
                n ^= n << 5;
                let (fx, fy) = (x as f32, y as f32);
                let base =
                    120.0 + 50.0 * (fx / 23.0 + seed as f32).sin() + 40.0 * (fy / 17.0).cos();
                let grain = (n % 9) as f32 - 4.0;
                img.px[y * img.w + x] = (base + grain).clamp(0.0, 255.0) as u8;
            }
        }
    }

    fn shade_word(img: &mut Gray, x: usize, y: usize, v: u8) {
        for i in 0..4 {
            fill(img, x + i * 9, y, 6, 12, v);
        }
    }

    #[test]
    fn a_thumbnail_gets_one_label_and_nothing_inside_it() {
        let mut img = canvas(400, 300);
        photo(&mut img, 40, 40, 160, 112, 3);
        // Something that looks like a shape inside the photo.
        fill(&mut img, 90, 80, 30, 20, 10);
        shade_word(&mut img, 40, 170, 20);
        shade_word(&mut img, 250, 60, 20);
        let found = detect(&img, &Params { scale: 1.0 });
        let pics: Vec<&Rect> = found.iter().filter(|b| b.w > 100).collect();
        assert_eq!(pics.len(), 1, "{found:?}");
        let p = pics[0];
        assert!((p.x - 40).abs() <= 2 && (p.y - 40).abs() <= 16, "{p:?}");
        assert!((p.w - 160).abs() <= 4 && (p.h - 112).abs() <= 20, "{p:?}");
        // The two words, and nothing else.
        assert_eq!(found.len(), 3, "{found:?}");
    }

    #[test]
    fn pictures_side_by_side_are_told_apart() {
        let mut img = canvas(600, 300);
        // Touching, then a gap of a few pixels.
        photo(&mut img, 32, 32, 160, 112, 1);
        photo(&mut img, 192, 32, 160, 112, 9);
        photo(&mut img, 358, 32, 160, 112, 5);
        let found = detect(&img, &Params { scale: 1.0 });
        let mut xs: Vec<i32> = found.iter().filter(|b| b.w > 100).map(|b| b.x).collect();
        xs.sort();
        assert_eq!(xs.len(), 3, "{found:?}");
        assert!((xs[0] - 32).abs() <= 2 && (xs[1] - 192).abs() <= 2 && (xs[2] - 358).abs() <= 2);
    }

    #[test]
    fn a_picture_filling_the_window_is_a_background() {
        let mut img = canvas(400, 300);
        photo(&mut img, 0, 0, 400, 300, 4);
        fill(&mut img, 100, 100, 40, 20, 250);
        assert!(detect(&img, &Params { scale: 1.0 }).is_empty());
    }

    #[test]
    fn lines_of_text_run_together_are_cut_apart() {
        // Lines of "words" two pixels apart, so the gap closes between them.
        let mut img = canvas(300, 200);
        for (i, y) in [20usize, 34, 48].iter().enumerate() {
            for k in 0..3 {
                shade_word(&mut img, 20 + k * 60, *y, 20);
            }
            // A letter hanging below the first word of the first two lines
            // (like a g), nearly touching the line under it.
            if i < 2 {
                fill(&mut img, 22, y + 12, 3, 1, 20);
            }
        }
        // And a line on its own, like most of a terminal.
        for k in 0..4 {
            shade_word(&mut img, 20 + k * 60, 120, 20);
        }
        let found = detect(&img, &Params { scale: 1.0 });
        assert!(found.iter().all(|b| b.h < 24), "a box spans lines: {found:?}");
        assert_eq!(found.len(), 13, "{found:?}");
    }

    #[test]
    fn text_over_a_background_picture_still_counts() {
        // A terminal with a darkened wallpaper as its background, and
        // bright text on it.
        let mut img = canvas(400, 300);
        photo(&mut img, 0, 0, 400, 300, 2);
        for v in img.px.iter_mut() {
            *v /= 3;
        }
        // A shape in the wallpaper, and three words of text.
        fill(&mut img, 250, 150, 50, 24, 75);
        for y in [20, 40, 60] {
            shade_word(&mut img, 20, y, 250);
        }
        let found = detect(&img, &Params { scale: 1.0 });
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|b| b.x < 100));
    }

    #[test]
    fn faint_shapes_are_background() {
        // Text on a dark terminal, with a wallpaper's shapes showing
        // through faintly.
        let mut img = Gray { w: 400, h: 200, px: vec![20; 400 * 200], rgb: Vec::new() };
        shade_word(&mut img, 20, 20, 220);
        shade_word(&mut img, 20, 50, 220);
        fill(&mut img, 200, 100, 60, 60, 38);
        fill(&mut img, 300, 30, 20, 50, 2);
        let found = detect(&img, &Params { scale: 1.0 });
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|b| b.x < 100));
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
