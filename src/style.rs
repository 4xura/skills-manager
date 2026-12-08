use eframe::egui::{self, *};

pub const CONTROL_HEIGHT: f32 = 36.;

pub fn text_field(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text)
        .vertical_align(Align::Center)
        .margin(Margin::symmetric(10, 4))
        .min_size(vec2(0., CONTROL_HEIGHT))
}

/// Keep the disclosure indicator independent of the system's font coverage.
pub fn transfer_menu(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let id = ui.id().with("transfer-chevron");
    let trigger = Button::new("Transfer")
        .right_text(Atom::custom(id, vec2(12., 12.)))
        .atom_ui(ui);
    let popup = Popup::menu(&trigger.response).show(content);
    if let Some(rect) = trigger.rect(id) {
        let c = rect.center();
        let y = if popup.is_some() { -1. } else { 1. };
        ui.painter().add(Shape::line(
            vec![
                c + vec2(-4., -1.8 * y),
                c + vec2(0., 2.2 * y),
                c + vec2(4., -1.8 * y),
            ],
            Stroke::new(
                1.6_f32,
                ui.style().interact(&trigger.response).fg_stroke.color,
            ),
        ));
    }
}

pub fn rgb(n: u32) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}

pub fn category_pill(
    ui: &mut Ui,
    t: Theme,
    category: &crate::categories::Category,
    clear: bool,
) -> Response {
    let [r, g, b] = category.color;
    let color = Color32::from_rgb(r, g, b);
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(category.name.clone(), font, t.ink);
    let width =
        (galley.size().x + if clear { 48. } else { 28. }).min(ui.available_width().max(35.));
    let (rect, response) = ui.allocate_exact_size(vec2(width, 25.), Sense::click());
    let fill = t
        .panel
        .lerp_to_gamma(color, if response.hovered() { 0.25 } else { 0.14 });
    ui.painter().rect_filled(rect, 13., fill);
    ui.painter()
        .circle_filled(pos2(rect.left() + 10., rect.center().y), 3., color);
    let area = Rect::from_min_max(
        rect.min,
        pos2(rect.right() - if clear { 19. } else { 6. }, rect.bottom()),
    );
    ui.painter().with_clip_rect(area).galley(
        pos2(rect.left() + 18., rect.center().y - galley.size().y / 2.),
        galley,
        t.ink,
    );
    if clear {
        let c = pos2(rect.right() - 11., rect.center().y);
        for sign in [-1., 1.] {
            ui.painter().line_segment(
                [c + vec2(-3., sign * 3.), c + vec2(3., -sign * 3.)],
                Stroke::new(1.4_f32, t.muted),
            );
        }
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            13.,
            Stroke::new(1.4_f32, t.accent),
            StrokeKind::Inside,
        );
    }
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            format!(
                "{} {}",
                if clear { "Remove filter" } else { "Category" },
                category.name
            ),
        )
    });
    response.on_hover_cursor(CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub canvas: Color32,
    pub rail: Color32,
    pub panel: Color32,
    pub inset: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    pub selected: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub danger: Color32,
    pub light: bool,
}
impl Theme {
    pub fn new(light: bool) -> Self {
        let colors = if light {
            [
                0xf5f5f8, 0xeeeef3, 0xffffff, 0xf1f1f6, 0xd4d3df, 0x232331, 0x59596b, 0x6945a4,
                0xffffff, 0xe9e1f5, 0x176b52, 0x865611, 0x9c3854,
            ]
        } else {
            [
                0x131419, 0x191a21, 0x1d1e26, 0x24252f, 0x383946, 0xf1eff7, 0xaaa9bc, 0xc4abf4,
                0x241b35, 0x332d43, 0x8ad8b3, 0xe8c180, 0xf5a0b4,
            ]
        }
        .map(rgb);
        let [
            canvas,
            rail,
            panel,
            inset,
            line,
            ink,
            muted,
            accent,
            accent_ink,
            selected,
            good,
            warn,
            danger,
        ] = colors;
        Self {
            canvas,
            rail,
            panel,
            inset,
            line,
            ink,
            muted,
            accent,
            accent_ink,
            selected,
            good,
            warn,
            danger,
            light,
        }
    }
    pub fn apply(self, ctx: &Context) {
        let mut style = (*ctx.style()).clone();
        let mut v = if self.light {
            Visuals::light()
        } else {
            Visuals::dark()
        };
        v.panel_fill = self.canvas;
        v.window_fill = self.panel;
        v.extreme_bg_color = self.canvas;
        v.faint_bg_color = self.inset;
        v.override_text_color = Some(self.ink);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.line);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.muted);
        v.widgets.inactive.bg_fill = self.inset;
        v.widgets.inactive.weak_bg_fill = self.inset;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.line);
        v.widgets.hovered.bg_fill = self.selected;
        v.widgets.hovered.weak_bg_fill = self.selected;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent);
        v.widgets.active.bg_fill = self.selected;
        v.widgets.active.weak_bg_fill = self.selected;
        v.widgets.active.bg_stroke = Stroke::new(1.5_f32, self.accent);
        v.selection.bg_fill = self.selected;
        v.selection.stroke = Stroke::new(1.5_f32, self.accent);
        v.hyperlink_color = self.accent;
        v.error_fg_color = self.danger;
        v.warn_fg_color = self.warn;
        for widgets in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            widgets.corner_radius = CornerRadius::same(4);
        }
        style.visuals = v;
        style.spacing.item_spacing = vec2(8., 7.);
        style.spacing.button_padding = vec2(14., 8.);
        style.spacing.interact_size.y = CONTROL_HEIGHT;
        style.spacing.combo_height = 300.;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(12.));
        ctx.set_style(style);
    }
    pub fn frame(self) -> Frame {
        Frame::new()
            .fill(self.panel)
            .stroke(Stroke::new(1.0_f32, self.line))
            .corner_radius(10)
            .inner_margin(14)
    }
    pub fn primary(self, ui: &mut Ui, text: &str) -> Response {
        ui.add(
            Button::new(RichText::new(text).strong().color(self.accent_ink))
                .fill(self.accent)
                .stroke(Stroke::NONE)
                .corner_radius(6),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
    }
    pub fn caption(self, ui: &mut Ui, label: &str) -> Response {
        ui.label(
            RichText::new(label)
                .size(11.)
                .strong()
                .extra_letter_spacing(1.)
                .color(self.muted),
        )
    }
    pub fn sub(self, ui: &mut Ui, label: impl Into<String>) -> Response {
        ui.label(RichText::new(label).color(self.muted).size(13.))
    }
    pub fn badge(self, ui: &mut Ui, text: &str, color: Color32) {
        Frame::new()
            .fill(self.panel.lerp_to_gamma(color, 0.10))
            .corner_radius(5)
            .inner_margin(Margin::symmetric(7, 3))
            .show(ui, |ui| {
                ui.label(RichText::new(text).size(12.).strong().color(color));
            });
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Library,
    Installed,
    Updates,
    Folder,
    Settings,
    Layers,
    Screen,
    History,
    Search,
}

pub fn icon(painter: &Painter, rect: Rect, glyph: Icon, color: Color32) {
    let pt = |x: f32, y: f32| rect.min + vec2(x * rect.width() / 24., y * rect.height() / 24.);
    let stroke = Stroke::new((rect.width() / 14.).max(1.3), color);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(
            points.iter().map(|(x, y)| pt(*x, *y)).collect(),
            stroke,
        ))
    };
    let box_at = |x, y, w, h| {
        painter.rect_stroke(
            Rect::from_min_max(pt(x, y), pt(x + w, y + h)),
            2.,
            stroke,
            StrokeKind::Middle,
        )
    };
    match glyph {
        Icon::Layers => {
            line(&[(2., 8.), (12., 3.), (22., 8.), (12., 13.), (2., 8.)]);
            line(&[(2., 12.), (12., 17.), (22., 12.)]);
            line(&[(2., 16.), (12., 21.), (22., 16.)]);
        }
        Icon::Library => {
            for (x, y) in [(3., 3.), (14., 3.), (3., 14.), (14., 14.)] {
                box_at(x, y, 7., 7.);
            }
        }
        Icon::Installed => {
            box_at(3., 5., 18., 15.);
            line(&[(7.5, 12.), (10.5, 15.), (16.5, 9.)]);
        }
        Icon::Updates => {
            line(&[
                (3., 10.),
                (6., 5.),
                (12., 3.5),
                (18., 5.),
                (21., 9.),
                (21., 4.),
            ]);
            line(&[(21., 9.), (16., 9.)]);
            line(&[
                (21., 14.),
                (18., 19.),
                (12., 20.5),
                (6., 19.),
                (3., 15.),
                (3., 20.),
            ]);
            line(&[(3., 15.), (8., 15.)]);
        }
        Icon::Folder => {
            line(&[
                (2., 7.),
                (2., 5.),
                (9., 5.),
                (11., 8.),
                (21., 8.),
                (21., 19.),
                (2., 19.),
                (2., 7.),
            ]);
        }
        Icon::Settings => {
            for (y, x) in [(5., 8.), (12., 16.), (19., 10.)] {
                line(&[(3., y), (x - 2., y)]);
                painter.circle_stroke(pt(x, y), rect.width() / 12., stroke);
                line(&[(x + 2., y), (21., y)]);
            }
        }
        Icon::Screen => {
            box_at(2., 3., 20., 14.);
            line(&[(12., 18.), (12., 21.)]);
            line(&[(7., 21.), (17., 21.)]);
        }
        Icon::History => {
            painter.circle_stroke(pt(12., 12.), rect.width() * 0.39, stroke);
            line(&[(12., 6.), (12., 12.), (16., 15.)]);
        }
        Icon::Search => {
            painter.circle_stroke(pt(10., 10.), rect.width() * 0.26, stroke);
            line(&[(15., 15.), (21., 21.)]);
        }
    }
}

pub fn nav(
    ui: &mut Ui,
    t: Theme,
    glyph: Icon,
    title: &str,
    active: bool,
    compact: bool,
    count: Option<usize>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 37.), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active, title));
    if active || resp.hovered() || resp.has_focus() {
        ui.painter()
            .rect_filled(rect, 6., if active { t.selected } else { t.inset });
    }
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(rect, 6., Stroke::new(1.5_f32, t.accent), StrokeKind::Inside);
    }
    let c = if active { t.accent } else { t.muted };
    icon(
        ui.painter(),
        Rect::from_center_size(pos2(rect.left() + 19., rect.center().y), Vec2::splat(17.)),
        glyph,
        c,
    );
    if !compact {
        ui.painter().text(
            pos2(rect.left() + 38., rect.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(14.),
            if active { t.ink } else { t.muted },
        );
        if let Some(n) = count {
            ui.painter().text(
                pos2(rect.right() - 10., rect.center().y),
                Align2::RIGHT_CENTER,
                n.to_string(),
                FontId::monospace(11.5),
                c,
            );
        }
    }
    resp.on_hover_text(title)
        .on_hover_cursor(CursorIcon::PointingHand)
}

pub fn group(raw: &str) -> String {
    let s = raw
        .split_once('-')
        .filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit()))
        .map_or(raw, |(_, s)| s);
    if matches!(s, "btc" | "ctf" | "osint") {
        return s.to_ascii_uppercase();
    }
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

pub fn group_color(raw: &str, light: bool) -> Color32 {
    let palette = if light {
        [0x72559e, 0x287874, 0x91602e, 0x506ab0, 0xa24b75]
    } else {
        [0xc3a6ed, 0x81c9c1, 0xe6b781, 0x9eade6, 0xe39fbf]
    };
    rgb(palette[raw.bytes().fold(0usize, |n, b| n.wrapping_add(b as usize)) % palette.len()])
}

pub fn fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let paths: &[&str] = if cfg!(windows) {
        &["C:/Windows/Fonts/segoeui.ttf"]
    } else if cfg!(target_os = "macos") {
        &["/System/Library/Fonts/SFNS.ttf"]
    } else {
        &[
            "/usr/share/fonts/truetype/inter/InterVariable.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ]
    };
    if let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts
            .font_data
            .insert("system".into(), FontData::from_owned(bytes).into());
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .insert(0, "system".into());
    }
    let cjk: &[&str] = if cfg!(windows) {
        &["C:/Windows/Fonts/msyh.ttc", "C:/Windows/Fonts/simsun.ttc"]
    } else if cfg!(target_os = "macos") {
        &["/System/Library/Fonts/PingFang.ttc"]
    } else {
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        ]
    };
    if let Some(bytes) = cjk.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts
            .font_data
            .insert("cjk".into(), FontData::from_owned(bytes).into());
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.get_mut(&family).unwrap().push("cjk".into());
        }
    }
    ctx.set_fonts(fonts);
}

pub fn column_cell(row: Rect, width: f32, index: usize, columns: usize) -> Rect {
    Rect::from_min_size(
        pos2(row.right() - (columns - index) as f32 * width, row.top()),
        vec2(width, row.height()),
    )
}
pub fn toggle(
    ui: &mut Ui,
    t: Theme,
    rect: Rect,
    id: Id,
    state: Option<bool>,
    enabled: bool,
    label: String,
) -> Response {
    let response = ui.interact(
        rect,
        id,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| match state {
        Some(checked) => WidgetInfo::selected(WidgetType::Checkbox, enabled, checked, &label),
        None => WidgetInfo::labeled(WidgetType::Checkbox, enabled, &label),
    });
    let box_rect = Rect::from_center_size(rect.center(), Vec2::splat(17.));
    let border = match state {
        None => t.warn,
        Some(true) => t.accent,
        Some(false) if !enabled => t.line,
        Some(false) if response.hovered() || response.has_focus() => t.accent,
        Some(false) => t.muted,
    };
    let border = if !enabled && state != Some(false) {
        t.panel.lerp_to_gamma(border, 0.72)
    } else {
        border
    };
    let fill = match state {
        None => t.panel.lerp_to_gamma(t.warn, 0.10),
        Some(true) => border,
        Some(false) => t.inset,
    };
    ui.painter().rect(
        box_rect,
        4.,
        fill,
        Stroke::new(1.2_f32, border),
        StrokeKind::Inside,
    );
    let c = box_rect.center();
    if state == Some(true) {
        ui.painter().add(Shape::line(
            vec![c + vec2(-4., 0.), c + vec2(-1., 3.), c + vec2(4., -3.)],
            Stroke::new(1.75_f32, t.accent_ink),
        ));
    } else if state.is_none() {
        ui.painter().line_segment(
            [c + vec2(-4.5, 0.), c + vec2(4.5, 0.)],
            Stroke::new(2.0_f32, border),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            box_rect.expand(3.),
            5.,
            Stroke::new(1.3_f32, t.accent),
            StrokeKind::Inside,
        );
    }
    let response = response.on_hover_text(label);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}
