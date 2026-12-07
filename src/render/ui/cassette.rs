//! Drawing of the cassette deck (SPEC §5.4g), after the owner's template:
//! metal housing with transport keys, tape head, a clear cassette with a
//! white label (title, artist), reels in the tape window, and a side panel
//! with a 7-segment counter, level LEDs and a PLAY lamp.
//!
//! Everything is drawn in the template's pixel coordinates (housing from
//! x 72..1492, y 90..1052) and scaled onto the target rectangle.

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
};
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_TRAILING,
};

use super::*;
use crate::ui::cassette::HUB;

/// Template extent: housing incl. the keys on top.
const X0: f32 = 72.0;
const Y0: f32 = 90.0;
const REF_W: f32 = 1420.0;
const REF_H: f32 = 962.0;
/// Width / height of the deck.
pub(super) const ASPECT: f32 = REF_W / REF_H;

pub(super) struct CassetteFormats {
    title: IDWriteTextFormat,
    side: IDWriteTextFormat,
    sub: IDWriteTextFormat,
    label: IDWriteTextFormat,
    brand: IDWriteTextFormat,
    tiny: IDWriteTextFormat,
    kind: IDWriteTextFormat,
}

impl CassetteFormats {
    /// Sizes in template pixels; the deck transform scales them.
    pub(super) fn new(dwrite: &IDWriteFactory, ui_font: &str) -> Result<Self> {
        let mk =
            |weight, size: f32, para, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let f = text_format(dwrite, ui_font, weight, size, para, false)?;
                // SAFETY: plain format setter.
                unsafe { f.SetTextAlignment(align)? };
                Ok(f)
            };
        let (near, center) = (
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        );
        Ok(Self {
            title: mk(
                DWRITE_FONT_WEIGHT_BOLD,
                46.0,
                center,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?,
            side: mk(
                DWRITE_FONT_WEIGHT_BOLD,
                30.0,
                center,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            )?,
            sub: mk(
                DWRITE_FONT_WEIGHT_NORMAL,
                19.0,
                center,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?,
            label: mk(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                15.0,
                center,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            )?,
            brand: mk(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                36.0,
                near,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            )?,
            tiny: mk(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                15.0,
                center,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            )?,
            kind: mk(
                DWRITE_FONT_WEIGHT_BOLD,
                18.0,
                center,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
            )?,
        })
    }
}

/// Largest deck rect centered in `r` (keeps the aspect ratio).
pub(super) fn fit(r: Rect) -> Rect {
    let w = r.w.min(r.h * ASPECT);
    let (cx, cy) = r.center();
    Rect::centered(cx, cy, w, w / ASPECT)
}

/// Template rectangle from corner coordinates.
fn rr(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Letter-spaced capitals ("A R T I S T").
fn spaced(s: &str) -> String {
    s.to_uppercase()
        .split_whitespace()
        .map(|w| w.chars().map(String::from).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("   ")
}

/// Accent darkened until it reads well on the white label.
fn label_accent(c: [f32; 3]) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if luma <= 0.42 {
        c
    } else {
        let k = 0.42 / luma;
        c.map(|x| x * k)
    }
}

fn line(p: &Painter, a: (f32, f32), b: (f32, f32), width: f32, c: D2D1_COLOR_F) {
    if c.a <= 0.0 {
        return;
    }
    p.fill_color(c);
    // SAFETY: drawing between BeginDraw/EndDraw.
    unsafe {
        p.ctx.DrawLine(
            Vector2 { X: a.0, Y: a.1 },
            Vector2 { X: b.0, Y: b.1 },
            &p.res.brush,
            width,
            None,
        );
    }
}

fn ring(p: &Painter, x: f32, y: f32, r: f32, width: f32, c: D2D1_COLOR_F) {
    p.fill_color(c);
    // SAFETY: drawing between BeginDraw/EndDraw.
    unsafe {
        p.ctx.DrawEllipse(
            &D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: r,
                radiusY: r,
            },
            &p.res.brush,
            width,
            None,
        );
    }
}

/// Cubic Bezier as a polyline (cables).
fn cable(p: &Painter, pts: [(f32, f32); 4], width: f32, c: D2D1_COLOR_F) {
    let at = |t: f32| {
        let u = 1.0 - t;
        let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        (
            w0 * pts[0].0 + w1 * pts[1].0 + w2 * pts[2].0 + w3 * pts[3].0,
            w0 * pts[0].1 + w1 * pts[1].1 + w2 * pts[2].1 + w3 * pts[3].1,
        )
    };
    let mut prev = at(0.0);
    for k in 1..=16 {
        let next = at(k as f32 / 16.0);
        line(p, prev, next, width, c);
        prev = next;
    }
}

fn screw(p: &Painter, x: f32, y: f32, a: f32) {
    p.circle(x, y, 12.0, color(0.84, 0.85, 0.87, a));
    ring(p, x, y, 12.0, 1.5, color(0.45, 0.46, 0.5, a));
    line(p, (x - 6.0, y), (x + 6.0, y), 2.4, color(0.3, 0.3, 0.33, a));
    line(p, (x, y - 6.0), (x, y + 6.0), 2.4, color(0.3, 0.3, 0.33, a));
}

/// 7-segment digit with its top-left at (x, y); cell w x h, stroke t.
#[allow(clippy::too_many_arguments)]
fn seven(
    p: &Painter,
    digit: u8,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    t: f32,
    on: D2D1_COLOR_F,
    off: D2D1_COLOR_F,
) {
    // Segments a..g as bits 0..6.
    const MAP: [u8; 10] = [
        0b011_1111, 0b000_0110, 0b101_1011, 0b100_1111, 0b110_0110, 0b110_1101, 0b111_1101,
        0b000_0111, 0b111_1111, 0b110_1111,
    ];
    let bits = MAP[usize::from(digit.min(9))];
    let half = h / 2.0;
    let segs = [
        Rect::new(x + t, y, w - 2.0 * t, t),
        Rect::new(x + w - t, y + t, t, half - 1.5 * t),
        Rect::new(x + w - t, y + half + 0.5 * t, t, half - 1.5 * t),
        Rect::new(x + t, y + h - t, w - 2.0 * t, t),
        Rect::new(x, y + half + 0.5 * t, t, half - 1.5 * t),
        Rect::new(x, y + t, t, half - 1.5 * t),
        Rect::new(x + t, y + half - t / 2.0, w - 2.0 * t, t),
    ];
    for (i, s) in segs.iter().enumerate() {
        let c = if bits & (1 << i) != 0 { on } else { off };
        p.rounded(*s, t / 2.0, c);
    }
}

/// Triangle pointing right (`dir` 1) or left (-1) with its base at x0.
fn triangle(p: &Painter, x0: f32, cy: f32, dir: f32, c: D2D1_COLOR_F) {
    // SAFETY: geometry creation and filling between BeginDraw/EndDraw.
    unsafe {
        let Ok(geo) = p.res.factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else { return };
        let pt = |x: f32, y: f32| Vector2 { X: x, Y: y };
        sink.BeginFigure(pt(x0, cy - 13.0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt(x0 + dir * 22.0, cy));
        sink.AddLine(pt(x0, cy + 13.0));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            p.fill_color(c);
            p.ctx.FillGeometry(&geo, &p.res.brush, None);
        }
    }
}

/// Transport key (template x of its left edge): pressed 0..1 moves it
/// down, `lit` tints the icon red.
fn key(p: &Painter, x: f32, pressed: f32, lit: f32, icon: u8, a: f32) {
    let dy = 14.0 * pressed.clamp(0.0, 1.0);
    p.rounded(
        rr(x, 90.0 + dy, x + 175.0, 176.0),
        8.0,
        color(0.17, 0.17, 0.19, a),
    );
    p.rounded(
        rr(x + 4.0, 94.0 + dy, x + 171.0, 150.0 + dy),
        6.0,
        color(0.26, 0.26, 0.29, a),
    );
    p.rounded(
        rr(x + 4.0, 94.0 + dy, x + 171.0, 98.0 + dy),
        2.0,
        color(1.0, 1.0, 1.0, 0.12 * a),
    );
    let (cx, cy) = (x + 87.5, 122.0 + dy);
    let l = lit.clamp(0.0, 1.0);
    let ic = color(0.95, 0.95 - 0.6 * l, 0.95 - 0.7 * l, a);
    match icon {
        0 => p.rounded(Rect::centered(cx, cy, 22.0, 22.0), 1.0, ic),
        1 => triangle(p, cx - 9.0, cy, 1.0, ic),
        2 => {
            triangle(p, cx - 20.0, cy, 1.0, ic);
            triangle(p, cx, cy, 1.0, ic);
        }
        _ => {
            triangle(p, cx + 20.0, cy, -1.0, ic);
            triangle(p, cx, cy, -1.0, ic);
        }
    }
}

/// Deck filling `r` (see `fit`) with `title`/`artist` on the label.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    p: &Painter,
    m: &UiModel,
    r: Rect,
    title: &str,
    artist: &str,
    alpha: f32,
    base: &Matrix3x2,
) {
    if alpha <= 0.0 {
        return;
    }
    let s = r.w / REF_W;
    let to = Matrix3x2 {
        M11: s,
        M12: 0.0,
        M21: 0.0,
        M22: s,
        M31: r.x - X0 * s,
        M32: r.y - Y0 * s,
    };
    p.set_transform(&mat_mul(&to, base));
    draw_ref(p, m, title, artist, alpha);
    p.set_transform(base);
}

fn draw_ref(p: &Painter, m: &UiModel, title: &str, artist: &str, a: f32) {
    let f = &p.res.cassette;
    let d = m.deck;
    let c = |r: f32, g: f32, b: f32, k: f32| color(r, g, b, k * a);

    // Soft shadow under the housing.
    p.rounded(
        rr(110.0, 1040.0, 1460.0, 1072.0),
        16.0,
        c(0.0, 0.0, 0.0, 0.25),
    );

    // Transport keys (behind the housing's top edge).
    key(p, 622.0, if d.playing { 0.0 } else { 1.0 }, 0.0, 0, a);
    key(p, 817.0, if d.playing { 1.0 } else { 0.0 }, 0.0, 1, a);
    key(p, 1011.0, d.fwd, d.fwd, 2, a);
    key(p, 1206.0, 0.0, 0.0, 3, a);

    // Housing with a lighter top band carrying the key captions.
    p.rounded(
        rr(72.0, 172.0, 1492.0, 1052.0),
        22.0,
        c(0.8, 0.81, 0.83, 1.0),
    );
    p.rounded(
        rr(72.0, 172.0, 1492.0, 200.0),
        22.0,
        c(0.9, 0.91, 0.92, 1.0),
    );
    for (x, cap) in [
        (622.0, "S T O P"),
        (817.0, "P L A Y"),
        (1011.0, "F W D"),
        (1206.0, "R E W"),
    ] {
        p.text(
            cap,
            &f.label,
            rr(x, 174.0, x + 175.0, 194.0),
            c(0.16, 0.16, 0.18, 1.0),
        );
    }

    // Cassette bay.
    p.rounded(
        rr(92.0, 195.0, 1142.0, 1032.0),
        18.0,
        c(0.1, 0.1, 0.11, 1.0),
    );
    p.rounded(
        rr(112.0, 215.0, 1122.0, 1012.0),
        10.0,
        c(0.27, 0.28, 0.3, 1.0),
    );
    // Head area.
    p.rounded(
        rr(195.0, 238.0, 1040.0, 395.0),
        12.0,
        c(0.17, 0.17, 0.19, 1.0),
    );
    p.rounded(
        rr(232.0, 263.0, 444.0, 350.0),
        8.0,
        c(0.24, 0.24, 0.27, 1.0),
    );
    p.circle(285.0, 305.0, 31.0, c(0.12, 0.12, 0.13, 1.0));
    ring(p, 285.0, 305.0, 31.0, 3.0, c(0.45, 0.45, 0.48, 1.0));
    p.circle(285.0, 305.0, 7.0, c(0.92, 0.92, 0.94, 1.0));
    p.rounded(
        rr(328.0, 283.0, 427.0, 302.0),
        3.0,
        c(0.38, 0.38, 0.42, 1.0),
    );
    p.rounded(
        rr(790.0, 268.0, 1003.0, 348.0),
        8.0,
        c(0.24, 0.24, 0.27, 1.0),
    );
    p.circle(832.0, 308.0, 27.0, c(0.04, 0.04, 0.05, 1.0));
    p.circle(832.0, 308.0, 6.0, c(0.92, 0.92, 0.94, 1.0));
    p.rounded(rr(884.0, 288.0, 983.0, 328.0), 4.0, c(0.92, 0.92, 0.9, 1.0));
    // Cables over the head.
    cable(
        p,
        [
            (510.0, 240.0),
            (550.0, 226.0),
            (578.0, 236.0),
            (585.0, 264.0),
        ],
        3.5,
        c(0.85, 0.2, 0.2, 1.0),
    );
    cable(
        p,
        [
            (515.0, 232.0),
            (565.0, 220.0),
            (598.0, 230.0),
            (602.0, 262.0),
        ],
        3.5,
        c(0.95, 0.95, 0.95, 1.0),
    );
    cable(
        p,
        [
            (652.0, 262.0),
            (662.0, 236.0),
            (720.0, 246.0),
            (770.0, 236.0),
        ],
        3.5,
        c(0.2, 0.6, 0.35, 1.0),
    );
    // Head block.
    p.rounded(
        rr(470.0, 268.0, 765.0, 390.0),
        4.0,
        c(0.72, 0.73, 0.76, 1.0),
    );
    p.rounded(
        rr(512.0, 330.0, 722.0, 390.0),
        0.0,
        c(0.17, 0.17, 0.19, 1.0),
    );
    p.rounded(rr(550.0, 263.0, 685.0, 370.0), 6.0, c(0.55, 0.56, 0.6, 1.0));
    p.rounded(
        rr(570.0, 282.0, 665.0, 340.0),
        4.0,
        c(0.62, 0.63, 0.66, 1.0),
    );
    p.text(
        "HEAD-01",
        &f.tiny,
        rr(560.0, 282.0, 675.0, 340.0),
        c(0.15, 0.15, 0.17, 1.0),
    );
    screw(p, 498.0, 300.0, a);
    screw(p, 736.0, 300.0, a);
    // Brand on top of the head area.
    p.text(
        "TAPEDECK",
        &f.brand,
        rr(142.0, 228.0, 520.0, 280.0),
        c(0.93, 0.93, 0.95, 1.0),
    );
    // Pinch rollers.
    for x in [163.0, 1074.0] {
        p.circle(x, 313.0, 25.0, c(0.13, 0.13, 0.14, 1.0));
        ring(p, x, 313.0, 25.0, 3.0, c(0.4, 0.4, 0.44, 1.0));
    }

    // Clear cassette shell.
    let shell = rr(152.0, 382.0, 1083.0, 975.0);
    p.rounded(shell, 22.0, c(0.42, 0.43, 0.46, 0.92));
    p.fill_color(c(0.78, 0.79, 0.82, 1.0));
    // SAFETY: drawing between BeginDraw/EndDraw.
    unsafe {
        p.ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: d2d_rect(shell),
                radiusX: 22.0,
                radiusY: 22.0,
            },
            &p.res.brush,
            3.0,
            None,
        );
    }
    // Diagonal reflections on the plastic.
    for (x0, k) in [(300.0, 0.05), (380.0, 0.035)] {
        line(
            p,
            (x0, 965.0),
            (x0 + 200.0, 392.0),
            50.0,
            c(1.0, 1.0, 1.0, k),
        );
    }
    let outline = c(0.7, 0.71, 0.74, 1.0);
    let tz = [
        (166.0, 490.0),
        (343.0, 490.0),
        (373.0, 416.0),
        (860.0, 416.0),
        (890.0, 490.0),
        (1068.0, 490.0),
    ];
    for w2 in tz.windows(2) {
        line(p, w2[0], w2[1], 3.0, outline);
    }
    line(p, (285.0, 918.0), (266.0, 975.0), 3.0, outline);
    line(p, (948.0, 918.0), (968.0, 975.0), 3.0, outline);
    p.rounded(
        rr(396.0, 421.0, 838.0, 464.0),
        8.0,
        c(0.52, 0.53, 0.56, 1.0),
    );
    for (x, rad) in [(455.0, 11.0), (540.0, 16.0), (693.0, 16.0), (779.0, 11.0)] {
        p.circle(x, 444.0, rad, c(0.08, 0.08, 0.09, 1.0));
    }
    // Spools (white gears) turning with the reels.
    for (k, x) in [243.0f32, 992.0].into_iter().enumerate() {
        p.circle(x, 450.0, 36.0, c(0.93, 0.93, 0.94, 1.0));
        ring(p, x, 450.0, 36.0, 2.0, c(0.6, 0.6, 0.63, 1.0));
        for t in 0..6 {
            let ang = d.angles[k] + t as f32 * std::f32::consts::TAU / 6.0;
            let (sn, cs) = ang.sin_cos();
            line(
                p,
                (x + cs * 8.0, 450.0 + sn * 8.0),
                (x + cs * 30.0, 450.0 + sn * 30.0),
                3.0,
                c(0.55, 0.55, 0.58, 1.0),
            );
        }
        p.circle(x, 450.0, 8.0, c(0.7, 0.7, 0.73, 1.0));
    }
    for (x, y) in [
        (180.0, 410.0),
        (1054.0, 410.0),
        (180.0, 947.0),
        (1054.0, 947.0),
        (617.0, 949.0),
    ] {
        screw(p, x, y, a);
    }

    // White label: title, side, rule, artist, type.
    let [ar, ag, ab] = label_accent(m.accent);
    p.rounded(
        rr(195.0, 507.0, 1040.0, 918.0),
        10.0,
        c(0.965, 0.955, 0.935, 1.0),
    );
    p.text(
        &title.to_uppercase(),
        &f.title,
        rr(232.0, 525.0, 870.0, 585.0),
        c(ar, ag, ab, 1.0),
    );
    p.text(
        "Side A",
        &f.side,
        rr(870.0, 530.0, 1003.0, 585.0),
        c(ar, ag, ab, 1.0),
    );
    p.rounded(rr(232.0, 588.0, 1003.0, 592.0), 1.0, c(ar, ag, ab, 1.0));
    p.text(
        &spaced(artist),
        &f.sub,
        rr(232.0, 600.0, 1003.0, 636.0),
        c(0.2, 0.2, 0.22, 1.0),
    );
    p.text(
        "TYPE II",
        &f.kind,
        rr(870.0, 875.0, 1003.0, 905.0),
        c(0.12, 0.12, 0.14, 1.0),
    );

    // Tape window with the tape packs between the reels.
    p.rounded(
        rr(331.0, 652.0, 903.0, 810.0),
        79.0,
        c(0.13, 0.13, 0.14, 1.0),
    );
    let win = rr(507.0, 675.0, 728.0, 788.0);
    p.rounded(win, 6.0, c(0.24, 0.24, 0.26, 1.0));
    let centers = [(419.0f32, 731.0f32), (816.0, 731.0)];
    // SAFETY: clip push/pop pair between BeginDraw/EndDraw.
    unsafe {
        p.ctx
            .PushAxisAlignedClip(&d2d_rect(win), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }
    for (k, (x, y)) in centers.into_iter().enumerate() {
        // Pack radius from the hub (hidden behind the reel) to across the
        // window; the tape wanders from left to right (SPEC §5.4g).
        let rel = ((d.radii[k] - HUB) / (1.0 - HUB)).clamp(0.0, 1.0);
        let rad = 70.0 + 85.0 * rel;
        p.circle(x, y, rad, c(0.3, 0.18, 0.11, 1.0));
        ring(p, x, y, rad - 3.0, 2.0, c(0.42, 0.27, 0.16, 0.6));
    }
    for x in [578.0, 618.0, 657.0] {
        line(p, (x, 675.0), (x, 788.0), 2.0, c(0.45, 0.45, 0.48, 0.8));
    }
    // SAFETY: matches the push above.
    unsafe { p.ctx.PopAxisAlignedClip() };
    for (k, (x, y)) in centers.into_iter().enumerate() {
        p.circle(x, y, 62.0, c(0.13, 0.13, 0.14, 1.0));
        ring(p, x, y, 60.0, 3.0, c(0.42, 0.42, 0.45, 1.0));
        p.circle(x, y, 38.0, c(0.95, 0.95, 0.95, 1.0));
        p.circle(x, y, 15.0, c(0.1, 0.1, 0.11, 1.0));
        for t in 0..6 {
            let ang = d.angles[k] + t as f32 * std::f32::consts::TAU / 6.0;
            let (sn, cs) = ang.sin_cos();
            p.circle(x + cs * 20.0, y + sn * 20.0, 6.5, c(0.1, 0.1, 0.11, 1.0));
        }
    }

    // Side panel: counter, chip, level LEDs, PLAY lamp.
    p.rounded(
        rr(1160.0, 195.0, 1472.0, 1032.0),
        18.0,
        c(0.1, 0.1, 0.11, 1.0),
    );
    p.rounded(
        rr(1177.0, 212.0, 1454.0, 1015.0),
        10.0,
        c(0.16, 0.16, 0.18, 1.0),
    );
    p.text(
        "C O U N T E R",
        &f.label,
        rr(1177.0, 226.0, 1454.0, 250.0),
        c(0.7, 0.7, 0.74, 1.0),
    );
    p.rounded(
        rr(1205.0, 268.0, 1426.0, 416.0),
        6.0,
        c(0.03, 0.03, 0.035, 1.0),
    );
    let secs = d.position.max(0.0) as u32;
    let (mins, sec) = ((secs / 60).min(99), secs % 60);
    let digits: Vec<u8> = if mins >= 10 {
        vec![
            (mins / 10) as u8,
            (mins % 10) as u8,
            (sec / 10) as u8,
            (sec % 10) as u8,
        ]
    } else {
        vec![mins as u8, (sec / 10) as u8, (sec % 10) as u8]
    };
    let (dw, dh, dt, gap, colon) = (34.0, 64.0, 7.0, 10.0, 16.0);
    let total = digits.len() as f32 * (dw + gap) - gap + colon + gap;
    let mut x = 1315.5 - total / 2.0;
    let y = 342.0 - dh / 2.0;
    let on = c(0.98, 0.22, 0.14, 1.0);
    let off = c(0.22, 0.04, 0.03, 1.0);
    let colon_at = digits.len() - 2;
    for (i, dg) in digits.iter().enumerate() {
        if i == colon_at {
            p.circle(x + colon / 2.0, y + dh * 0.32, 3.6, on);
            p.circle(x + colon / 2.0, y + dh * 0.7, 3.6, on);
            x += colon + gap;
        }
        seven(p, *dg, x, y, dw, dh, dt, on, off);
        x += dw + gap;
    }
    p.rounded(
        rr(1205.0, 448.0, 1426.0, 490.0),
        2.0,
        c(0.13, 0.27, 0.55, 1.0),
    );
    p.rounded(
        rr(1247.0, 460.0, 1383.0, 538.0),
        4.0,
        c(0.3, 0.3, 0.33, 1.0),
    );
    for i in 0..11 {
        let px = 1258.0 + i as f32 * 11.2;
        p.rounded(
            rr(px, 462.0, px + 5.0, 500.0),
            1.0,
            c(0.88, 0.72, 0.35, 1.0),
        );
    }
    p.text(
        "TD-80 REV 2",
        &f.tiny,
        rr(1247.0, 505.0, 1383.0, 532.0),
        c(0.92, 0.92, 0.94, 1.0),
    );
    let rows = 18;
    let lit = (d.level.clamp(0.0, 1.0) * rows as f32).round() as usize;
    for i in 0..rows {
        let y = 942.0 - i as f32 * 21.4;
        let col = match (i < lit, i >= rows - 3) {
            (true, true) => c(0.95, 0.25, 0.18, 1.0),
            (true, false) => c(0.93, 0.72, 0.3, 1.0),
            (false, _) => c(0.28, 0.24, 0.16, 1.0),
        };
        p.rounded(rr(1253.0, y - 5.5, 1270.0, y + 5.5), 1.0, col);
        let len = if i % 2 == 0 { 30.0 } else { 18.0 };
        line(
            p,
            (1285.0, y),
            (1285.0 + len, y),
            3.0,
            c(0.5, 0.5, 0.53, 1.0),
        );
    }
    if d.playing {
        p.circle(1389.0, 950.0, 24.0, c(0.98, 0.25, 0.16, 0.25));
    }
    let lamp = if d.playing {
        c(0.98, 0.25, 0.16, 1.0)
    } else {
        c(0.3, 0.1, 0.08, 1.0)
    };
    p.circle(1389.0, 950.0, 15.0, lamp);
    p.text(
        "P L A Y",
        &f.label,
        rr(1340.0, 972.0, 1438.0, 998.0),
        c(0.7, 0.7, 0.74, 1.0),
    );
}
