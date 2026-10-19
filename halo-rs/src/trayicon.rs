//! The tray icon, drawn in software to match the current battery state.
//!
//! One icon for the whole app: a battery glyph whose fill is the level of the
//! most critical online device. All pixels are fully opaque or fully
//! transparent, so straight and premultiplied alpha are the same thing here.

const SIZE: usize = 64;

const OUTLINE: [u8; 4] = [89, 89, 89, 255];
const GLOW: [u8; 4] = [255, 255, 255, 255];
const GRAY: [u8; 4] = [150, 150, 150, 255];
const RED: [u8; 4] = [196, 43, 28, 255];
const AMBER: [u8; 4] = [157, 93, 0, 255];
const GREEN: [u8; 4] = [15, 123, 15, 255];

/// RGBA bytes of a 64x64 tray icon for the given state. `None` draws a full
/// gray battery (no device to speak of).
pub fn render(level: Option<u8>, charging: bool) -> Vec<u8> {
    let mut px = vec![0u8; SIZE * SIZE * 4];

    let mut set = |x: i32, y: i32, c: [u8; 4]| {
        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
            let at = (y as usize * SIZE + x as usize) * 4;
            px[at..at + 4].copy_from_slice(&c);
        }
    };

    // (x0, y0, x1, y1, radius) of the battery body
    let body = (2, 14, 49, 50, 8);
    // A 2px white halo behind a dark outline reads on both light and dark
    // taskbars.
    stroke_round(&mut set, body.0 - 2, body.1 - 2, body.2 + 2, body.3 + 2, body.4 + 2, 2, GLOW);
    stroke_round(&mut set, body.0, body.1, body.2, body.3, body.4, 4, OUTLINE);
    // the cap
    stroke_round(&mut set, 54, 26, 61, 38, 3, 2, GLOW);
    fill_round(&mut set, 54, 26, 61, 38, 3, OUTLINE);

    let color = match level {
        None => GRAY,
        Some(_) if charging => GREEN,
        Some(l) if l <= 20 => RED,
        Some(l) if l <= 45 => AMBER,
        Some(_) => GREEN,
    };
    // inner fill, left to right
    let (ix0, iy0, ix1, iy1) = (7, 18, 44, 46);
    let width = match level {
        None => ix1 - ix0,
        Some(l) => (((ix1 - ix0) as u32 * l.min(100) as u32) / 100).max(if l > 0 { 3 } else { 0 })
            as i32,
    };
    if width > 0 {
        fill_rect(&mut set, ix0, iy0, ix0 + width - 1, iy1, color);
    }

    px
}

/// Same picture as an image the tray can take.
pub fn draw(level: Option<u8>, charging: bool) -> slint::Image {
    let rgba = render(level, charging);
    let buffer =
        SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, SIZE as u32, SIZE as u32);
    slint::Image::from_rgba8(buffer)
}

use slint::SharedPixelBuffer;

fn inside_round(x: i32, y: i32, x0: i32, y0: i32, x1: i32, y1: i32, r: i32) -> bool {
    if !(x0..=x1).contains(&x) || !(y0..=y1).contains(&y) {
        return false;
    }
    let (cx, cy) = match (x < x0 + r, x > x1 - r, y < y0 + r, y > y1 - r) {
        (true, _, true, _) => (x0 + r, y0 + r),
        (true, _, _, true) => (x0 + r, y1 - r),
        (_, true, true, _) => (x1 - r, y0 + r),
        (_, true, _, true) => (x1 - r, y1 - r),
        _ => return true,
    };
    let (dx, dy) = (x - cx, y - cy);
    dx * dx + dy * dy <= r * r
}

fn fill_round(set: &mut impl FnMut(i32, i32, [u8; 4]), x0: i32, y0: i32, x1: i32, y1: i32, r: i32, c: [u8; 4]) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            if inside_round(x, y, x0, y0, x1, y1, r) {
                set(x, y, c);
            }
        }
    }
}

fn fill_rect(set: &mut impl FnMut(i32, i32, [u8; 4]), x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            set(x, y, c);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round(
    set: &mut impl FnMut(i32, i32, [u8; 4]),
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    r: i32,
    width: i32,
    c: [u8; 4],
) {
    for y in y0 - width..=y1 + width {
        for x in x0 - width..=x1 + width {
            let outer = inside_round(x, y, x0 - width, y0 - width, x1 + width, y1 + width, r + width);
            let inner = inside_round(x, y, x0, y0, x1, y1, r);
            if outer && !inner {
                set(x, y, c);
            }
        }
    }
}

/// Dump a few states as raw RGBA files, for turning into PNGs by hand.
#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn buffers_are_opaque_or_transparent() {
        for px in render(Some(70), false).chunks_exact(4) {
            assert!(px[3] == 0 || px[3] == 255);
        }
    }
}
