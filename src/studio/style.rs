use eframe::egui::*;
use std::sync::Arc;
pub const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}
pub const BG: Color32 = c(0x101419);
pub const PANEL: Color32 = c(0x161b22);
pub const TOP: Color32 = c(0x191f27);
pub const SOFT: Color32 = c(0x202730);
pub const LINE: Color32 = c(0x2a323c);
pub const BORDER: Color32 = c(0x37414d);
pub const DIM: Color32 = c(0x8391a2);
pub const MUTED: Color32 = c(0xa6b2c2);
pub const FG: Color32 = c(0xe4eaf1);
pub const ACC: Color32 = c(0x51e4bd);
pub const DARK: Color32 = c(0x0b2b26);
pub const TINT: Color32 = c(0x173731);
pub const BLUE: Color32 = c(0x84bbff);
pub const GOLD: Color32 = c(0xf7c37a);
pub const RED: Color32 = c(0xff9394);

pub fn font(s: f32) -> FontId {
    FontId::proportional(s)
}
pub fn bold(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("strong".into()))
}
pub fn mono(s: f32) -> FontId {
    FontId::monospace(s)
}
pub fn configure(ctx: &Context) {
    let texture = ctx.load_texture(
        "OxiginDB",
        ColorImage::from_rgba_unmultiplied([32, 32], &mark::raster(32)),
        TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(Id::new("mark"), texture));
    let mut fonts = FontDefinitions::default();
    let strong = FontFamily::Name("strong".into());
    fonts.families.insert(
        strong.clone(),
        fonts.families[&FontFamily::Proportional].clone(),
    );
    for (name, family) in [
        ("segoeui", FontFamily::Proportional),
        ("seguisb", strong),
        ("consola", FontFamily::Monospace),
    ] {
        let file = std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join("Fonts")
            .join(format!("{name}.ttf"));
        if let Ok(data) = std::fs::read(file) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(data)));
            fonts
                .families
                .get_mut(&family)
                .unwrap()
                .insert(0, name.into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(Visuals::dark());
    ctx.style_mut(|s| {
        s.text_styles.insert(TextStyle::Body, font(14.));
        s.text_styles.insert(TextStyle::Button, bold(14.));
        s.text_styles.insert(TextStyle::Monospace, mono(15.));
        s.visuals.window_fill = TOP;
        s.visuals.panel_fill = BG;
        s.visuals.override_text_color = Some(FG);
        s.visuals.selection.bg_fill = c(0x215359);
        s.visuals.selection.stroke = Stroke::new(1.5_f32, ACC);
        s.visuals.text_cursor.stroke = Stroke::new(1.8_f32, ACC);
        s.visuals.widgets.inactive.bg_fill = SOFT;
        s.visuals.widgets.inactive.weak_bg_fill = LINE;
        s.visuals.widgets.hovered.weak_bg_fill = BORDER;
        s.visuals.widgets.hovered.bg_stroke = Stroke::new(1_f32, DIM);
        s.visuals.widgets.active.bg_stroke = Stroke::new(1_f32, ACC);
        s.spacing.button_padding = vec2(13., 6.);
        s.spacing.item_spacing = vec2(6., 6.);
        s.spacing.scroll.bar_width = 7.;
    });
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(0.), h.max(0.)))
}
pub fn child(ui: &mut Ui, r: Rect, id: impl std::hash::Hash) -> Ui {
    let mut u = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    u.shrink_clip_rect(r);
    u
}
pub fn fill(ui: &Ui, r: Rect, col: Color32) {
    ui.painter().rect_filled(r, 0, col);
}
pub fn line(ui: &Ui, x: f32, y: f32, w: f32, h: f32) {
    ui.painter()
        .line_segment([pos2(x, y), pos2(x + w, y + h)], Stroke::new(1_f32, LINE));
}
pub fn label(ui: &Ui, x: f32, y: f32, txt: impl ToString, f: FontId, col: Color32) {
    ui.painter()
        .text(pos2(x, y), Align2::LEFT_CENTER, txt.to_string(), f, col);
}
pub fn end(ui: &Ui, x: f32, y: f32, txt: impl ToString, f: FontId, col: Color32) {
    ui.painter()
        .text(pos2(x, y), Align2::RIGHT_CENTER, txt.to_string(), f, col);
}
pub fn middle(ui: &Ui, r: Rect, txt: impl ToString, f: FontId, col: Color32) {
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, txt.to_string(), f, col);
}
pub fn ellipsis(ui: &Ui, r: Rect, t: &str, f: FontId, col: Color32) {
    if r.width() < 1. {
        return;
    }
    let mut job = text::LayoutJob::simple_singleline(t.chars().take(512).collect(), f, col);
    job.wrap.max_width = r.width();
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(r.left(), r.center().y - galley.size().y * 0.5),
        galley,
        col,
    );
}
pub fn hit(ui: &Ui, r: Rect, id: impl std::hash::Hash) -> Response {
    ui.interact(r, ui.id().with(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
pub enum Icon {
    Database,
    Table,
    Plus,
    Down,
    Right,
    Close,
    Folder,
    Save,
    Copy,
    Search,
    Key,
    Time,
    Play,
    Plan,
    Download,
    Code,
    Chart,
    Help,
    Up,
    Sidebar,
    Check,
    Hash,
    Text,
    Calendar,
    Dot,
    File,
    Expand,
    Shrink,
    Filter,
    Trash,
}
pub fn icon(ui: &Ui, x: f32, y: f32, i: Icon, col: Color32) {
    let p = ui.painter();
    let s = Stroke::new(1.45_f32, col);
    let at = |a: f32, b: f32| pos2(x + a, y + b);
    let path = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|(a, b)| at(*a, *b)).collect(),
            s,
        ));
    };
    let ln = |a, b, c, d| {
        p.line_segment([at(a, b), at(c, d)], s);
    };
    let frame = |a, b, w, h| {
        p.rect_stroke(rect(x + a, y + b, w, h), 2.0, s, StrokeKind::Middle);
    };
    match i {
        Icon::Database => {
            p.add(Shape::ellipse_stroke(at(0., -5.), vec2(6.7, 2.7), s));
            for h in [0., 5.] {
                path(&[
                    (-6.7, h - 5.),
                    (-6.7, h),
                    (-5.4, h + 1.6),
                    (-2., h + 2.6),
                    (2., h + 2.6),
                    (5.4, h + 1.6),
                    (6.7, h),
                    (6.7, h - 5.),
                ]);
            }
        }
        Icon::Table => {
            frame(-7., -6., 14., 12.);
            ln(-7., -1.6, 7., -1.6);
            ln(-2., -1.6, -2., 6.);
        }
        Icon::Plus => {
            ln(-6., 0., 6., 0.);
            ln(0., -6., 0., 6.);
        }
        Icon::Close => {
            ln(-4., -4., 4., 4.);
            ln(-4., 4., 4., -4.);
        }
        Icon::Down => path(&[(-4., -2.), (0., 2.), (4., -2.)]),
        Icon::Right => path(&[(-2., -4.), (2., 0.), (-2., 4.)]),
        Icon::Up => path(&[(-4., 2.), (0., -2.), (4., 2.)]),
        Icon::Folder => path(&[
            (-7., 5.),
            (-7., -6.),
            (-2., -6.),
            (0., -4.),
            (7., -4.),
            (7., 5.),
            (-7., 5.),
            (-7., -1.),
            (7., -1.),
        ]),
        Icon::Save => {
            path(&[
                (-6., -7.),
                (3., -7.),
                (6., -4.),
                (6., 7.),
                (-6., 7.),
                (-6., -7.),
            ]);
            frame(-3., 1., 6., 6.);
            ln(-3., -4., 1., -4.);
        }
        Icon::Copy => {
            frame(-3., -3., 10., 10.);
            path(&[(-6., 3.), (-7., 3.), (-7., -7.), (3., -7.), (3., -6.)]);
        }
        Icon::Search => {
            p.circle_stroke(at(-1.5, -1.5), 5.5, s);
            ln(2.5, 2.5, 6.5, 6.5);
        }
        Icon::Key => {
            p.circle_stroke(at(3., -3.), 3.8, s);
            ln(0., 0., -6., 6.);
            ln(-6., 6., -4., 8.);
            ln(-4., 4., -2., 6.);
        }
        Icon::Time => {
            p.circle_stroke(at(0., 0.), 6.8, s);
            path(&[(0., -4.), (0., 0.), (3., 2.)]);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(-4.5, -6.), at(6., 0.), at(-4.5, 6.)],
                col,
                Stroke::NONE,
            ));
        }
        Icon::Plan => {
            frame(-7., -7., 5., 5.);
            frame(2., 2., 5., 5.);
            path(&[(-4.5, -2.), (-4.5, 4.5), (2., 4.5)]);
        }
        Icon::Download => {
            ln(0., -7., 0., 2.);
            path(&[(-4., -1.), (0., 3.), (4., -1.)]);
            path(&[(-7., 3.), (-7., 7.), (7., 7.), (7., 3.)]);
        }
        Icon::Code => {
            path(&[(-4., -4.), (-8., 0.), (-4., 4.)]);
            path(&[(4., -4.), (8., 0.), (4., 4.)]);
            ln(-1.5, 6., 1.5, -6.);
        }
        Icon::Chart => {
            for (a, b) in [(-5., 0.), (0., -6.), (5., -3.)] {
                p.rect_filled(rect(x + a - 1.4, y + b, 2.8, 6. - b), 1., col);
            }
        }
        Icon::Help => {
            p.circle_stroke(at(0., 0.), 7.3, s);
            path(&[
                (-2., -2.5),
                (-1., -4.),
                (1., -4.),
                (2., -3.),
                (2., -1.),
                (0., 0.5),
                (0., 1.),
            ]);
            p.circle_filled(at(0., 4.), 0.95, col);
        }
        Icon::Sidebar => {
            frame(-7., -6., 14., 12.);
            ln(-2., -6., -2., 6.);
        }
        Icon::Check => path(&[(-6., 0.), (-2., 4.), (6., -4.)]),
        Icon::Hash => {
            for a in [-2.4, 2.4] {
                ln(a + 1., -5.5, a - 1., 5.5);
                ln(-5., a, 5., a);
            }
        }
        Icon::Text => {
            ln(-5., -5., 5., -5.);
            ln(0., -5., 0., 5.);
            ln(-2., 5., 2., 5.);
        }
        Icon::Calendar => {
            frame(-6., -5., 12., 11.);
            ln(-6., -1., 6., -1.);
            for a in [-3., 3.] {
                ln(a, -7., a, -4.);
            }
        }
        Icon::Dot => {
            p.circle_filled(at(0., 0.), 3.5, col);
        }
        Icon::File => {
            path(&[
                (-5., -7.),
                (1., -7.),
                (5., -3.),
                (5., 7.),
                (-5., 7.),
                (-5., -7.),
            ]);
            ln(-2., 0., 2., 0.);
            ln(-2., 3., 1., 3.);
        }
        Icon::Expand | Icon::Shrink => {
            for (a, b) in [(1., 1.), (-1., -1.), (1., -1.), (-1., 1.)] {
                let (f, g) = if matches!(i, Icon::Expand) {
                    (6., 2.)
                } else {
                    (2., 6.)
                };
                path(&[(a * g, b * f), (a * f, b * f), (a * f, b * g)]);
            }
        }
        Icon::Trash => {
            ln(-7., -4., 7., -4.);
            path(&[(-5., -4.), (-4., 7.), (4., 7.), (5., -4.)]);
            path(&[(-2.5, -4.), (-2.5, -7.), (2.5, -7.), (2.5, -4.)]);
            for a in [-1.6, 1.6] {
                ln(a, -1., a, 4.);
            }
        }
        Icon::Filter => {
            ln(-7., -4., 7., -4.);
            ln(-4., 0., 4., 0.);
            ln(-1.5, 4., 1.5, 4.);
        }
    }
}

pub fn tool(ui: &Ui, r: Rect, key: impl std::hash::Hash, i: Icon, title: &str, hint: &str) -> bool {
    let resp = hit(ui, r, key);
    let hovered = resp.hovered() || resp.has_focus();
    if hovered {
        ui.painter().rect_filled(
            r,
            6.,
            if resp.is_pointer_button_down_on() {
                BORDER
            } else {
                LINE
            },
        );
    }
    let col = if hovered { Color32::WHITE } else { MUTED };
    icon(
        ui,
        if title.is_empty() {
            r.center().x
        } else {
            r.left() + 16.
        },
        r.center().y,
        i,
        col,
    );
    if !title.is_empty() {
        label(ui, r.left() + 32., r.center().y, title, bold(13.5), col);
    }
    resp.on_hover_text(hint).clicked()
}

#[path = "../../assets/mark.rs"]
mod mark;
pub fn logo(ui: &Ui, x: f32, y: f32) {
    let texture = ui
        .ctx()
        .data(|d| d.get_temp::<TextureHandle>(Id::new("mark")));
    if let Some(texture) = texture {
        ui.painter().image(
            texture.id(),
            rect(x, y, 32., 32.),
            rect(0., 0., 1., 1.),
            Color32::WHITE,
        );
    }
}
pub fn app_icon() -> IconData {
    IconData {
        rgba: mark::raster(128),
        width: 128,
        height: 128,
    }
}
