//! Semantic theme system: palettes of named roles, color-depth fallback and style helpers.
//! Rendering code asks for roles (`theme.selected(true)`), never for literal colors.
use crate::domain::AgentId;
use ratatui::style::{Color, Modifier, Style};

type Rgb = (u8, u8, u8);

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub background: Rgb,
    pub surface: Rgb,
    pub surface_alt: Rgb,
    pub border: Rgb,
    pub border_focused: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub text_muted: Rgb,
    pub accent: Rgb,
    pub selection_bg: Rgb,
    pub selection_fg: Rgb,
    pub codex: Rgb,
    pub claude: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub favorite: Rgb,
    pub search_match: Rgb,
    pub scrollbar: Rgb,
    pub user: Rgb,
    pub assistant: Rgb,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeId {
    AgentTermDark,
    Midnight,
    Dracula,
    Nord,
    Light,
}

impl ThemeId {
    pub const ALL: [ThemeId; 5] = [ThemeId::AgentTermDark, ThemeId::Midnight, ThemeId::Dracula, ThemeId::Nord, ThemeId::Light];

    pub fn slug(self) -> &'static str {
        match self {
            ThemeId::AgentTermDark => "agentterm-dark",
            ThemeId::Midnight => "midnight",
            ThemeId::Dracula => "dracula",
            ThemeId::Nord => "nord",
            ThemeId::Light => "light",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemeId::AgentTermDark => "AgentTerm Dark",
            ThemeId::Midnight => "Midnight",
            ThemeId::Dracula => "Dracula",
            ThemeId::Nord => "Nord",
            ThemeId::Light => "Light",
        }
    }

    pub fn parse(s: &str) -> Option<ThemeId> {
        let k = s.trim().to_ascii_lowercase().replace([' ', '_'], "-");
        ThemeId::ALL.into_iter().find(|t| t.slug() == k || (k == "agentterm" || k == "default") && *t == ThemeId::AgentTermDark)
    }

    pub fn palette(self) -> Palette {
        match self {
            ThemeId::AgentTermDark => Palette {
                background: (15, 23, 42),
                surface: (30, 41, 59),
                surface_alt: (38, 50, 71),
                border: (51, 65, 85),
                border_focused: (167, 139, 250),
                text_primary: (226, 232, 240),
                text_secondary: (148, 163, 184),
                text_muted: (112, 128, 150),
                accent: (167, 139, 250),
                selection_bg: (59, 52, 110),
                selection_fg: (241, 245, 249),
                codex: (56, 189, 248),
                claude: (251, 146, 60),
                success: (34, 197, 94),
                warning: (234, 179, 8),
                error: (248, 113, 113),
                favorite: (250, 204, 21),
                search_match: (253, 224, 71),
                scrollbar: (100, 116, 139),
                user: (74, 222, 128),
                assistant: (196, 181, 253),
            },
            ThemeId::Midnight => Palette {
                background: (5, 8, 16),
                surface: (13, 19, 33),
                surface_alt: (20, 29, 48),
                border: (38, 50, 74),
                border_focused: (96, 165, 250),
                text_primary: (226, 232, 240),
                text_secondary: (148, 163, 184),
                text_muted: (105, 121, 145),
                accent: (96, 165, 250),
                selection_bg: (23, 45, 100),
                selection_fg: (241, 245, 249),
                codex: (34, 211, 238),
                claude: (251, 146, 60),
                success: (74, 222, 128),
                warning: (250, 204, 21),
                error: (248, 113, 113),
                favorite: (250, 204, 21),
                search_match: (253, 224, 71),
                scrollbar: (71, 85, 105),
                user: (74, 222, 128),
                assistant: (147, 197, 253),
            },
            ThemeId::Dracula => Palette {
                background: (40, 42, 54),
                surface: (47, 49, 64),
                surface_alt: (58, 60, 78),
                border: (98, 114, 164),
                border_focused: (189, 147, 249),
                text_primary: (248, 248, 242),
                text_secondary: (189, 193, 213),
                text_muted: (130, 144, 190),
                accent: (189, 147, 249),
                selection_bg: (68, 71, 90),
                selection_fg: (255, 255, 255),
                codex: (139, 233, 253),
                claude: (255, 184, 108),
                success: (80, 250, 123),
                warning: (241, 250, 140),
                error: (255, 85, 85),
                favorite: (241, 250, 140),
                search_match: (241, 250, 140),
                scrollbar: (98, 114, 164),
                user: (80, 250, 123),
                assistant: (255, 121, 198),
            },
            ThemeId::Nord => Palette {
                background: (46, 52, 64),
                surface: (59, 66, 82),
                surface_alt: (67, 76, 94),
                border: (76, 86, 106),
                border_focused: (136, 192, 208),
                text_primary: (236, 239, 244),
                text_secondary: (216, 222, 233),
                text_muted: (140, 152, 174),
                accent: (129, 161, 193),
                selection_bg: (76, 86, 106),
                selection_fg: (236, 239, 244),
                codex: (136, 192, 208),
                claude: (208, 135, 112),
                success: (163, 190, 140),
                warning: (235, 203, 139),
                error: (191, 97, 106),
                favorite: (235, 203, 139),
                search_match: (235, 203, 139),
                scrollbar: (94, 108, 132),
                user: (163, 190, 140),
                assistant: (180, 142, 173),
            },
            ThemeId::Light => Palette {
                background: (248, 250, 252),
                surface: (241, 245, 249),
                surface_alt: (226, 232, 240),
                border: (180, 192, 208),
                border_focused: (109, 40, 217),
                text_primary: (15, 23, 42),
                text_secondary: (51, 65, 85),
                text_muted: (90, 104, 126),
                accent: (109, 40, 217),
                selection_bg: (221, 214, 254),
                selection_fg: (30, 27, 75),
                codex: (3, 105, 161),
                claude: (194, 65, 12),
                success: (21, 128, 61),
                warning: (161, 98, 7),
                error: (185, 28, 28),
                favorite: (180, 83, 9),
                search_match: (253, 224, 71),
                scrollbar: (148, 163, 184),
                user: (21, 128, 61),
                assistant: (109, 40, 217),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorMode {
    Auto,
    TrueColor,
    Ansi256,
    Ansi16,
    None,
}

impl ColorMode {
    pub fn parse(s: &str) -> Option<ColorMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(ColorMode::Auto),
            "truecolor" | "24bit" => Some(ColorMode::TrueColor),
            "ansi256" | "256" => Some(ColorMode::Ansi256),
            "ansi16" | "16" | "ansi" => Some(ColorMode::Ansi16),
            "none" | "mono" | "monochrome" => Some(ColorMode::None),
            _ => None,
        }
    }

    /// Resolves `Auto` from environment values; explicit modes pass through unchanged.
    pub fn resolve(self, env: impl Fn(&str) -> Option<String>) -> ColorMode {
        if self != ColorMode::Auto {
            return self;
        }
        if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return ColorMode::None;
        }
        let term = env("TERM").unwrap_or_default().to_ascii_lowercase();
        if term == "dumb" {
            return ColorMode::None;
        }
        let colorterm = env("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        if colorterm.contains("truecolor") || colorterm.contains("24bit") || env("WT_SESSION").is_some() {
            return ColorMode::TrueColor;
        }
        if term.contains("256color") {
            return ColorMode::Ansi256;
        }
        if term.is_empty() && cfg!(windows) {
            // Windows 10+ consoles interpret 24-bit sequences.
            return ColorMode::TrueColor;
        }
        if term.contains("truecolor") || term.contains("direct") { ColorMode::TrueColor } else { ColorMode::Ansi16 }
    }
}

/// Ready-to-use theme: a palette plus the color depth it is rendered at.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub id: ThemeId,
    pub mode: ColorMode,
    pub icons: bool,
    p: Palette,
}

impl Theme {
    pub fn new(id: ThemeId, mode: ColorMode, icons: bool) -> Theme {
        debug_assert!(mode != ColorMode::Auto, "resolve the color mode first");
        Theme { id, mode, icons, p: id.palette() }
    }

    pub fn with_id(self, id: ThemeId) -> Theme {
        Theme::new(id, self.mode, self.icons)
    }

    pub fn mono(&self) -> bool {
        self.mode == ColorMode::None
    }

    fn c(&self, rgb: Rgb) -> Color {
        match self.mode {
            ColorMode::TrueColor | ColorMode::Auto => Color::Rgb(rgb.0, rgb.1, rgb.2),
            ColorMode::Ansi256 => Color::Indexed(to_ansi256(rgb)),
            ColorMode::Ansi16 => to_ansi16(rgb),
            ColorMode::None => Color::Reset,
        }
    }

    fn fg(&self, rgb: Rgb) -> Style {
        if self.mono() { Style::default() } else { Style::default().fg(self.c(rgb)) }
    }

    fn on(&self, fg: Rgb, bg: Rgb) -> Style {
        if self.mono() { Style::default() } else { Style::default().fg(self.c(fg)).bg(self.c(bg)) }
    }

    // ---- semantic styles ----

    pub fn base(&self) -> Style {
        self.on(self.p.text_primary, self.p.background)
    }
    pub fn surface(&self) -> Style {
        self.on(self.p.text_primary, self.p.surface)
    }
    pub fn bar(&self) -> Style {
        self.on(self.p.text_secondary, self.p.surface_alt)
    }
    pub fn secondary(&self) -> Style {
        self.fg(self.p.text_secondary)
    }
    pub fn muted(&self) -> Style {
        if self.mono() { Style::default().add_modifier(Modifier::DIM) } else { self.fg(self.p.text_muted) }
    }
    pub fn accent(&self) -> Style {
        self.fg(self.p.accent).add_modifier(Modifier::BOLD)
    }
    pub fn border(&self, focused: bool) -> Style {
        let s = self.fg(if focused { self.p.border_focused } else { self.p.border });
        if focused { s.add_modifier(Modifier::BOLD) } else { s }
    }
    pub fn title(&self, focused: bool) -> Style {
        if focused { self.accent() } else { self.secondary().add_modifier(Modifier::BOLD) }
    }
    pub fn agent(&self, a: AgentId) -> Style {
        self.fg(match a.color() {
            crate::domain::AgentColor::Cyan => self.p.codex,
            crate::domain::AgentColor::Orange => self.p.claude,
            crate::domain::AgentColor::Neutral => self.p.text_secondary,
        })
        .add_modifier(Modifier::BOLD)
    }
    pub fn success(&self) -> Style {
        self.fg(self.p.success)
    }
    pub fn warning(&self) -> Style {
        self.fg(self.p.warning).add_modifier(Modifier::BOLD)
    }
    pub fn error(&self) -> Style {
        self.fg(self.p.error).add_modifier(Modifier::BOLD)
    }
    pub fn favorite(&self) -> Style {
        self.fg(self.p.favorite)
    }
    pub fn scrollbar(&self) -> Style {
        self.fg(self.p.scrollbar)
    }
    pub fn user(&self) -> Style {
        self.fg(self.p.user).add_modifier(Modifier::BOLD)
    }
    pub fn assistant(&self) -> Style {
        self.fg(self.p.assistant).add_modifier(Modifier::BOLD)
    }
    pub fn code(&self) -> Style {
        self.on(self.p.text_secondary, self.p.surface)
    }
    /// Search hit: color plus underline so it survives monochrome.
    pub fn search_match(&self) -> Style {
        let s = Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        if self.mono() { s } else { s.fg(self.c(self.p.search_match)) }
    }
    /// Selected row. Without color, reverse video marks focus and underline marks the unfocused selection.
    pub fn selected(&self, focused: bool) -> Style {
        if self.mono() {
            return Style::default().add_modifier(if focused { Modifier::REVERSED | Modifier::BOLD } else { Modifier::UNDERLINED });
        }
        let s = self.on(self.p.selection_fg, if focused { self.p.selection_bg } else { self.p.surface_alt });
        if focused { s.add_modifier(Modifier::BOLD) } else { s }
    }
    /// Active navigation tab.
    pub fn tab_active(&self) -> Style {
        if self.mono() {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            self.on(self.p.background, self.p.accent).add_modifier(Modifier::BOLD)
        }
    }
    pub fn tab(&self) -> Style {
        self.bar()
    }
    pub fn button(&self) -> Style {
        if self.mono() { Style::default().add_modifier(Modifier::BOLD) } else { self.on(self.p.text_primary, self.p.surface_alt) }
    }
    pub fn input(&self, focused: bool) -> Style {
        if self.mono() {
            return if focused { Style::default().add_modifier(Modifier::UNDERLINED) } else { Style::default() };
        }
        self.on(self.p.text_primary, if focused { self.p.surface_alt } else { self.p.surface })
    }
}

/// Nearest xterm-256 index (6x6x6 cube or grayscale ramp).
pub fn to_ansi256((r, g, b): Rgb) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let q = |v: u8| LEVELS.iter().enumerate().min_by_key(|(_, l)| (**l - v as i32).abs()).map(|(i, _)| i).unwrap_or(0);
    let (qr, qg, qb) = (q(r), q(g), q(b));
    let cube = (LEVELS[qr], LEVELS[qg], LEVELS[qb]);
    let avg = (r as i32 + g as i32 + b as i32) / 3;
    let gi = ((avg - 8 + 5) / 10).clamp(0, 23);
    let gv = 8 + gi * 10;
    let dist = |c: (i32, i32, i32)| (c.0 - r as i32).pow(2) + (c.1 - g as i32).pow(2) + (c.2 - b as i32).pow(2);
    if dist((gv, gv, gv)) < dist(cube) { 232 + gi as u8 } else { (16 + 36 * qr + 6 * qg + qb) as u8 }
}

const ANSI16: [(Color, Rgb); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (170, 0, 0)),
    (Color::Green, (0, 170, 0)),
    (Color::Yellow, (170, 170, 0)),
    (Color::Blue, (0, 0, 170)),
    (Color::Magenta, (170, 0, 170)),
    (Color::Cyan, (0, 170, 170)),
    (Color::Gray, (190, 190, 190)),
    (Color::DarkGray, (85, 85, 85)),
    (Color::LightRed, (255, 85, 85)),
    (Color::LightGreen, (85, 255, 85)),
    (Color::LightYellow, (255, 255, 85)),
    (Color::LightBlue, (85, 85, 255)),
    (Color::LightMagenta, (255, 85, 255)),
    (Color::LightCyan, (85, 255, 255)),
    (Color::White, (255, 255, 255)),
];

pub fn to_ansi16((r, g, b): Rgb) -> Color {
    ANSI16
        .iter()
        .min_by_key(|(_, c)| (c.0 as i32 - r as i32).pow(2) + (c.1 as i32 - g as i32).pow(2) + (c.2 as i32 - b as i32).pow(2))
        .map(|(c, _)| *c)
        .unwrap_or(Color::Reset)
}

/// Glyph set: Unicode symbols, or ASCII when icons are disabled.
#[derive(Clone, Copy)]
pub struct Glyphs {
    pub marker: &'static str,
    pub star: &'static str,
    pub thumb: &'static str,
    pub track: &'static str,
    pub ellipsis: &'static str,
    pub cursor: &'static str,
}

impl Glyphs {
    pub fn new(icons: bool) -> Glyphs {
        if icons {
            Glyphs { marker: "▶", star: "★", thumb: "█", track: "│", ellipsis: "…", cursor: "▏" }
        } else {
            Glyphs { marker: ">", star: "*", thumb: "#", track: "|", ellipsis: "~", cursor: "_" }
        }
    }
}

/// Builds the active theme from configuration and the environment.
/// Returns a warning when a configured value was unknown and a default was used.
pub fn from_config(ui: &crate::config::UiConfig, env: impl Fn(&str) -> Option<String>) -> (Theme, Option<String>) {
    let mut warnings = Vec::new();
    let id = ThemeId::parse(&ui.theme).unwrap_or_else(|| {
        warnings.push(format!("unknown theme '{}', using {}", crate::sanitize::one_line(&ui.theme, 30), ThemeId::AgentTermDark.slug()));
        ThemeId::AgentTermDark
    });
    let requested = ColorMode::parse(&ui.color_mode).unwrap_or_else(|| {
        warnings.push(format!("unknown color_mode '{}', using auto", crate::sanitize::one_line(&ui.color_mode, 30)));
        ColorMode::Auto
    });
    let theme = Theme::new(id, requested.resolve(env), ui.show_icons);
    (theme, (!warnings.is_empty()).then(|| format!("Config [ui]: {}.", warnings.join("; "))))
}

/// Replaces `theme = ...` inside `[ui]` (creating the section or key when needed), leaving every other line untouched.
pub fn set_ui_theme(text: &str, slug: &str) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out: Vec<String> = Vec::new();
    let (mut in_ui, mut seen_ui, mut done) = (false, false, false);
    let line_out = format!("theme = \"{slug}\"");
    // Inserts the key at the end of the [ui] section, before its trailing blank lines.
    let insert_at_section_end = |out: &mut Vec<String>| {
        let keep = out.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
        out.insert(keep, line_out.clone());
    };
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_ui && !done {
                insert_at_section_end(&mut out);
                done = true;
            }
            in_ui = t.starts_with("[ui]");
            seen_ui |= in_ui;
        } else if in_ui && !done && t.contains('=') && t.split('=').next().map(str::trim) == Some("theme") {
            out.push(line_out.clone());
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if in_ui {
            insert_at_section_end(&mut out);
        } else if !seen_ui {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push("[ui]".into());
            out.push(line_out);
        }
    }
    let mut s = out.join(newline);
    s.push_str(newline);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_parses_by_slug_and_has_distinct_agent_colors() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::parse(id.slug()), Some(id));
            let p = id.palette();
            assert_ne!(p.codex, p.claude, "{id:?}");
            assert_ne!(p.background, p.text_primary);
            assert_ne!(p.selection_bg, p.background, "{id:?} selection must stand out");
        }
        assert_eq!(ThemeId::parse("Dracula"), Some(ThemeId::Dracula));
        assert_eq!(ThemeId::parse("AgentTerm Dark"), Some(ThemeId::AgentTermDark));
        assert_eq!(ThemeId::parse("nonsense"), None);
    }

    #[test]
    fn color_mode_resolution() {
        let env =
            |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        assert_eq!(ColorMode::Auto.resolve(env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])), ColorMode::None);
        assert_eq!(ColorMode::Auto.resolve(env(&[("NO_COLOR", "")])), if cfg!(windows) { ColorMode::TrueColor } else { ColorMode::Ansi16 });
        assert_eq!(ColorMode::Auto.resolve(env(&[("COLORTERM", "truecolor")])), ColorMode::TrueColor);
        assert_eq!(ColorMode::Auto.resolve(env(&[("WT_SESSION", "x"), ("TERM", "xterm")])), ColorMode::TrueColor);
        assert_eq!(ColorMode::Auto.resolve(env(&[("TERM", "xterm-256color")])), ColorMode::Ansi256);
        assert_eq!(ColorMode::Auto.resolve(env(&[("TERM", "dumb")])), ColorMode::None);
        assert_eq!(ColorMode::Auto.resolve(env(&[("TERM", "linux")])), ColorMode::Ansi16);
        // Explicit settings beat NO_COLOR; NO_COLOR only affects "auto".
        assert_eq!(ColorMode::Ansi256.resolve(env(&[("NO_COLOR", "1")])), ColorMode::Ansi256);
        assert_eq!(ColorMode::parse("TrueColor"), Some(ColorMode::TrueColor));
        assert_eq!(ColorMode::parse("bogus"), None);
    }

    #[test]
    fn depth_conversion() {
        assert_eq!(to_ansi256((255, 0, 0)), 196);
        assert_eq!(to_ansi256((0, 0, 0)), 16);
        assert!((232..=255).contains(&to_ansi256((128, 128, 128))));
        assert_eq!(to_ansi16((255, 80, 80)), Color::LightRed);
        assert_eq!(to_ansi16((15, 23, 42)), Color::Black);
        let t = Theme::new(ThemeId::AgentTermDark, ColorMode::TrueColor, true);
        assert_eq!(t.base().fg, Some(Color::Rgb(226, 232, 240)));
        assert!(matches!(t.with_mode(ColorMode::Ansi256).base().fg, Some(Color::Indexed(_))));
    }

    impl Theme {
        fn with_mode(self, m: ColorMode) -> Theme {
            Theme::new(self.id, m, self.icons)
        }
    }

    #[test]
    fn mono_keeps_states_distinguishable_without_color() {
        let t = Theme::new(ThemeId::AgentTermDark, ColorMode::None, true);
        for s in [t.base(), t.selected(true), t.selected(false), t.tab_active(), t.error(), t.agent(AgentId::CODEX), t.search_match()] {
            assert!(s.fg.is_none() && s.bg.is_none(), "no colors in monochrome: {s:?}");
        }
        assert!(t.selected(true).add_modifier.contains(Modifier::REVERSED));
        assert!(t.selected(false).add_modifier.contains(Modifier::UNDERLINED));
        assert_ne!(t.selected(true), t.selected(false));
        assert!(t.tab_active().add_modifier.contains(Modifier::REVERSED));
        assert!(t.muted().add_modifier.contains(Modifier::DIM));
        assert!(t.search_match().add_modifier.contains(Modifier::UNDERLINED));
        assert_ne!(t.border(true), t.border(false));
    }

    #[test]
    fn selection_differs_from_base_in_every_mode_and_theme() {
        for id in ThemeId::ALL {
            for m in [ColorMode::TrueColor, ColorMode::Ansi256, ColorMode::Ansi16, ColorMode::None] {
                let t = Theme::new(id, m, true);
                assert_ne!(t.selected(true), t.base(), "{id:?}/{m:?}");
                if m != ColorMode::None {
                    assert_ne!(t.agent(AgentId::CODEX), t.agent(AgentId::CLAUDE), "{id:?}/{m:?}");
                }
            }
        }
    }

    #[test]
    fn config_fallbacks_warn_instead_of_failing() {
        let none = |_: &str| None::<String>;
        let (t, w) = from_config(&crate::config::UiConfig::default(), none);
        assert_eq!(t.id, ThemeId::AgentTermDark);
        assert!(w.is_none());
        let bad = crate::config::UiConfig { theme: "neon".into(), color_mode: "rainbow".into(), show_icons: false, ..Default::default() };
        let (t, w) = from_config(&bad, |k: &str| (k == "NO_COLOR").then(|| "1".to_string()));
        assert_eq!((t.id, t.mode, t.icons), (ThemeId::AgentTermDark, ColorMode::None, false));
        let w = w.unwrap();
        assert!(w.contains("neon") && w.contains("rainbow"), "{w}");
        let explicit =
            crate::config::UiConfig { theme: "dracula".into(), color_mode: "ansi16".into(), show_icons: true, ..Default::default() };
        let (t, _) = from_config(&explicit, |k: &str| (k == "NO_COLOR").then(|| "1".to_string()));
        assert_eq!((t.id, t.mode), (ThemeId::Dracula, ColorMode::Ansi16));
    }

    #[test]
    fn theme_persistence_edits_only_the_theme_key() {
        assert_eq!(set_ui_theme("", "nord"), "[ui]\ntheme = \"nord\"\n");
        let src = "# my config\nmetadata_only = true\n\n[ui]\ntheme = \"dracula\" # old\ncolor_mode = \"auto\"\n\n[profiles.x]\nagent = \"claude\"\n";
        let out = set_ui_theme(src, "light");
        assert_eq!(
            out,
            "# my config\nmetadata_only = true\n\n[ui]\ntheme = \"light\"\ncolor_mode = \"auto\"\n\n[profiles.x]\nagent = \"claude\"\n"
        );
        let no_key = set_ui_theme("[ui]\nshow_icons = false\n[profiles.x]\nagent = \"codex\"\n", "midnight");
        assert_eq!(no_key, "[ui]\nshow_icons = false\ntheme = \"midnight\"\n[profiles.x]\nagent = \"codex\"\n");
        let append = set_ui_theme("metadata_only = true\n", "nord");
        assert_eq!(append, "metadata_only = true\n\n[ui]\ntheme = \"nord\"\n");
        assert!(crate::config::Config::parse(&append).is_ok());
        assert_eq!(set_ui_theme("a = 1\r\n", "nord"), "a = 1\r\n\r\n[ui]\r\ntheme = \"nord\"\r\n");
    }
}
