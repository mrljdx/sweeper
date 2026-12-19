use cpui::{Color, FillRule, IconName, Painter, Path, Rect, Theme, Ui};

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) dark: bool,
    pub(super) ink: Color,
    pub(super) muted: Color,
    pub(super) accent: Color,
    pub(super) accent_tint: Color,
    pub(super) line: Color,
    pub(super) line_strong: Color,
    pub(super) surface: Color,
    pub(super) sidebar: Color,
    pub(super) paper: Color,
    pub(super) hero_bg: Color,
    pub(super) hero_ink: Color,
    pub(super) hero_sub: Color,
    pub(super) mint: Color,
    pub(super) blue: Color,
    pub(super) blue_tint: Color,
    pub(super) ochre: Color,
    pub(super) ochre_tint: Color,
}

impl Palette {
    pub(super) fn light() -> Self {
        Self {
            dark: false,
            ink: Color::hex(0x1d1d1f),
            muted: Color::hex(0x6e6e73),
            accent: Color::hex(0x166850),
            accent_tint: Color::hex(0xe8f4ef),
            line: Color::hex(0xe5e6ea),
            line_strong: Color::hex(0xc9ccd2),
            surface: Color::hex(0xffffff),
            sidebar: Color::hex(0xf3f4f6),
            paper: Color::hex(0xf5f5f7),
            hero_bg: Color::hex(0x14382d),
            hero_ink: Color::hex(0xffffff),
            hero_sub: Color::hex(0xc9dfd6),
            mint: Color::hex(0x9ee5b5),
            blue: Color::hex(0x0071e3),
            blue_tint: Color::hex(0xeaf3fc),
            ochre: Color::hex(0xb25900),
            ochre_tint: Color::hex(0xfdf2e6),
        }
    }

    pub(super) fn dark() -> Self {
        Self {
            dark: true,
            ink: Color::hex(0xf5f5f7),
            muted: Color::hex(0x98989d),
            accent: Color::hex(0x30c997),
            accent_tint: Color::hex(0x1a332b),
            line: Color::hex(0x32343a),
            line_strong: Color::hex(0x484b53),
            surface: Color::hex(0x23252a),
            sidebar: Color::hex(0x1c1d21),
            paper: Color::hex(0x16171a),
            hero_bg: Color::hex(0x122a22),
            hero_ink: Color::hex(0xf5f5f7),
            hero_sub: Color::hex(0xacc7bc),
            mint: Color::hex(0x7ee0ae),
            blue: Color::hex(0x4da3ff),
            blue_tint: Color::hex(0x1a2c3e),
            ochre: Color::hex(0xf5a642),
            ochre_tint: Color::hex(0x332719),
        }
    }

    pub(super) fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    pub(super) fn to_theme(self) -> Theme {
        let base = if self.dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        let mut t = base
            .with_accent(self.accent)
            .with_font_size(13.0)
            .with_radius(8.0);
        t.background = self.paper;
        t.foreground = self.ink;
        t.muted_foreground = self.muted;
        t.surface = self.surface;
        t.border = self.line;
        t.border_strong = self.line_strong;
        t.muted = self.accent_tint;
        t.secondary = if self.dark {
            Color::hex(0x2c2e34)
        } else {
            Color::hex(0xebedf0)
        };
        t.secondary_foreground = self.ink;
        t.row_height = 36.0;
        t.control_height = 32.0;
        t
    }
}

fn shape(p: &mut Painter<'_>, points: &[(f32, f32)], color: Color) {
    let mut path = Path::new();
    path.move_to(points[0].0, points[0].1);
    for &(x, y) in &points[1..] {
        path.line_to(x, y);
    }
    path.close();
    p.fill_path(&path, FillRule::NonZero, color);
}

pub(super) fn mark(ui: &mut Ui<'_>, size: i32) {
    static ICON: std::sync::OnceLock<cpui::Bitmap> = std::sync::OnceLock::new();
    let icon = ICON.get_or_init(|| {
        cpui::Bitmap::from_png(include_bytes!("../../assets/macos/Sweeper-128.png"))
            .expect("bundled Sweeper icon")
    });
    ui.image(icon).size(size, size);
}

pub(super) fn tile(ui: &mut Ui<'_>, icon: IconName, color: Color, background: Color, size: i32) {
    let radius = (size / 3).clamp(6, 10);
    let icon_size = (size / 2 + 1).clamp(14, 22);
    ui.column()
        .size(size, size)
        .center()
        .rounded(radius)
        .bg(background)
        .children(|ui| {
            ui.icon(icon).size(icon_size).text_color(color);
        });
}

// Exploded view of the three storage layers, drawn at native display resolution.
pub(super) fn storage_illustration(ui: &mut Ui<'_>, pal: Palette) {
    let forest = pal.hero_bg;
    ui.canvas(228, 150).paint(|p| {
        let grid = Color::hex(0x2d5144);
        for x in (3..228).step_by(12) {
            for y in (3..150).step_by(12) {
                p.rect(Rect::new(x as f32, y as f32, 1.4, 1.4), grid);
            }
        }
        let outline = Color::hex(0x8da995);
        for (y, top, front, side) in [
            (87., 0x769183, 0x496a59, 0x365a4d),
            (63., 0x99b39b, 0x638870, 0x4e715d),
            (39., 0xd4eac0, 0xa7c796, 0x89ad86),
        ] {
            let points = [
                (28., y + 8.),
                (112., y - 24.),
                (202., y + 6.),
                (116., y + 40.),
            ];
            shape(
                p,
                &[
                    (28., y + 8.),
                    (116., y + 40.),
                    (116., y + 49.),
                    (28., y + 17.),
                ],
                Color::hex(front),
            );
            shape(
                p,
                &[
                    (116., y + 40.),
                    (202., y + 6.),
                    (202., y + 15.),
                    (116., y + 49.),
                ],
                Color::hex(side),
            );
            shape(p, &points, Color::hex(top));
            p.line(points[0], points[3], 1., outline);
            p.line((122., y + 42.), (130., y + 39.), 1.6, forest);
            p.line((133., y + 38.), (138., y + 36.), 1.6, forest);
        }
        let ink = Color::hex(0x72947a);
        for dx in [0., 5., 10., 15., 20., 25., 30., 35.] {
            p.line(
                (70. + dx, 49. + dx * 0.35),
                (96. + dx, 39. + dx * 0.35),
                1.,
                ink,
            );
        }
        shape(
            p,
            &[(139., 40.), (151., 35.5), (163., 39.5), (151., 44.)],
            forest,
        );
    });
}

pub(super) fn radar_scanner(ui: &mut Ui<'_>, pal: Palette, elapsed_secs: f32, active: bool) {
    use std::f32::consts::{FRAC_PI_2, TAU};

    ui.canvas(192, 192).paint(|p| {
        let center = (96., 96.);
        let radius = 80.;
        let point = |angle: f32, r: f32| (center.0 + r * angle.cos(), center.1 + r * angle.sin());
        let disc = |p: &mut Painter<'_>, (x, y): (f32, f32), r: f32, color: Color| {
            p.rounded(Rect::new(x - r, y - r, 2. * r, 2. * r), r, color);
        };
        let ink = if active { pal.accent } else { pal.muted };
        disc(p, center, radius, pal.paper.mix(pal.accent_tint, 0.65));

        let grid = ink.alpha(0.18);
        for ring in 1..=4 {
            p.circle(center, radius * ring as f32 / 4., 1., grid);
        }
        for axis in [0., FRAC_PI_2] {
            p.line(point(axis, -radius), point(axis, radius), 1., grid);
        }
        for tick in 0..32 {
            let angle = TAU * tick as f32 / 32.;
            let length = if tick % 8 == 0 { 5. } else { 2. };
            p.line(
                point(angle, radius + 3.),
                point(angle, radius + 3. + length),
                1.,
                grid,
            );
        }

        // Start at twelve o'clock and sweep clockwise; the tail fades behind the leading edge.
        let sweep = TAU * (elapsed_secs / 2.4).fract() - FRAC_PI_2;
        if active {
            const SLICES: usize = 24;
            let step = 1.4 / SLICES as f32;
            for slice in 0..SLICES {
                let angle = sweep - step * slice as f32;
                let intensity = 1. - slice as f32 / SLICES as f32;
                shape(
                    p,
                    &[center, point(angle, radius), point(angle - step, radius)],
                    ink.alpha(0.32 * intensity * intensity),
                );
            }
            p.line(center, point(sweep, radius), 1.5, ink);
        }

        for (bearing, distance) in [
            (0.13, 0.63),
            (0.31, 0.83),
            (0.49, 0.38),
            (0.73, 0.68),
            (0.91, 0.47),
        ] {
            let angle = TAU * bearing - FRAC_PI_2;
            let age = (sweep - angle).rem_euclid(TAU);
            let glow = if active { (-1.8 * age).exp() } else { 0. };
            let location = point(angle, radius * distance);
            disc(p, location, 3. + 5. * glow, ink.alpha(0.22 * glow));
            disc(p, location, 2.1 + glow, ink.alpha(0.35 + 0.65 * glow));
        }
        let breath = if active {
            (1. + (2. * sweep).cos()) * 0.5
        } else {
            0.
        };
        disc(p, center, 5. + 2. * breath, ink.alpha(0.14 + 0.08 * breath));
        disc(p, center, 2.8, ink);
    });
}

pub(super) fn empty(ui: &mut Ui<'_>, pal: Palette, icon: IconName, title: &str, hint: &str) {
    ui.column().fill().center().px(24).gap(12).children(|ui| {
        tile(ui, icon, pal.accent, pal.accent_tint, 48);
        ui.heading(title)
            .w_fill()
            .text_align(cpui::Align::Center)
            .text_color(pal.ink);
        ui.text(hint)
            .w_fill()
            .text_align(cpui::Align::Center)
            .text_color(pal.muted);
    });
}
