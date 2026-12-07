//! Outer contour of several monitors (SPEC §5.1 v1.11): one glowing ring
//! along the outline of the union of the animation monitors. Pure logic in
//! physical pixels of the Windows desktop.

/// Monitor rectangle: x, y, width, height (physical pixels).
pub type IRect = (i32, i32, i32, i32);

/// A straight piece of the ring from `a` to `b` (clockwise), with its
/// position on the ring as fractions of the total length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub s0: f32,
    pub s1: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Contour {
    pub edges: Vec<Edge>,
    /// Total length in pixels.
    pub length: f32,
}

type P = (i32, i32);

/// Outline of the union of `rects`, clockwise on screen (y down), starting
/// at the top-left corner. Separate groups of monitors (with a gap) become
/// consecutive loops of the same ring.
pub fn outer_contour(rects: &[IRect]) -> Contour {
    let rects: Vec<IRect> = rects
        .iter()
        .copied()
        .filter(|r| r.2 > 0 && r.3 > 0)
        .collect();
    if rects.is_empty() {
        return Contour::default();
    }
    let mut xs: Vec<i32> = rects.iter().flat_map(|r| [r.0, r.0 + r.2]).collect();
    let mut ys: Vec<i32> = rects.iter().flat_map(|r| [r.1, r.1 + r.3]).collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let covered = |i: isize, j: isize| -> bool {
        if i < 0 || j < 0 || i as usize + 1 >= xs.len() || j as usize + 1 >= ys.len() {
            return false;
        }
        let (i, j) = (i as usize, j as usize);
        // Cell center (doubled to stay in integers).
        let cx = xs[i] + xs[i + 1];
        let cy = ys[j] + ys[j + 1];
        rects
            .iter()
            .any(|r| cx > 2 * r.0 && cx < 2 * (r.0 + r.2) && cy > 2 * r.1 && cy < 2 * (r.1 + r.3))
    };
    // Boundary pieces with the inside on the right (clockwise on screen).
    let mut pieces: Vec<(P, P)> = Vec::new();
    for i in 0..xs.len().saturating_sub(1) {
        for j in 0..ys.len().saturating_sub(1) {
            let (ii, jj) = (i as isize, j as isize);
            if !covered(ii, jj) {
                continue;
            }
            let (x0, x1, y0, y1) = (xs[i], xs[i + 1], ys[j], ys[j + 1]);
            if !covered(ii, jj - 1) {
                pieces.push(((x0, y0), (x1, y0)));
            }
            if !covered(ii + 1, jj) {
                pieces.push(((x1, y0), (x1, y1)));
            }
            if !covered(ii, jj + 1) {
                pieces.push(((x1, y1), (x0, y1)));
            }
            if !covered(ii - 1, jj) {
                pieces.push(((x0, y1), (x0, y0)));
            }
        }
    }
    // Chain the pieces into loops, the top-left-most loop first.
    let mut loops: Vec<Vec<P>> = Vec::new();
    while !pieces.is_empty() {
        let start = (0..pieces.len())
            .min_by_key(|&k| (pieces[k].0.1, pieces[k].0.0))
            .unwrap_or(0);
        let (first, mut end) = pieces.swap_remove(start);
        let mut pts = vec![first];
        while end != first {
            let Some(k) = pieces.iter().position(|p| p.0 == end) else {
                break;
            };
            pts.push(end);
            end = pieces.swap_remove(k).1;
        }
        loops.push(simplify(pts));
    }
    // Edges with arc positions.
    // (start, end, length) of every straight piece.
    type Seg = ((f32, f32), (f32, f32), f32);
    let mut segs: Vec<Seg> = Vec::new();
    for pts in &loops {
        for k in 0..pts.len() {
            let a = pts[k];
            let b = pts[(k + 1) % pts.len()];
            let len = ((b.0 - a.0).abs() + (b.1 - a.1).abs()) as f32;
            segs.push(((a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32), len));
        }
    }
    let length: f32 = segs.iter().map(|s| s.2).sum();
    let mut acc = 0.0;
    let edges = segs
        .into_iter()
        .map(|(a, b, len)| {
            let e = Edge {
                a,
                b,
                s0: acc / length,
                s1: (acc + len) / length,
            };
            acc += len;
            e
        })
        .collect();
    Contour { edges, length }
}

/// Removes points in the middle of straight runs.
fn simplify(pts: Vec<P>) -> Vec<P> {
    let n = pts.len();
    if n < 3 {
        return pts;
    }
    (0..n)
        .filter(|&k| {
            let p = pts[(k + n - 1) % n];
            let c = pts[k];
            let q = pts[(k + 1) % n];
            // Keep corners only (direction changes).
            (c.0 - p.0) * (q.1 - c.1) != (c.1 - p.1) * (q.0 - c.0)
        })
        .map(|k| pts[k])
        .collect()
}

/// The parts of the ring on the border of monitor `m`, in its own pixel
/// coordinates (origin at its top-left corner).
pub fn local_edges(c: &Contour, m: IRect) -> Vec<Edge> {
    let (mx, my, mw, mh) = (m.0 as f32, m.1 as f32, m.2 as f32, m.3 as f32);
    let mut out = Vec::new();
    for e in &c.edges {
        let horizontal = e.a.1 == e.b.1;
        let (lo, hi, along_min, along_max) = if horizontal {
            // On the top or bottom border, within the monitor's x range.
            if e.a.1 != my && e.a.1 != my + mh {
                continue;
            }
            (e.a.0.min(e.b.0), e.a.0.max(e.b.0), mx, mx + mw)
        } else {
            if e.a.0 != mx && e.a.0 != mx + mw {
                continue;
            }
            (e.a.1.min(e.b.1), e.a.1.max(e.b.1), my, my + mh)
        };
        let (from, to) = (lo.max(along_min), hi.min(along_max));
        if to - from < 0.5 {
            continue;
        }
        // Parameters of the clipped part along a -> b.
        let coord = |p: (f32, f32)| if horizontal { p.0 } else { p.1 };
        let (ca, cb) = (coord(e.a), coord(e.b));
        let t = |v: f32| (v - ca) / (cb - ca);
        let (t0, t1) = {
            let (u, v) = (t(from), t(to));
            (u.min(v), u.max(v))
        };
        let at = |t: f32| {
            (
                e.a.0 + (e.b.0 - e.a.0) * t - mx,
                e.a.1 + (e.b.1 - e.a.1) * t - my,
            )
        };
        out.push(Edge {
            a: at(t0),
            b: at(t1),
            s0: e.s0 + (e.s1 - e.s0) * t0,
            s1: e.s0 + (e.s1 - e.s0) * t1,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_monitor_is_its_border() {
        let c = outer_contour(&[(0, 0, 1920, 1080)]);
        assert_eq!(c.edges.len(), 4);
        assert_eq!(c.length, 2.0 * (1920.0 + 1080.0));
        // Clockwise from the top-left corner.
        assert_eq!(c.edges[0].a, (0.0, 0.0));
        assert_eq!(c.edges[0].b, (1920.0, 0.0));
        assert_eq!(c.edges[1].b, (1920.0, 1080.0));
        assert!((c.edges[3].s1 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn side_by_side_has_no_inner_edge() {
        let c = outer_contour(&[(0, 0, 2560, 1440), (2560, 0, 2560, 1440)]);
        assert_eq!(c.edges.len(), 4);
        assert_eq!(c.length, 2.0 * (5120.0 + 1440.0));
        let left = local_edges(&c, (0, 0, 2560, 1440));
        let right = local_edges(&c, (2560, 0, 2560, 1440));
        assert_eq!(left.len(), 3);
        assert_eq!(right.len(), 3);
        // Nothing on the shared border (x = 2560 for left, 0 for right).
        assert!(left.iter().all(|e| !(e.a.0 == 2560.0 && e.b.0 == 2560.0)));
        assert!(right.iter().all(|e| !(e.a.0 == 0.0 && e.b.0 == 0.0)));
        // The ring continues: left top ends where right top starts.
        let lt = left.iter().find(|e| e.a.1 == 0.0 && e.b.1 == 0.0).unwrap();
        let rt = right.iter().find(|e| e.a.1 == 0.0 && e.b.1 == 0.0).unwrap();
        assert!((lt.s1 - rt.s0).abs() < 1e-6);
    }

    #[test]
    fn different_heights_make_a_step() {
        // Big monitor left, smaller one right aligned at the top.
        let big = (0, 0, 3840, 2160);
        let small = (3840, 0, 2560, 1440);
        let c = outer_contour(&[big, small]);
        assert_eq!(c.edges.len(), 6);
        assert_eq!(c.length, 2.0 * (6400.0 + 2160.0));
        let right = local_edges(&c, small);
        // Top, right and bottom of the small monitor.
        assert_eq!(right.len(), 3);
        let left = local_edges(&c, big);
        // Top, the lower part of its right side, bottom, left.
        assert_eq!(left.len(), 4);
        let step = left
            .iter()
            .find(|e| e.a.0 == 3840.0 && e.b.0 == 3840.0)
            .unwrap();
        assert_eq!((step.a.1, step.b.1), (1440.0, 2160.0));
    }

    #[test]
    fn separate_groups_join_one_ring() {
        let c = outer_contour(&[(0, 0, 100, 100), (300, 0, 100, 100)]);
        assert_eq!(c.edges.len(), 8);
        assert!((c.edges.last().unwrap().s1 - 1.0).abs() < 1e-6);
    }
}
