use egui::epaint::PathShape;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};
use serde::{Deserialize, Serialize};

/// Spacing scale tokens (4px base grid matching Fluent 2).
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_2XL: f32 = 24.0;
pub const SPACE_3XL: f32 = 32.0;

/// Corner radius scale tokens (2-4 px max for architectural restraint).
pub const RADIUS_XS: f32 = 2.0;
pub const RADIUS_SM: f32 = 2.0;
pub const RADIUS_MD: f32 = 4.0;
pub const RADIUS_LG: f32 = 4.0;
pub const RADIUS_PILL: f32 = 4.0;

/// Typography size tokens (strict 11 / 13 / 15 / 28 px scale + 12 px mono).
pub const FONT_HERO: f32 = 28.0;
pub const FONT_METRIC: f32 = 28.0;
pub const FONT_HEADING: f32 = 15.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_LABEL: f32 = 11.0;
pub const FONT_MONO: f32 = 12.0;

/// Custom font family name for medium-weight UI sans (`IBM Plex Sans Medium`).
pub const FONT_FAMILY_UI_MEDIUM: &str = "ui_medium";
/// Custom font family name for medium-weight monospace (`JetBrains Mono Medium`).
pub const FONT_FAMILY_MONO_MEDIUM: &str = "mono_medium";

/// Convenience constructor for a medium-weight UI sans `FontId`.
pub fn ui_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_UI_MEDIUM.into()))
}

/// Convenience constructor for a medium-weight monospace `FontId`.
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_FAMILY_MONO_MEDIUM.into()))
}

/// User-selectable color theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

impl std::fmt::Display for ThemeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dark => write!(f, "Dark"),
            Self::Light => write!(f, "Light"),
            Self::System => write!(f, "System"),
        }
    }
}

/// Resolved semantic color palette for the active theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub is_dark: bool,
    pub bg_base: Color32,
    pub bg_sidebar: Color32,
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub accent_muted: Color32,
    pub accent_on_fill: Color32,
    pub health_green: Color32,
    pub health_green_fill: Color32,
    pub health_amber: Color32,
    pub health_red: Color32,
    pub health_red_fill: Color32,
}

impl Theme {
    /// Returns the dark charcoal + bone-white + ember/amber theme palette.
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            bg_sidebar: Color32::from_rgb(19, 20, 23),    // #131417
            bg_base: Color32::from_rgb(22, 23, 26),       // #16171A
            bg_surface: Color32::from_rgb(30, 32, 35),    // #1E2023
            bg_elevated: Color32::from_rgb(36, 39, 43),   // #24272B
            border_subtle: Color32::from_rgb(43, 46, 51), // #2B2E33
            border_strong: Color32::from_rgb(58, 62, 69), // #3A3E45
            text_primary: Color32::from_rgb(230, 225, 214), // #E6E1D6
            text_secondary: Color32::from_rgb(155, 152, 144), // #9B9890
            text_muted: Color32::from_rgb(138, 135, 128), // #8A8780 (AA >= 4.5:1 on #1E2023)
            accent: Color32::from_rgb(201, 130, 43),      // #C9822B
            accent_text: Color32::from_rgb(216, 146, 56), // #D89238
            accent_muted: Color32::from_rgb(46, 34, 20),  // #2E2214
            accent_on_fill: Color32::from_rgb(19, 20, 23), // #131417
            health_green: Color32::from_rgb(123, 168, 128), // #7BA880
            health_green_fill: Color32::from_rgb(94, 139, 99), // #5E8B63
            health_amber: Color32::from_rgb(201, 130, 43), // #C9822B
            health_red: Color32::from_rgb(212, 102, 89),  // #D46659
            health_red_fill: Color32::from_rgb(184, 74, 62), // #B84A3E
        }
    }

    /// Returns a muted warm off-white paper light theme matching the dark theme's restraint.
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            bg_sidebar: Color32::from_rgb(239, 236, 229), // #EFECE5
            bg_base: Color32::from_rgb(245, 242, 236),    // #F5F2EC
            bg_surface: Color32::from_rgb(251, 250, 247), // #FBFAF7
            bg_elevated: Color32::from_rgb(234, 230, 221), // #EAE6DD
            border_subtle: Color32::from_rgb(215, 210, 200), // #D7D2C8
            border_strong: Color32::from_rgb(184, 178, 166), // #B8B2A6
            text_primary: Color32::from_rgb(28, 27, 24),  // #1C1B18
            text_secondary: Color32::from_rgb(84, 80, 73), // #545049
            text_muted: Color32::from_rgb(107, 103, 94),  // #6B675E
            accent: Color32::from_rgb(166, 104, 27),      // #A6681B
            accent_text: Color32::from_rgb(143, 87, 18),  // #8F5712
            accent_muted: Color32::from_rgb(239, 227, 210), // #EFE3D2
            accent_on_fill: Color32::from_rgb(251, 250, 247), // #FBFAF7
            health_green: Color32::from_rgb(59, 107, 66), // #3B6B42
            health_green_fill: Color32::from_rgb(78, 127, 85), // #4E7F55
            health_amber: Color32::from_rgb(158, 99, 25), // #9E6319
            health_red: Color32::from_rgb(158, 58, 47),   // #9E3A2F
            health_red_fill: Color32::from_rgb(184, 74, 62), // #B84A3E
        }
    }

    /// Returns the semantic health text color for a given wear percentage
    /// (`<50` green, `50..80` amber, `>=80` red).
    pub fn health_color(&self, wear_pct: u8) -> Color32 {
        if wear_pct < 50 {
            self.health_green
        } else if wear_pct < 80 {
            self.health_amber
        } else {
            self.health_red
        }
    }

    /// Returns the semantic health graphical fill color for bars, ticks, and dots.
    pub fn health_fill_color(&self, wear_pct: u8) -> Color32 {
        if wear_pct < 50 {
            self.health_green_fill
        } else if wear_pct < 80 {
            self.health_amber
        } else {
            self.health_red_fill
        }
    }
}

/// Resolves a `ThemeMode` into a concrete `Theme` and applies flat `egui::Style` / `egui::Visuals`
/// with 1px hairline borders, 2-4 px corners, and zero drop shadows.
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> Theme {
    let use_dark = match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => !matches!(ctx.system_theme(), Some(egui::Theme::Light)),
    };

    let theme = if use_dark {
        Theme::dark()
    } else {
        Theme::light()
    };

    let mut visuals = if use_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.dark_mode = use_dark;
    visuals.override_text_color = Some(theme.text_primary);
    visuals.panel_fill = theme.bg_base;
    visuals.window_fill = theme.bg_surface;
    visuals.extreme_bg_color = theme.bg_sidebar;
    visuals.faint_bg_color = theme.bg_surface;
    visuals.code_bg_color = theme.bg_surface;

    visuals.window_corner_radius = CornerRadius::same(RADIUS_MD as u8);
    visuals.window_stroke = Stroke::new(1.0, theme.border_subtle);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_MD as u8);

    visuals.selection.bg_fill = theme.accent_muted;
    visuals.selection.stroke = Stroke::new(1.0, theme.accent);

    visuals.widgets.noninteractive.bg_fill = theme.bg_surface;
    visuals.widgets.noninteractive.weak_bg_fill = theme.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, theme.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, theme.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_SM as u8);

    visuals.widgets.inactive.bg_fill = theme.bg_surface;
    visuals.widgets.inactive.weak_bg_fill = theme.bg_surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, theme.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, theme.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_SM as u8);

    visuals.widgets.hovered.bg_fill = theme.bg_elevated;
    visuals.widgets.hovered.weak_bg_fill = theme.bg_elevated;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, theme.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, theme.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_SM as u8);

    visuals.widgets.active.bg_fill = theme.accent_muted;
    visuals.widgets.active.weak_bg_fill = theme.accent_muted;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, theme.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, theme.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS_SM as u8);

    visuals.widgets.open.bg_fill = theme.bg_elevated;
    visuals.widgets.open.weak_bg_fill = theme.bg_elevated;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, theme.border_strong);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, theme.text_primary);
    visuals.widgets.open.corner_radius = CornerRadius::same(RADIUS_SM as u8);

    // Strictly flat UI: no drop shadows beyond 1px hairline borders.
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;

    let egui_theme = if use_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(egui_theme);

    let mut style = (*ctx.style_of(egui_theme)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(SPACE_SM, SPACE_SM);
    style.spacing.button_padding = Vec2::new(SPACE_MD, SPACE_XS);
    style.spacing.window_margin = egui::Margin::same(SPACE_LG as i8);
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(FONT_HEADING, FontFamily::Name(FONT_FAMILY_UI_MEDIUM.into())),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(FONT_BODY, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(FONT_BODY, FontFamily::Name(FONT_FAMILY_UI_MEDIUM.into())),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(FONT_LABEL, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(FONT_MONO, FontFamily::Monospace),
    );

    ctx.set_style_of(egui_theme, style);
    theme
}

/// Embeds OFL-licensed `IBM Plex Sans` (Regular + Medium) and `JetBrains Mono` (Regular + Medium)
/// directly into the binary via `include_bytes!` for crisp, consistent cross-machine rendering.
///
/// Leaves `egui`'s built-in fonts appended as fallbacks. Respects OS DPI scaling
/// (`pixels_per_point`) without overriding it.
pub fn configure_fonts(ctx: &egui::Context) {
    const IBM_PLEX_SANS_REGULAR: &[u8] =
        include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf");
    const IBM_PLEX_SANS_MEDIUM: &[u8] =
        include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf");
    const JETBRAINS_MONO_REGULAR: &[u8] =
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
    const JETBRAINS_MONO_MEDIUM: &[u8] =
        include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf");

    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "estus_ui".to_string(),
        FontData::from_static(IBM_PLEX_SANS_REGULAR).into(),
    );
    fonts.font_data.insert(
        "estus_ui_medium".to_string(),
        FontData::from_static(IBM_PLEX_SANS_MEDIUM).into(),
    );
    fonts.font_data.insert(
        "estus_mono".to_string(),
        FontData::from_static(JETBRAINS_MONO_REGULAR).into(),
    );
    fonts.font_data.insert(
        "estus_mono_medium".to_string(),
        FontData::from_static(JETBRAINS_MONO_MEDIUM).into(),
    );

    let prop_fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "estus_ui".to_string());

    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "estus_mono".to_string());

    let mut ui_med_family = vec!["estus_ui_medium".to_string(), "estus_ui".to_string()];
    ui_med_family.extend(prop_fallbacks);
    fonts
        .families
        .insert(FontFamily::Name(FONT_FAMILY_UI_MEDIUM.into()), ui_med_family);

    let mut mono_med_family = vec!["estus_mono_medium".to_string(), "estus_mono".to_string()];
    mono_med_family.extend(mono_fallbacks);
    fonts.families.insert(
        FontFamily::Name(FONT_FAMILY_MONO_MEDIUM.into()),
        mono_med_family,
    );

    ctx.set_fonts(fonts);
}

/// Crisp geometric vector icons rendered via `egui::Painter` (zero Unicode emojis).
///
/// Note: `egui-phosphor` 0.15 targets `egui ^0.38` and 0.14 targets `egui ^0.36`,
/// skipping `egui 0.37`. Vector `AppIcon` painting avoids dependency mismatch,
/// keeps zero tofu boxes, and adds zero font bloat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIcon {
    DriveAll,
    DriveNvme,
    DriveSata,
    Dashboard,
    Processes,
    Settings,
    Diagnostics,
    Refresh,
    Rescan,
    Folder,
    Search,
    Pencil,
    Check,
    Close,
    Warning,
    ChevronLeft,
    ChevronRight,
    Export,
    Sun,
    Moon,
    Monitor,
    Flame,
}

/// Paints a crisp 1px-style geometric vector icon inside `rect`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: AppIcon, color: Color32) {
    let size = rect.size().min_elem();
    if size <= 1.0 {
        return;
    }
    let c = rect.center();
    let r = size * 0.4;
    let sw = (size * 0.09).clamp(1.0, 1.6);
    let stroke = Stroke::new(sw, color);

    match icon {
        AppIcon::DriveAll => {
            let top = Rect::from_center_size(
                Pos2::new(c.x, c.y - r * 0.45),
                Vec2::new(r * 1.7, r * 0.65),
            );
            let bot = Rect::from_center_size(
                Pos2::new(c.x, c.y + r * 0.45),
                Vec2::new(r * 1.7, r * 0.65),
            );
            painter.rect_stroke(top, CornerRadius::same(1), stroke, StrokeKind::Inside);
            painter.rect_stroke(bot, CornerRadius::same(1), stroke, StrokeKind::Inside);
            painter.circle_filled(
                Pos2::new(top.right() - r * 0.35, top.center().y),
                sw * 0.75,
                color,
            );
            painter.circle_filled(
                Pos2::new(bot.right() - r * 0.35, bot.center().y),
                sw * 0.75,
                color,
            );
        }
        AppIcon::DriveNvme => {
            let body = Rect::from_center_size(c, Vec2::new(r * 1.8, r * 0.95));
            painter.rect_stroke(body, CornerRadius::same(1), stroke, StrokeKind::Inside);
            let chip = Rect::from_center_size(
                Pos2::new(c.x - r * 0.25, c.y),
                Vec2::new(r * 0.6, r * 0.45),
            );
            painter.rect_filled(chip, CornerRadius::same(1), color);
            painter.line_segment(
                [
                    Pos2::new(body.right() - r * 0.35, body.top()),
                    Pos2::new(body.right() - r * 0.35, body.bottom()),
                ],
                stroke,
            );
        }
        AppIcon::DriveSata => {
            let body = Rect::from_center_size(c, Vec2::new(r * 1.4, r * 1.75));
            painter.rect_stroke(body, CornerRadius::same(1), stroke, StrokeKind::Inside);
            painter.circle_stroke(Pos2::new(c.x, c.y - r * 0.2), r * 0.38, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.35, c.y + r * 0.55),
                    Pos2::new(c.x + r * 0.35, c.y + r * 0.55),
                ],
                stroke,
            );
        }
        AppIcon::Dashboard => {
            let gap = r * 0.18;
            let cell = r * 0.72;
            let offsets = [
                Vec2::new(-gap - cell * 0.5, -gap - cell * 0.5),
                Vec2::new(gap + cell * 0.5, -gap - cell * 0.5),
                Vec2::new(-gap - cell * 0.5, gap + cell * 0.5),
                Vec2::new(gap + cell * 0.5, gap + cell * 0.5),
            ];
            for off in offsets {
                let tile = Rect::from_center_size(c + off, Vec2::splat(cell));
                painter.rect_stroke(tile, CornerRadius::same(1), stroke, StrokeKind::Inside);
            }
        }
        AppIcon::Processes => {
            let pts = [
                Pos2::new(c.x - r, c.y + r * 0.1),
                Pos2::new(c.x - r * 0.45, c.y + r * 0.1),
                Pos2::new(c.x - r * 0.15, c.y - r * 0.75),
                Pos2::new(c.x + r * 0.25, c.y + r * 0.75),
                Pos2::new(c.x + r * 0.55, c.y - r * 0.1),
                Pos2::new(c.x + r, c.y - r * 0.1),
            ];
            painter.add(Shape::Path(PathShape::line(pts.to_vec(), stroke)));
        }
        AppIcon::Settings => {
            painter.circle_stroke(c, r * 0.52, stroke);
            for i in 0..6 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_3;
                let dir = Vec2::new(angle.cos(), angle.sin());
                painter.line_segment([c + dir * (r * 0.65), c + dir * (r * 0.98)], stroke);
            }
        }
        AppIcon::Diagnostics => {
            let box_rect = Rect::from_center_size(c, Vec2::new(r * 1.75, r * 1.55));
            painter.rect_stroke(box_rect, CornerRadius::same(1), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y - r * 0.2),
                    Pos2::new(c.x - r * 0.15, c.y + r * 0.05),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y + r * 0.3),
                    Pos2::new(c.x - r * 0.15, c.y + r * 0.05),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.05, c.y + r * 0.3),
                    Pos2::new(c.x + r * 0.5, c.y + r * 0.3),
                ],
                stroke,
            );
        }
        AppIcon::Refresh | AppIcon::Rescan => {
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let t = (i as f32) / 16.0;
                    let angle = -0.3 + t * std::f32::consts::PI * 1.55;
                    c + Vec2::new(angle.cos(), angle.sin()) * (r * 0.8)
                })
                .collect();
            if let Some(&end) = pts.last() {
                painter.add(Shape::Path(PathShape::line(pts, stroke)));
                painter.line_segment([end, end + Vec2::new(-r * 0.35, -r * 0.15)], stroke);
                painter.line_segment([end, end + Vec2::new(r * 0.1, -r * 0.38)], stroke);
            }
        }
        AppIcon::Folder => {
            let pts = [
                Pos2::new(c.x - r * 0.9, c.y - r * 0.65),
                Pos2::new(c.x - r * 0.25, c.y - r * 0.65),
                Pos2::new(c.x - r * 0.05, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.9, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.9, c.y + r * 0.65),
                Pos2::new(c.x - r * 0.9, c.y + r * 0.65),
            ];
            painter.add(Shape::Path(PathShape::closed_line(pts.to_vec(), stroke)));
        }
        AppIcon::Search => {
            let center = Pos2::new(c.x - r * 0.18, c.y - r * 0.18);
            painter.circle_stroke(center, r * 0.58, stroke);
            painter.line_segment(
                [
                    center + Vec2::splat(r * 0.42),
                    Pos2::new(c.x + r * 0.85, c.y + r * 0.85),
                ],
                stroke,
            );
        }
        AppIcon::Pencil => {
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.75),
                    Pos2::new(c.x + r * 0.55, c.y - r * 0.55),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.3, c.y - r * 0.8),
                    Pos2::new(c.x + r * 0.8, c.y - r * 0.3),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.75),
                    Pos2::new(c.x - r * 0.9, c.y + r * 0.9),
                ],
                stroke,
            );
        }
        AppIcon::Check => {
            let pts = [
                Pos2::new(c.x - r * 0.75, c.y + r * 0.05),
                Pos2::new(c.x - r * 0.15, c.y + r * 0.65),
                Pos2::new(c.x + r * 0.8, c.y - r * 0.55),
            ];
            painter.add(Shape::Path(PathShape::line(pts.to_vec(), stroke)));
        }
        AppIcon::Close => {
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.7, c.y - r * 0.7),
                    Pos2::new(c.x + r * 0.7, c.y + r * 0.7),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.7, c.y - r * 0.7),
                    Pos2::new(c.x - r * 0.7, c.y + r * 0.7),
                ],
                stroke,
            );
        }
        AppIcon::Warning => {
            let pts = [
                Pos2::new(c.x, c.y - r * 0.85),
                Pos2::new(c.x + r * 0.9, c.y + r * 0.75),
                Pos2::new(c.x - r * 0.9, c.y + r * 0.75),
            ];
            painter.add(Shape::Path(PathShape::closed_line(pts.to_vec(), stroke)));
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.28),
                    Pos2::new(c.x, c.y + r * 0.25),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.5), sw * 0.75, color);
        }
        AppIcon::ChevronLeft => {
            let pts = [
                Pos2::new(c.x + r * 0.35, c.y - r * 0.7),
                Pos2::new(c.x - r * 0.35, c.y),
                Pos2::new(c.x + r * 0.35, c.y + r * 0.7),
            ];
            painter.add(Shape::Path(PathShape::line(pts.to_vec(), stroke)));
        }
        AppIcon::ChevronRight => {
            let pts = [
                Pos2::new(c.x - r * 0.35, c.y - r * 0.7),
                Pos2::new(c.x + r * 0.35, c.y),
                Pos2::new(c.x - r * 0.35, c.y + r * 0.7),
            ];
            painter.add(Shape::Path(PathShape::line(pts.to_vec(), stroke)));
        }
        AppIcon::Export => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + r * 0.3),
                    Pos2::new(c.x, c.y - r * 0.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.4, c.y - r * 0.4),
                    Pos2::new(c.x, c.y - r * 0.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.4, c.y - r * 0.4),
                    Pos2::new(c.x, c.y - r * 0.8),
                ],
                stroke,
            );
            let tray = [
                Pos2::new(c.x - r * 0.85, c.y + r * 0.3),
                Pos2::new(c.x - r * 0.85, c.y + r * 0.8),
                Pos2::new(c.x + r * 0.85, c.y + r * 0.8),
                Pos2::new(c.x + r * 0.85, c.y + r * 0.3),
            ];
            painter.add(Shape::Path(PathShape::line(tray.to_vec(), stroke)));
        }
        AppIcon::Sun => {
            painter.circle_stroke(c, r * 0.42, stroke);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let dir = Vec2::new(angle.cos(), angle.sin());
                painter.line_segment([c + dir * (r * 0.65), c + dir * (r * 0.95)], stroke);
            }
        }
        AppIcon::Moon => {
            let pts: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let t = (i as f32) / 16.0;
                    let angle = 0.4 + t * std::f32::consts::PI * 1.35;
                    c + Vec2::new(angle.cos(), angle.sin()) * (r * 0.78)
                })
                .collect();
            painter.add(Shape::Path(PathShape::line(pts, stroke)));
        }
        AppIcon::Monitor => {
            let screen = Rect::from_center_size(
                Pos2::new(c.x, c.y - r * 0.15),
                Vec2::new(r * 1.8, r * 1.2),
            );
            painter.rect_stroke(screen, CornerRadius::same(1), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x, screen.bottom()),
                    Pos2::new(c.x, c.y + r * 0.78),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y + r * 0.78),
                    Pos2::new(c.x + r * 0.45, c.y + r * 0.78),
                ],
                stroke,
            );
        }
        AppIcon::Flame => {
            let pts = [
                Pos2::new(c.x, c.y - r * 0.95),
                Pos2::new(c.x + r * 0.65, c.y + r * 0.05),
                Pos2::new(c.x + r * 0.45, c.y + r * 0.75),
                Pos2::new(c.x, c.y + r * 0.92),
                Pos2::new(c.x - r * 0.45, c.y + r * 0.75),
                Pos2::new(c.x - r * 0.65, c.y + r * 0.05),
            ];
            painter.add(Shape::Path(PathShape::closed_line(pts.to_vec(), stroke)));
            let inner = [
                Pos2::new(c.x, c.y - r * 0.15),
                Pos2::new(c.x + r * 0.25, c.y + r * 0.35),
                Pos2::new(c.x, c.y + r * 0.65),
                Pos2::new(c.x - r * 0.25, c.y + r * 0.35),
            ];
            painter.add(Shape::Path(PathShape::closed_line(inner.to_vec(), stroke)));
        }
    }
}

/// Renders a flat surface container with 1px hairline border and `RADIUS_LG` (4px) corners.
pub fn card(ui: &mut Ui, theme: &Theme, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_LG as u8))
        .inner_margin(egui::Margin::same(SPACE_LG as i8))
        .show(ui, add_contents);
}

/// Renders a compact flat stat tile with label, monospace metric value, subtext, and optional bar.
pub fn stat_tile(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    value: &str,
    subtext: &str,
    accent_color: Color32,
    progress: Option<f32>,
) {
    egui::Frame::new()
        .fill(theme.bg_surface)
        .stroke(Stroke::new(1.0, theme.border_subtle))
        .corner_radius(CornerRadius::same(RADIUS_MD as u8))
        .inner_margin(egui::Margin::same(SPACE_MD as i8))
        .show(ui, |ui| {
            ui.set_min_width(140.0);
            ui.label(
                egui::RichText::new(label.to_uppercase())
                    .size(FONT_LABEL)
                    .font(ui_medium(FONT_LABEL))
                    .color(theme.text_muted),
            );
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(value)
                    .size(FONT_METRIC)
                    .font(mono_medium(FONT_METRIC))
                    .color(accent_color),
            );
            ui.add_space(SPACE_XS);
            ui.label(
                egui::RichText::new(subtext)
                    .size(FONT_LABEL)
                    .color(theme.text_secondary),
            );
            if let Some(frac) = progress {
                ui.add_space(SPACE_SM);
                let (bar_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
                ui.painter().rect_filled(
                    bar_rect,
                    CornerRadius::same(RADIUS_XS as u8),
                    theme.border_subtle,
                );
                let fill_w = (bar_rect.width() * frac.clamp(0.0, 1.0)).max(0.0);
                if fill_w > 0.5 {
                    let fill_rect =
                        Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
                    ui.painter().rect_filled(
                        fill_rect,
                        CornerRadius::same(RADIUS_XS as u8),
                        accent_color,
                    );
                }
            }
        });
}

/// Renders a flat button with 1px hairline border, 4px corners, and optional leading `AppIcon`.
pub fn pill_button(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    icon: Option<AppIcon>,
    primary: bool,
) -> Response {
    let icon_space = if icon.is_some() { 18.0 } else { 0.0 };
    let font_id = ui_medium(FONT_BODY);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_id, Color32::WHITE);
    let desired_size = Vec2::new(galley.size().x + icon_space + SPACE_LG * 1.5, 28.0);

    let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, fg, border) = if primary {
            let bg = if response.hovered() {
                theme.accent_text
            } else {
                theme.accent
            };
            (bg, theme.accent_on_fill, bg)
        } else {
            let bg = if response.hovered() {
                theme.bg_elevated
            } else {
                theme.bg_surface
            };
            let stroke_col = if response.hovered() {
                theme.border_strong
            } else {
                theme.border_subtle
            };
            (bg, theme.text_primary, stroke_col)
        };

        let radius = CornerRadius::same(RADIUS_MD as u8);
        ui.painter().rect_filled(rect, radius, fill);
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);

        let content_width = galley.size().x + icon_space;
        let mut cursor_x = rect.center().x - content_width * 0.5;
        if let Some(ic) = icon {
            let icon_rect = Rect::from_center_size(
                Pos2::new(cursor_x + 7.0, rect.center().y),
                Vec2::splat(13.0),
            );
            paint_icon(ui.painter(), icon_rect, ic, fg);
            cursor_x += icon_space;
        }
        let text_pos = Pos2::new(cursor_x, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, fg);
    }
    response
}

/// Renders a flat horizontal segmented control. Returns `true` if the active selection changed.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    theme: &Theme,
    id: &str,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    ui.push_id(id, |ui| {
        egui::Frame::new()
            .fill(theme.bg_surface)
            .stroke(Stroke::new(1.0, theme.border_subtle))
            .corner_radius(CornerRadius::same(RADIUS_MD as u8))
            .inner_margin(egui::Margin::same(2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for &(val, text) in options {
                        let selected = *current == val;
                        let font_id = ui_medium(FONT_LABEL);
                        let galley = ui
                            .painter()
                            .layout_no_wrap(text.to_string(), font_id, Color32::WHITE);
                        let desired = Vec2::new(galley.size().x + SPACE_MD * 1.5, 22.0);
                        let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
                        if ui.is_rect_visible(rect) {
                            let bg = if selected {
                                theme.accent_muted
                            } else if resp.hovered() {
                                theme.bg_elevated
                            } else {
                                Color32::TRANSPARENT
                            };
                            let fg = if selected {
                                theme.accent_text
                            } else if resp.hovered() {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            };
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(RADIUS_XS as u8), bg);
                            if selected {
                                ui.painter().rect_stroke(
                                    rect,
                                    CornerRadius::same(RADIUS_XS as u8),
                                    Stroke::new(1.0, theme.accent),
                                    StrokeKind::Inside,
                                );
                            }
                            let pos = rect.center() - galley.size() * 0.5;
                            ui.painter().galley(pos, galley, fg);
                        }
                        if resp.clicked() && !selected {
                            *current = val;
                            changed = true;
                        }
                    }
                });
            });
    });
    changed
}

/// Renders a consistent section title with optional subtitle.
pub fn section_header(ui: &mut Ui, theme: &Theme, title: &str, subtitle: Option<&str>) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(
            egui::RichText::new(title)
                .size(FONT_HEADING)
                .font(ui_medium(FONT_HEADING))
                .color(theme.text_primary),
        );
        if let Some(sub) = subtitle {
            ui.label(
                egui::RichText::new(sub)
                    .size(FONT_BODY)
                    .color(theme.text_secondary),
            );
        }
    });
}

/// Renders a flat compact status badge with 2px corners and a 1px hairline border.
pub fn badge(ui: &mut Ui, theme: &Theme, text: &str, color: Color32) {
    let font_id = ui_medium(FONT_LABEL);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font_id, color);
    let desired = Vec2::new(galley.size().x + SPACE_SM * 1.5, 20.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(RADIUS_XS as u8);
        ui.painter().rect_filled(rect, radius, theme.bg_surface);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme.border_subtle),
            StrokeKind::Inside,
        );
        let pos = rect.center() - galley.size() * 0.5;
        ui.painter().galley(pos, galley, color);
    }
}

/// Renders a square icon-only button with flat hover highlight and tooltip.
pub fn icon_button(ui: &mut Ui, theme: &Theme, icon: AppIcon, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            let radius = CornerRadius::same(RADIUS_MD as u8);
            ui.painter().rect_filled(rect, radius, theme.bg_elevated);
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme.border_subtle),
                StrokeKind::Inside,
            );
        }
        let icon_color = if resp.hovered() {
            theme.text_primary
        } else {
            theme.text_secondary
        };
        paint_icon(ui.painter(), rect.shrink(6.0), icon, icon_color);
    }
    resp.on_hover_text(tooltip)
}

/// Renders a flat 2px-radius toggle switch. Returns the `egui::Response` (toggled on click).
pub fn toggle_switch(ui: &mut Ui, theme: &Theme, on: &mut bool) -> Response {
    let desired_size = Vec2::new(36.0, 18.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let track_color = if *on {
            theme.accent
        } else {
            theme.bg_surface
        };
        let border_color = if *on {
            theme.accent
        } else if response.hovered() {
            theme.border_strong
        } else {
            theme.border_subtle
        };

        let radius = CornerRadius::same(RADIUS_SM as u8);
        ui.painter().rect_filled(rect, radius, track_color);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, border_color),
            StrokeKind::Inside,
        );

        let knob_size = Vec2::splat(rect.height() - 6.0);
        let knob_x = if *on {
            rect.right() - 3.0 - knob_size.x
        } else {
            rect.left() + 3.0
        };
        let knob_rect = Rect::from_min_size(
            Pos2::new(knob_x, rect.top() + 3.0),
            knob_size,
        );
        let knob_color = if *on {
            theme.accent_on_fill
        } else {
            theme.text_secondary
        };
        ui.painter()
            .rect_filled(knob_rect, CornerRadius::same(RADIUS_XS as u8), knob_color);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_theme_mode_default_and_display() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.to_string(), "Dark");
        assert_eq!(ThemeMode::Light.to_string(), "Light");
        assert_eq!(ThemeMode::System.to_string(), "System");
    }

    #[test]
    fn test_theme_health_color_thresholds() {
        let dark = Theme::dark();
        assert_eq!(dark.health_color(0), dark.health_green);
        assert_eq!(dark.health_color(49), dark.health_green);
        assert_eq!(dark.health_color(50), dark.health_amber);
        assert_eq!(dark.health_color(79), dark.health_amber);
        assert_eq!(dark.health_color(80), dark.health_red);
        assert_eq!(dark.health_color(100), dark.health_red);

        assert_eq!(dark.health_fill_color(10), dark.health_green_fill);
        assert_eq!(dark.health_fill_color(60), dark.health_amber);
        assert_eq!(dark.health_fill_color(95), dark.health_red_fill);

        let light = Theme::light();
        assert_eq!(light.health_color(10), light.health_green);
        assert_eq!(light.health_color(60), light.health_amber);
        assert_eq!(light.health_color(95), light.health_red);
    }

    #[test]
    fn test_dark_palette_matches_design_brief() {
        let dark = Theme::dark();
        assert_eq!(dark.bg_sidebar, Color32::from_rgb(19, 20, 23));
        assert_eq!(dark.bg_base, Color32::from_rgb(22, 23, 26));
        assert_eq!(dark.bg_surface, Color32::from_rgb(30, 32, 35));
        assert_eq!(dark.bg_elevated, Color32::from_rgb(36, 39, 43));
        assert_eq!(dark.border_subtle, Color32::from_rgb(43, 46, 51));
        assert_eq!(dark.border_strong, Color32::from_rgb(58, 62, 69));
        assert_eq!(dark.text_primary, Color32::from_rgb(230, 225, 214));
        assert_eq!(dark.text_secondary, Color32::from_rgb(155, 152, 144));
        assert_eq!(dark.text_muted, Color32::from_rgb(138, 135, 128));
        assert_eq!(dark.accent, Color32::from_rgb(201, 130, 43));
        assert_eq!(dark.accent_text, Color32::from_rgb(216, 146, 56));
        assert_eq!(dark.accent_muted, Color32::from_rgb(46, 34, 20));
        assert_eq!(dark.accent_on_fill, Color32::from_rgb(19, 20, 23));
    }

    #[test]
    fn test_fonts_and_helpers_compile() {
        let ctx = egui::Context::default();
        configure_fonts(&ctx);
        let _theme = apply_theme(&ctx, ThemeMode::Dark);
        let _ui_med = ui_medium(FONT_BODY);
        let _mono_med = mono_medium(FONT_MONO);
    }
}
