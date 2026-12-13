//! Smooth, deterministic heart outlines in the visualizer's Braille canvas.
//! Wall-clock driven: pauses, terminal resizes and frame rate cannot stretch it.
use ratatui::style::Color;

fn smooth(value: f64) -> f64 {
    let x = value.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Curves fade first, hearts appear, then the original live signal returns.
pub(super) fn opacity(elapsed: Option<f64>) -> (f64, f64) {
    let Some(t) = elapsed.filter(|t| (0.0..8.0).contains(t)) else { return (1.0, 0.0) };
    let waves = 1.0 - smooth(t / 0.9) + smooth((t - 6.4) / 1.6);
    let hearts = smooth((t - 0.3) / 0.9) * (1.0 - smooth((t - 6.0) / 2.0));
    (waves.clamp(0.0, 1.0), hearts)
}

pub(super) fn blend(bg: Color, ink: Color, opacity: f64) -> Color {
    let (Color::Rgb(br, bg, bb), Color::Rgb(ir, ig, ib)) = (bg, ink) else { return ink };
    let mix = |b: u8, i: u8| (f64::from(b) + (f64::from(i) - f64::from(b)) * opacity.clamp(0.0, 1.0)).round() as u8;
    Color::Rgb(mix(br, ir), mix(bg, ig), mix(bb, ib))
}

/// Analytic heart outlines, not randomly scattered glyphs. Stable positions,
/// different sizes, a small rise and a slow pulse; no allocations per dot.
pub(super) fn outlines(width: f64, height: f64, elapsed: Option<f64>) -> Vec<(f64, f64)> {
    let Some(t) = elapsed else { return Vec::new() };
    if opacity(Some(t)).1 <= 0.0 { return Vec::new(); }
    const HEARTS: [(f64, f64, f64); 8] = [
        (0.07, 0.55, 0.075), (0.22, 0.26, 0.10),
        (0.35, 0.76, 0.055), (0.47, 0.48, 0.12),
        (0.61, 0.22, 0.07), (0.73, 0.68, 0.11),
        (0.87, 0.38, 0.085), (0.95, 0.78, 0.045),
    ];
    let mut points = Vec::with_capacity(HEARTS.len() * 192);
    for (i, (x, y, size)) in HEARTS.into_iter().enumerate() {
        let phase = t * 1.8 + i as f64 * 0.8;
        let radius = height * size * (1.0 + phase.sin() * 0.035);
        let cx = width * x + (phase * 0.4).sin() * radius * 0.15;
        let cy = height * y + t * height * 0.008;
        for step in 0..192 {
            let theta = std::f64::consts::TAU * step as f64 / 192.0;
            let hx = 16.0 * theta.sin().powi(3);
            let hy = 13.0 * theta.cos() - 5.0 * (2.0 * theta).cos()
                - 2.0 * (3.0 * theta).cos() - (4.0 * theta).cos();
            let point = (cx + hx / 17.0 * radius, cy + hy / 17.0 * radius);
            if point.0 >= 0.0 && point.0 <= width && point.1 >= 0.0 && point.1 <= height { points.push(point); }
        }
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_are_continuous_and_restore_the_signal() {
        assert_eq!(opacity(None), (1.0, 0.0));
        assert_eq!(opacity(Some(0.0)), (1.0, 0.0));
        assert_eq!(opacity(Some(3.0)), (0.0, 1.0));
        assert_eq!(opacity(Some(8.0)), (1.0, 0.0));
        for i in 1..=800 {
            let a = opacity(Some((i - 1) as f64 / 100.0));
            let b = opacity(Some(i as f64 / 100.0));
            assert!((a.0 - b.0).abs() < 0.02 && (a.1 - b.1).abs() < 0.02);
        }
    }

    #[test]
    fn hearts_have_deterministic_bounded_geometry_and_expire() {
        assert!(outlines(260.0, 120.0, None).is_empty());
        assert!(outlines(260.0, 120.0, Some(8.0)).is_empty());
        let points = outlines(260.0, 120.0, Some(3.0));
        assert!(points.len() > 1000);
        assert_eq!(points, outlines(260.0, 120.0, Some(3.0)));
        assert!(points.iter().all(|(x,y)| (0.0..=260.0).contains(x) && (0.0..=120.0).contains(y)));
        assert_ne!(points, outlines(260.0, 120.0, Some(3.5)));
    }
}
