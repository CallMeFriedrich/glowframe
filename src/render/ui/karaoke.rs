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
    line_size: f32,
    next: IDWriteTextFormat,
    next_size: f32,
}

impl KaraokeFormats {
    pub(super) fn new(dwrite: &IDWriteFactory, ui_font: &str, h: f32) -> Result<Self> {
        let line_size = (0.075 * h).clamp(28.0, 150.0);
        let next_size = line_size * 0.48;
        let make = |weight, size| -> Result<IDWriteTextFormat> {
            let f = text_format(
                dwrite,
                ui_font,
                weight,
                size,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                false,
            )?;
            // SAFETY: plain format setter.
            unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)? };
            Ok(f)
        };
        Ok(Self {
            line: make(DWRITE_FONT_WEIGHT_BOLD, line_size)?,
            line_size,
            next: make(DWRITE_FONT_WEIGHT_SEMI_BOLD, next_size)?,
            next_size,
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

    // Current line: white, filled with the accent up to the sung position.
    let c = v.change.clamp(0.0, 1.0);
    let f = &p.res.karaoke;
    let rise = (1.0 - c) * h * 0.04;
    if let Some((tl, width, _)) = p.measured(v.current, &f.line, f.line_size * 1.6) {
        let k = (w * 0.86 / width.max(1.0)).min(1.0);
        let (x, y) = (w / 2.0 - width * k / 2.0, h * 0.44 + rise);
        let mt = Matrix3x2 {
            M11: k,
            M12: 0.0,
            M21: 0.0,
            M22: k,
            M31: x,
            M32: y,
        };
        p.set_transform(&mat_mul(&mt, base));
        p.layout_at(&tl, 0.0, 0.0, color(1.0, 1.0, 1.0, 0.9 * c * alpha));
        let fill = fill_x(&tl, v.current, v.revealed);
        if fill > 0.0 {
            let [fr, fg, fb] = lift(m.accent, 0.35);
            // SAFETY: clip push/pop pair between BeginDraw/EndDraw.
            unsafe {
                p.ctx.PushAxisAlignedClip(
                    &d2d_rect(Rect::new(
                        -10.0,
                        -f.line_size,
                        fill + 10.0,
                        f.line_size * 4.0,
                    )),
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }
            p.layout_at(&tl, 0.0, 0.0, color(fr, fg, fb, c * alpha));
            // SAFETY: matches the push above.
            unsafe { p.ctx.PopAxisAlignedClip() };
        }
        p.set_transform(base);
    }
    // The previous line leaves upwards.
    if c < 1.0
        && let Some((tl, width, _)) = p.measured(v.previous, &f.line, f.line_size * 1.6)
    {
        let k = (w * 0.86 / width.max(1.0)).min(1.0);
        let mt = Matrix3x2 {
            M11: k,
            M12: 0.0,
            M21: 0.0,
            M22: k,
            M31: w / 2.0 - width * k / 2.0,
            M32: h * 0.44 - c * h * 0.06,
        };
        p.set_transform(&mat_mul(&mt, base));
        let [fr, fg, fb] = lift(m.accent, 0.35);
        p.layout_at(&tl, 0.0, 0.0, color(fr, fg, fb, (1.0 - c) * alpha));
        p.set_transform(base);
    }
    // Next line, dimmed.
    if let Some((tl, width, _)) = p.measured(v.next, &f.next, f.next_size * 1.6) {
        let k = (w * 0.8 / width.max(1.0)).min(1.0);
        let mt = Matrix3x2 {
            M11: k,
            M12: 0.0,
            M21: 0.0,
            M22: k,
            M31: w / 2.0 - width * k / 2.0,
            M32: h * 0.6 + rise * 0.5,
        };
        p.set_transform(&mat_mul(&mt, base));
        p.layout_at(&tl, 0.0, 0.0, color(1.0, 1.0, 1.0, 0.42 * c * alpha));
        p.set_transform(base);
    }
}

/// x position (layout units) up to which `revealed` words are sung; the
/// word in progress is filled proportionally.
fn fill_x(tl: &IDWriteTextLayout, text: &str, revealed: f32) -> f32 {
    let words = word_ranges_utf16(text);
    if words.is_empty() || revealed <= 0.0 {
        return 0.0;
    }
    let k = revealed.floor() as usize;
    let pos = |i: u32, trailing: bool| -> f32 {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: out-pointers to locals; position inside the text.
        unsafe {
            let _ = tl.HitTestTextPosition(i, trailing, &mut x, &mut y, &mut m);
        }
        x
    };
    match words.get(k) {
        None => {
            let (s, l) = words[words.len() - 1];
            pos(s + l - 1, true)
        }
        Some(&(s, l)) => {
            let x0 = pos(s, false);
            let x1 = pos(s + l - 1, true);
            x0 + (x1 - x0) * revealed.fract()
        }
    }
}
