use cpui::{Color, FillRule, IconName, Painter, Path, Rect, Theme, Ui};

pub(super) const INK: Color = Color::hex(0x1b302a);
pub(super) const MUTED: Color = Color::hex(0x61726a);
pub(super) const GREEN: Color = Color::hex(0x195c48);
pub(super) const LINE: Color = Color::hex(0xd9e1d9);
pub(super) const SURFACE: Color = Color::hex(0xfffffd);
pub(super) const PALE: Color = Color::hex(0xe8f1e8);
pub(super) const PAPER: Color = Color::hex(0xf5f6f1);
pub(super) const FOREST: Color = Color::hex(0x163d32);
pub(super) const MINT: Color = Color::hex(0xbde7af);
pub(super) const BLUE: Color = Color::hex(0x4b718f);
pub(super) const OCHRE: Color = Color::hex(0x93672a);

pub(super) fn theme() -> Theme {
    let mut t = Theme::light()
        .with_accent(GREEN)
        .with_font_size(14.0)
        .with_radius(8.0);
    t.background = PAPER;
    t.foreground = INK;
    t.muted_foreground = MUTED;
    t.surface = SURFACE;
    t.border = LINE;
    t.border_strong = Color::hex(0xacb9b0);
    t.muted = PALE;
    t.secondary = Color::hex(0xe4eae2);
    t.secondary_foreground = INK;
    t.row_height = 38.0;
    t.control_height = 36.0;
    t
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

pub(super) fn mark(ui: &mut Ui<'_>) {
    static ICON: std::sync::OnceLock<cpui::Bitmap> = std::sync::OnceLock::new();
    let icon = ICON.get_or_init(|| {
        cpui::Bitmap::from_png(include_bytes!("../../assets/macos/Sweeper-128.png"))
            .expect("bundled Sweeper icon")
    });
    ui.image(icon).size(42, 42);
}

pub(super) fn tile(ui: &mut Ui<'_>, icon: IconName, color: Color, background: Color, size: i32) {
    ui.column()
        .size(size, size)
        .center()
        .rounded(10)
        .bg(background)
        .children(|ui| {
            ui.icon(icon).size(19).text_color(color);
        });
}

// Exploded view of the three storage layers, drawn at native display resolution.
pub(super) fn storage_illustration(ui: &mut Ui<'_>) {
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
            p.line((122., y + 42.), (130., y + 39.), 1.6, FOREST);
            p.line((133., y + 38.), (138., y + 36.), 1.6, FOREST);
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
            FOREST,
        );
    });
}

pub(super) fn empty(ui: &mut Ui<'_>, icon: IconName, title: &str, hint: &str) {
    ui.column().fill().center().gap(12).children(|ui| {
        tile(ui, icon, GREEN, PALE, 48);
        ui.heading(title);
        ui.text(hint).muted();
    });
}
