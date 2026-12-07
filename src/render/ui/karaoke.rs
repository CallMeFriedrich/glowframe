//! Drawing of the karaoke stage (SPEC §5.4h): light cone pulsing with the
//! beat, rising particles, and the current line filling from the left.

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, ID2D1Brush,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS;
use windows::core::Interface;

use super::*;
use crate::ui::chat::word_ranges_utf16;

pub(super) struct KaraokeFormats {
    line: IDWriteTextFormat,
    next: IDWriteTextFormat,
}

impl KaraokeFormats {
    pub(super) fn new(dwrite: &IDWriteFactory, ui_font: &str, h: f32) -> Result<Self> {
        let line_size = (0.075 * h).clamp(28.0, 150.0);
        let next_size = line_size * 0.48;
        // Centered and wrapping: long lines break instead of being cut
        // with an ellipsis (SPEC §5.4h).
        let make = |weight, size| -> Result<IDWriteTextFormat> {
            let f = text_format(
                dwrite,
                ui_font,
                weight,
                size,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                true,
            )?;
            // SAFETY: plain format setter; no trimming sign.
            unsafe {
                f.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity:
                            windows::Win32::Graphics::DirectWrite::DWRITE_TRIMMING_GRANULARITY_NONE,
                        delimiter: 0,
                        delimiterCount: 0,
                    },
                    None,
                )?;
            }
            Ok(f)
        };
        Ok(Self {
            line: make(DWRITE_FONT_WEIGHT_BOLD, line_size)?,
            next: make(DWRITE_FONT_WEIGHT_SEMI_BOLD, next_size)?,
        })
    }
}

fn lift(c: [f32; 3], k: f32) -> [f32; 3] {
    c.map(|x| x + (1.0 - x) * k)
}

fn gradient(
    p: &Painter,
    stops: &[(f32, D2D1_COLOR_F)],
) -> Option<windows::Win32::Graphics::Direct2D::ID2D1GradientStopCollection> {
    let stops: Vec<D2D1_GRADIENT_STOP> = stops
        .iter()
        .map(|&(position, color)| D2D1_GRADIENT_STOP { position, color })
        .collect();
    let rt: &ID2D1RenderTarget = p.ctx;
    // SAFETY: resource creation on a valid context.
    unsafe {
        rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()
    }
}

/// Small deterministic pseudo random number 0..1 for particle `i`, `k`.
fn rnd(i: u32, k: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ k.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

pub(super) fn draw(p: &Painter, m: &UiModel, v: &LineView, base: &Matrix3x2, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let (w, h) = p.res.size;
    p.set_transform(base);
    let [r, g, b] = lift(m.accent, 0.2);
    let beat = m.beat.clamp(0.0, 1.0);

    // Floor glow.
    if let Some(coll) = gradient(
        p,
        &[
            (0.0, color(r, g, b, (0.22 + 0.18 * beat) * alpha)),
            (1.0, color(r, g, b, 0.0)),
        ],
    ) {
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: Vector2 {
                X: w / 2.0,
                Y: h * 0.86,
            },
            gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
            radiusX: w * 0.36,
            radiusY: h * 0.08,
        };
        // SAFETY: brush creation and drawing between BeginDraw/EndDraw.
        unsafe {
            if let Ok(brush) = p.ctx.CreateRadialGradientBrush(&props, None, &coll) {
                p.ctx.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: Vector2 {
                            X: w / 2.0,
                            Y: h * 0.86,
                        },
                        radiusX: w * 0.36,
                        radiusY: h * 0.08,
                    },
                    &brush,
                );
            }
        }
    }

    // Light cone from the top, brighter on the beat.
    if let Some(coll) = gradient(
        p,
        &[
            (0.0, color(r, g, b, (0.26 + 0.24 * beat) * alpha)),
            (0.75, color(r, g, b, (0.06 + 0.05 * beat) * alpha)),
            (1.0, color(r, g, b, 0.0)),
        ],
    ) {
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: w / 2.0,
                Y: -h * 0.05,
            },
            endPoint: Vector2 {
                X: w / 2.0,
                Y: h * 0.9,
            },
        };
        // SAFETY: geometry and brush creation, drawing between
        // BeginDraw/EndDraw.
        unsafe {
            if let (Ok(brush), Ok(geo)) = (
                p.ctx.CreateLinearGradientBrush(&props, None, &coll),
                p.res.factory.CreatePathGeometry(),
            ) && let Ok(sink) = geo.Open()
            {
                let pt = |x: f32, y: f32| Vector2 { X: x, Y: y };
                sink.BeginFigure(pt(w * 0.47, -h * 0.05), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(pt(w * 0.53, -h * 0.05));
                sink.AddLine(pt(w * 0.83, h * 0.9));
                sink.AddLine(pt(w * 0.17, h * 0.9));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                if sink.Close().is_ok()
                    && let Ok(b) = brush.cast::<ID2D1Brush>()
                {
                    p.ctx.FillGeometry(&geo, &b, None);
                }
            }
        }
    }

    // Particles rising from the floor (stateless: a function of time).
    let pal = m.palette;
    for i in 0..80u32 {
        let speed = 0.05 + 0.09 * rnd(i, 1);
        let life = (m.time * speed + rnd(i, 2)).fract();
        let x =
            w * (0.2 + 0.6 * rnd(i, 3)) + (m.time * (0.4 + rnd(i, 4)) + i as f32).sin() * w * 0.015;
        let y = h * (0.88 - life * 0.85);
        let fade = (life * std::f32::consts::PI).sin();
        let c = lift(pal[(i % 3) as usize], 0.35);
        let size = 1.2 + 2.6 * rnd(i, 5);
        p.circle(x, y, size, color(c[0], c[1], c[2], 0.55 * fade * alpha));
    }

    if v.gap {
        let size = (0.035 * h).clamp(16.0, 70.0);
        draw_dots(p, w / 2.0 - size * 0.65, h * 0.48, size, m.time, alpha);
        return;
    }

    // Current line: white, filled with the accent up to the sung position;
    // long lines wrap and the fill runs through every part.
    let c = v.change.clamp(0.0, 1.0);
    let f = &p.res.karaoke;
    let rise = (1.0 - c) * h * 0.04;
    let box_w = w * 0.86;
    let x = (w - box_w) / 2.0;
    let mut next_y = h * 0.6;
    if let Some((tl, lh)) = wrapped(p, v.current, &f.line, box_w) {
        let y = h * 0.47 - lh / 2.0 + rise;
        p.layout_at(&tl, x, y, color(1.0, 1.0, 1.0, 0.9 * c * alpha));
        let [fr, fg, fb] = lift(m.accent, 0.35);
        for clip in fill_clips(&tl, v.current, v.revealed) {
            // SAFETY: clip push/pop pair between BeginDraw/EndDraw.
            unsafe {
                p.ctx.PushAxisAlignedClip(
                    &d2d_rect(Rect::new(x - 10.0, y + clip.1, clip.0 + 10.0, clip.2)),
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }
            p.layout_at(&tl, x, y, color(fr, fg, fb, c * alpha));
            // SAFETY: matches the push above.
            unsafe { p.ctx.PopAxisAlignedClip() };
        }
        next_y = y + lh + h * 0.03;
    }
    // The previous line leaves upwards in the fill color.
    if c < 1.0
        && let Some((tl, lh)) = wrapped(p, v.previous, &f.line, box_w)
    {
        let y = h * 0.47 - lh / 2.0 - c * h * 0.06;
        let [fr, fg, fb] = lift(m.accent, 0.35);
        p.layout_at(&tl, x, y, color(fr, fg, fb, (1.0 - c) * alpha));
    }
    // Next line, dimmed, below the current one.
    if let Some((tl, _)) = wrapped(p, v.next, &f.next, w * 0.8) {
        p.layout_at(
            &tl,
            w * 0.1,
            next_y + rise * 0.5,
            color(1.0, 1.0, 1.0, 0.42 * c * alpha),
        );
    }
}

/// Wrapped, centered layout of `text` in a box `width` wide and its height.
fn wrapped(
    p: &Painter,
    text: &str,
    f: &IDWriteTextFormat,
    width: f32,
) -> Option<(IDWriteTextLayout, f32)> {
    if text.is_empty() {
        return None;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: DirectWrite calls with a valid format and out-pointer.
    unsafe {
        let tl = p
            .res
            .dwrite
            .CreateTextLayout(&wide, f, width, 10_000.0)
            .ok()?;
        let mut m = DWRITE_TEXT_METRICS::default();
        tl.GetMetrics(&mut m).ok()?;
        Some((tl, m.height))
    }
}

/// Clip boxes of the sung part, one per wrapped line: (right edge x, top,
/// height) in layout coordinates.
fn fill_clips(tl: &IDWriteTextLayout, text: &str, revealed: f32) -> Vec<(f32, f32, f32)> {
    let fill = fill_pos(text, revealed);
    if fill <= 0.0 {
        return Vec::new();
    }
    let mut count = 0u32;
    // SAFETY: first call only asks for the line count.
    unsafe {
        let _ = tl.GetLineMetrics(None, &mut count);
    }
    let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
    // SAFETY: the slice holds `count` entries.
    if unsafe { tl.GetLineMetrics(Some(&mut lines), &mut count) }.is_err() {
        return Vec::new();
    }
    let x_at = |pos: u32, trailing: bool| -> f32 {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: out-pointers to locals; position inside the text.
        unsafe {
            let _ = tl.HitTestTextPosition(pos, trailing, &mut x, &mut y, &mut m);
        }
        x
    };
    let mut out = Vec::new();
    let (mut start, mut top) = (0u32, 0.0f32);
    for l in &lines {
        let end = start + l.length;
        let visible_end = end - l.trailingWhitespaceLength;
        if fill >= visible_end as f32 {
            out.push((100_000.0, top, l.height));
        } else if fill > start as f32 {
            let i = fill.floor() as u32;
            let x0 = x_at(i, false);
            let x1 = x_at(i, true);
            out.push((x0 + (x1 - x0) * fill.fract(), top, l.height));
        }
        start = end;
        top += l.height;
    }
    out
}

/// UTF-16 position up to which `revealed` words are sung (fractional in
/// the word in progress).
fn fill_pos(text: &str, revealed: f32) -> f32 {
    let words = word_ranges_utf16(text);
    if words.is_empty() || revealed <= 0.0 {
        return 0.0;
    }
    let k = revealed.floor() as usize;
    match words.get(k) {
        None => {
            let (s, l) = words[words.len() - 1];
            (s + l) as f32
        }
        Some(&(s, l)) => s as f32 + l as f32 * revealed.fract(),
    }
}
