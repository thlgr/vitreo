use crate::Rect;

/// How far past its shape a shadow or a blur of this size reaches; none at all without one.
#[inline]
pub fn blur_support(blur: i32) -> i32 {
    if blur <= 0 { return 0; }
    ((blur as f32 * 0.56).round() as i32).max(1) * 3
}

/// The shape a box's shadow is blurred from, and its radius: the box moved and grown by the
/// spread, or for an inset one the hole left inside, which may be empty.
#[inline]
pub fn shadow_shape(rect: Rect, radius: i32, offset: [i32; 2], spread: i32, inset: bool) -> (Rect, i32) {
    let grow = if inset { -spread } else { spread };
    let shape = Rect { x: rect.x + offset[0], y: rect.y + offset[1], ..rect }.inflate(grow);
    let shape = Rect { w: shape.w.max(0), h: shape.h.max(0), ..shape };
    // A square corner stays square however far the shadow spreads.
    let radius = if radius > 0 { (radius + grow).max(0).min(shape.w / 2).min(shape.h / 2) } else { 0 };
    (shape, radius)
}

/// How a backdrop is blurred: on a copy a quarter or half as wide and high, or on one of its own size.
#[derive(Debug, PartialEq)]
pub enum BlurPath {
    Quarter([i32; 3]),
    Half(&'static [i32]),
    Full(i32),
}

/// The blur on the smallest copy that still looks right, and the part of `bounds` it reads to show `visible`.
pub fn choose_blur(bounds: Rect, visible: Rect, blur: i32) -> (BlurPath, Rect) {
    if blur >= 12 && bounds.w >= 8 && bounds.h >= 8 {
        let radii = scaled_blur_radii(blur);
        let support = (radii.iter().sum::<i32>() + 1) * 4 + 4;
        let roi = bounds.intersect(visible.inflate(support));
        if roi.w >= 8 && roi.h >= 8 {
            return (BlurPath::Quarter(radii), roi);
        }
    }
    let radius = (blur as f32 * 0.56).round().max(1.0) as i32;
    if let Some(boxes) = halved_blur_boxes(radius) {
        let roi = halved_roi(bounds, visible, 2 * boxes.iter().sum::<i32>() + 2);
        return (BlurPath::Half(boxes), roi);
    }
    (BlurPath::Full(radius), bounds.intersect(visible.inflate(radius * 3)))
}

/// Half-res box radii matching the variance of 3 full-res passes of `radius` (accounting for 2x scale variance).
fn halved_blur_boxes(radius: i32) -> Option<&'static [i32]> {
    Some(match radius {
        2 => &[1, 1],
        3 => &[1, 2],
        4 => &[1, 2, 2],
        5 => &[2, 2, 3],
        6 => &[2, 3, 3],
        _ => return None,
    })
}

fn halved_roi(bounds: Rect, visible: Rect, support: i32) -> Rect {
    let span = |origin: i32, size: i32, from: i32, to: i32| {
        let start = (from - support - origin).max(0) / 2 * 2;
        let end = ((to + support - origin + 1) / 2 * 2).min(size);
        (origin + start, end - start)
    };
    let (x, w) = span(bounds.x, bounds.w, visible.x, visible.x + visible.w);
    let (y, h) = span(bounds.y, bounds.h, visible.y, visible.y + visible.h);
    Rect { x, y, w, h }
}

/// Convolves `radii` into a single 1D kernel packed as (center, up to 6 linear-sampled [offset, weight] pairs).
pub fn joined_boxes(radii: &[i32]) -> Option<(f32, [[f32; 2]; 6])> {
    let reach = radii.iter().map(|&radius| radius.max(1) as usize).sum::<usize>();
    if radii.len() < 2 || reach > 12 {
        return None;
    }
    let mut kernel = vec![1.0f64];
    for &radius in radii {
        let width = 2 * radius.max(1) as usize + 1;
        let mut wider = vec![0.0; kernel.len() + width - 1];
        for (i, weight) in kernel.iter().enumerate() {
            for sum in &mut wider[i..i + width] {
                *sum += weight / width as f64;
            }
        }
        kernel = wider;
    }
    let mut pairs = [[0.0; 2]; 6];
    for (i, (pair, texels)) in pairs.iter_mut().zip(kernel[reach + 1..].chunks(2)).enumerate() {
        let weight: f64 = texels.iter().sum();
        let further = texels.get(1).map_or(0.0, |second| second / weight);
        *pair = [((2 * i + 1) as f64 + further) as f32, weight as f32];
    }
    Some((kernel[reach] as f32, pairs))
}

fn scaled_blur_radii(blur: i32) -> [i32; 3] {
    let radius = ((blur as f32 * 0.56).round() as i32).max(1);
    let variance = (radius * (radius + 1)) as f32 / 16.0;
    let low = ((1.0 + 4.0 * variance).sqrt() * 0.5 - 0.5).floor() as i32;
    let high_count =
        ((3.0 * (variance - (low * (low + 1)) as f32)) / (2 * low + 2) as f32).round() as i32;
    [
        low + i32::from(high_count >= 2),
        low + i32::from(high_count >= 1),
        low + i32::from(high_count >= 3),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_boxes_weigh_what_the_boxes_do() {
        let (middle, pairs) = joined_boxes(&[1, 1]).unwrap();
        assert!((middle - 3.0 / 9.0).abs() < 1e-6);
        assert!((pairs[0][0] - (1.0 + 1.0 / 3.0)).abs() < 1e-6 && (pairs[0][1] - 3.0 / 9.0).abs() < 1e-6);
        assert_eq!(pairs[1], [0.0; 2]);
        for radii in [&[2, 2, 3][..], &[4, 4, 4], &[3, 2]] {
            let (middle, pairs) = joined_boxes(radii).unwrap();
            assert!((middle + 2.0 * pairs.iter().map(|pair| pair[1]).sum::<f32>() - 1.0).abs() < 1e-5);
        }
        assert!(joined_boxes(&[5, 4, 4]).is_none() && joined_boxes(&[3]).is_none());
    }

    #[test]
    fn a_halved_blur_reads_whole_cells_counted_from_its_own_corner() {
        let bounds = Rect { x: 3, y: 0, w: 101, h: 60 };
        let all = halved_roi(bounds, bounds, 6);
        assert_eq!((all.x, all.y, all.w, all.h), (3, 0, 101, 60), "all of it, the odd last cell cut");
        let part = halved_roi(bounds, Rect { x: 40, y: 21, w: 9, h: 5 }, 6);
        assert_eq!((part.x, part.y, part.w, part.h), (33, 14, 22, 18));
        assert!((part.x - bounds.x) % 2 == 0 && part.w % 2 == 0, "cells line up with the whole blur's");
        let edge = halved_roi(bounds, Rect { x: 100, y: 50, w: 4, h: 10 }, 6);
        assert_eq!((edge.x + edge.w, edge.y + edge.h), (104, 60), "cut to the box");
    }

    #[test]
    fn a_halved_blur_spreads_as_the_full_one_does() {
        for radius in 2..=6 {
            let boxes = halved_blur_boxes(radius).unwrap();
            let halved: f32 = boxes.iter().map(|k| (k * (k + 1)) as f32 / 3.0).sum();
            let (full, got) = ((radius * (radius + 1)) as f32, 1.0 + 4.0 * halved);
            assert!((got / full).sqrt() > 0.97 && (got / full).sqrt() < 1.06, "radius {radius}: {got} for {full}");
        }
        assert!(halved_blur_boxes(1).is_none() && halved_blur_boxes(7).is_none());
    }

    #[test]
    fn a_backdrop_takes_the_smallest_copy_its_blur_allows() {
        let bounds = Rect { x: 0, y: 0, w: 200, h: 100 };
        let path = |bounds, blur| choose_blur(bounds, bounds, blur).0;
        assert_eq!(path(bounds, 1), BlurPath::Full(1));
        assert!(matches!(path(bounds, 4), BlurPath::Half(_)));
        assert!(matches!(path(bounds, 11), BlurPath::Half(_)));
        assert!(matches!(path(bounds, 12), BlurPath::Quarter(_)));
        let thin = Rect { h: 7, ..bounds };
        assert_eq!(path(thin, 40), BlurPath::Full(22));
    }

    #[test]
    fn a_blur_reads_as_far_past_what_shows_as_it_reaches() {
        let bounds = Rect { x: 0, y: 0, w: 200, h: 100 };
        let (_, roi) = choose_blur(bounds, Rect { x: 50, y: 0, w: 10, h: 10 }, 1);
        assert_eq!((roi.x, roi.y, roi.w, roi.h), (47, 0, 16, 13));
    }
}
