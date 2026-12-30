//! Pure, deterministic responsive layout: terminal size + view -> rectangles.
//! Everything is computed from the live viewport; nothing here is cached between frames.
use super::app::View;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

pub const MIN_WIDTH: u16 = 40;
pub const MIN_HEIGHT: u16 = 7;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LayoutMode {
    /// >= 140 columns: lists plus a dedicated details panel on the right.
    Wide,
    /// 100-139: lists side by side, details underneath when tall enough.
    Standard,
    /// 60-99: one list at a time, one-line selection strip.
    Compact,
    /// 40-59: list, search and essential actions only.
    Minimal,
    TooSmall,
}

impl LayoutMode {
    pub fn for_size(width: u16, height: u16) -> LayoutMode {
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            LayoutMode::TooSmall
        } else if width >= 140 {
            LayoutMode::Wide
        } else if width >= 100 {
            LayoutMode::Standard
        } else if width >= 60 {
            LayoutMode::Compact
        } else {
            LayoutMode::Minimal
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LayoutMode::Wide => "wide",
            LayoutMode::Standard => "standard",
            LayoutMode::Compact => "compact",
            LayoutMode::Minimal => "minimal",
            LayoutMode::TooSmall => "too small",
        }
    }

    /// True when only one session list is visible at a time.
    pub fn single_list(self) -> bool {
        matches!(self, LayoutMode::Compact | LayoutMode::Minimal)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dock {
    /// Full-height panel right of the lists.
    Side,
    /// Bordered panel below the lists.
    Below,
    /// Borderless two-line strip below the list.
    Strip,
    Hidden,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: LayoutMode,
    pub header: Option<Rect>,
    pub tabs: Rect,
    pub search: Rect,
    /// Session lists (and the projects list). One entry when a single list is visible.
    pub panes: Vec<Rect>,
    pub dock: Dock,
    pub details: Option<Rect>,
    pub footer: Rect,
    /// One-row split-workspace strip above the footer (history views with enough height).
    pub pair: Option<Rect>,
    /// One-row action buttons below the search row (history and project views with enough height).
    pub toolbar: Option<Rect>,
}

impl Plan {
    /// Every rectangle the plan hands out, for invariants and tests.
    pub fn rects(&self) -> Vec<Rect> {
        let mut v: Vec<Rect> = self.header.into_iter().collect();
        v.extend([self.tabs, self.search, self.footer]);
        v.extend(self.panes.iter().copied());
        v.extend(self.details);
        v.extend(self.pair);
        v.extend(self.toolbar);
        v
    }
}

fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect { x, y, width: w, height: h }
}

/// Splits `total` columns into two parts at `ratio` percent, keeping `min` on each side when possible.
fn split2(total: u16, percent_first: u16, min: u16) -> (u16, u16) {
    let first = (total as u32 * percent_first as u32 / 100) as u16;
    let first = first.clamp(min.min(total / 2), total.saturating_sub(min.min(total / 2)));
    (first, total - first)
}

pub fn plan(area: Rect, view: View) -> Plan {
    let mode = LayoutMode::for_size(area.width, area.height);
    let (x, y, w, h) = (area.x, area.y, area.width, area.height);
    if mode == LayoutMode::TooSmall {
        return Plan {
            mode,
            header: None,
            tabs: rect(x, y, 0, 0),
            search: rect(x, y, 0, 0),
            panes: vec![],
            dock: Dock::Hidden,
            details: None,
            footer: rect(x, y, 0, 0),
            pair: None,
            toolbar: None,
        };
    }
    // Vertical budget: header (only when there is room) + tabs + search + footer, the rest is the body.
    let header_h = u16::from(h >= 16 && mode != LayoutMode::Minimal || h >= 20);
    let mut cy = y;
    let header = (header_h > 0).then(|| rect(x, cy, w, 1));
    cy += header_h;
    let tabs = rect(x, cy, w, 1);
    let search = rect(x, cy + 1, w, 1);
    cy += 2;
    let footer = rect(x, y + h - 1, w, 1);
    // Action toolbar: only where there is height to spare, so small terminals keep every list row they had.
    let toolbar = (!view.is_aux() && footer.y.saturating_sub(cy) >= 14).then(|| rect(x, cy, w, 1));
    if toolbar.is_some() {
        cy += 1;
    }
    let body = rect(x, cy, w, footer.y - cy);
    let (body, pair) = if !view.is_aux() && body.height >= 8 {
        (rect(body.x, body.y, body.width, body.height - 1), Some(rect(body.x, body.y + body.height - 1, body.width, 1)))
    } else {
        (body, None)
    };

    let (list_area, details, dock) = match mode {
        LayoutMode::Wide => {
            let side = if w >= 180 { 52 } else { 44 };
            (
                rect(body.x, body.y, body.width - side, body.height),
                Some(rect(body.x + body.width - side, body.y, side, body.height)),
                Dock::Side,
            )
        }
        LayoutMode::Standard => {
            let dh = if body.height >= 28 {
                9
            } else if body.height >= 22 {
                7
            } else if body.height >= 17 {
                5
            } else {
                0
            };
            if dh > 0 {
                (
                    rect(body.x, body.y, body.width, body.height - dh),
                    Some(rect(body.x, body.y + body.height - dh, body.width, dh)),
                    Dock::Below,
                )
            } else {
                (body, None, Dock::Hidden)
            }
        }
        LayoutMode::Compact if body.height >= 12 => {
            (rect(body.x, body.y, body.width, body.height - 2), Some(rect(body.x, body.y + body.height - 2, body.width, 2)), Dock::Strip)
        }
        _ => (body, None, Dock::Hidden),
    };

    let panes = match view {
        View::Dual if !mode.single_list() => {
            let (a, b) = split2(list_area.width, 50, 20);
            vec![rect(list_area.x, list_area.y, a, list_area.height), rect(list_area.x + a, list_area.y, b, list_area.height)]
        }
        View::Projects if !mode.single_list() => {
            let (a, b) = split2(list_area.width, 36, 22);
            vec![rect(list_area.x, list_area.y, a, list_area.height), rect(list_area.x + a, list_area.y, b, list_area.height)]
        }
        _ => vec![list_area],
    };
    Plan { mode, header, tabs, search, panes, dock, details, footer, pair, toolbar }
}

/// Primary navigation groups. History bundles the agent filters (Dual, Codex, Claude, Unified, Favorites).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    History,
    Projects,
    Active,
    Workspaces,
    Agents,
    Home,
    Settings,
}

impl Group {
    pub const ALL: [Group; 7] =
        [Group::History, Group::Projects, Group::Active, Group::Workspaces, Group::Agents, Group::Home, Group::Settings];

    pub fn of(v: View) -> Group {
        match v {
            View::Dual | View::Codex | View::Claude | View::Unified | View::Favorites => Group::History,
            View::Projects => Group::Projects,
            View::Active => Group::Active,
            View::Workspaces => Group::Workspaces,
            View::Dashboard => Group::Home,
            View::Agents => Group::Agents,
        }
    }

    fn label(self, short: bool) -> &'static str {
        match (self, short) {
            (Group::History, false) => "History",
            (Group::Projects, false) => "Projects",
            (Group::Active, false) => "Active",
            (Group::Workspaces, false) => "Workspaces",
            (Group::Agents, false) => "Agents",
            (Group::Home, false) => "Home",
            (Group::Settings, false) => "Settings",
            (Group::History, true) => "Hist",
            (Group::Projects, true) => "Proj",
            (Group::Active, true) => "Act",
            (Group::Workspaces, true) => "Wksp",
            (Group::Agents, true) => "Agts",
            (Group::Home, true) => "Home",
            (Group::Settings, true) => "Set",
        }
    }
}

/// One navigation tab: its group, target view, label and horizontal span within the tab row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSlot {
    pub group: Group,
    /// View opened by a click (the current view when it already belongs to the group). Settings opens a dialog instead.
    pub view: View,
    pub label: String,
    pub x: u16,
    pub width: u16,
}

/// Lays the primary tabs out for `width` columns, degrading from full labels to abbreviations. The active group always
/// keeps its full label. Every returned slot fits inside `width`.
pub fn tab_slots(width: u16, active: View) -> Vec<TabSlot> {
    let target = |g: Group| match g {
        Group::History if Group::of(active) == Group::History => active,
        Group::History => View::Dual,
        Group::Projects => View::Projects,
        Group::Active => View::Active,
        Group::Workspaces => View::Workspaces,
        Group::Agents => View::Agents,
        Group::Home | Group::Settings => View::Dashboard,
    };
    for (short, gap, pad) in [(false, 1usize, true), (true, 0, true), (true, 1, false)] {
        let labels: Vec<(Group, String)> = Group::ALL
            .iter()
            .map(|g| {
                let full = *g == Group::of(active);
                (*g, if pad || full { format!(" {} ", g.label(short && !full)) } else { g.label(true).to_string() })
            })
            .collect();
        let total: usize = labels.iter().map(|(_, l)| l.width()).sum::<usize>() + gap * (labels.len() - 1);
        if total <= width as usize {
            let mut x = 0u16;
            return labels
                .into_iter()
                .map(|(group, label)| {
                    let w = label.width() as u16;
                    let slot = TabSlot { group, view: target(group), label, x, width: w };
                    x += w + gap as u16;
                    slot
                })
                .collect();
        }
    }
    // Pathologically narrow: show only the active group.
    let g = Group::of(active);
    let label = format!(" {} ", g.label(false));
    let w = (label.width() as u16).min(width);
    vec![TabSlot { group: g, view: active, label, x: 0, width: w }]
}

/// Rectangle for a dialog: preferred size clamped to the viewport; full-screen on very small terminals.
pub fn dialog_rect(area: Rect, want_w: u16, want_h: u16) -> Rect {
    if area.width < 50 || area.height < 14 {
        return area;
    }
    let w = want_w.min(area.width.saturating_sub(2)).max(1);
    let h = want_h.min(area.height.saturating_sub(2)).max(1);
    rect(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Thumb (start, length) for a vertical scrollbar over `track` cells; `None` when everything fits.
pub fn scroll_thumb(track: u16, total: usize, visible: usize, offset: usize) -> Option<(u16, u16)> {
    if track == 0 || total <= visible || visible == 0 {
        return None;
    }
    let len = ((track as usize * visible) / total).clamp(1, track as usize);
    let max_off = total - visible;
    let pos = (track as usize - len) * offset.min(max_off) / max_off;
    Some((pos as u16, len as u16))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::VIEWS;

    const SIZES: [(u16, u16); 24] = [
        (240, 70),
        (200, 60),
        (160, 50),
        (140, 40),
        (120, 35),
        (100, 30),
        (80, 24),
        (60, 20),
        (40, 15),
        (30, 10),
        (20, 5),
        (200, 10),
        (80, 50),
        (40, 40),
        (120, 12),
        (139, 30),
        (99, 30),
        (59, 20),
        (39, 20),
        (40, 7),
        (40, 6),
        (1, 1),
        (0, 0),
        (500, 200),
    ];

    fn within(r: Rect, a: Rect) -> bool {
        r.width == 0 || r.height == 0 || (r.x >= a.x && r.y >= a.y && r.x + r.width <= a.x + a.width && r.y + r.height <= a.y + a.height)
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.width > 0
            && a.height > 0
            && b.width > 0
            && b.height > 0
            && a.x < b.x + b.width
            && b.x < a.x + a.width
            && a.y < b.y + b.height
            && b.y < a.y + a.height
    }

    #[test]
    fn breakpoints() {
        use LayoutMode::*;
        for (w, h, m) in [
            (140, 40, Wide),
            (139, 40, Standard),
            (100, 30, Standard),
            (99, 30, Compact),
            (60, 20, Compact),
            (59, 20, Minimal),
            (40, 15, Minimal),
            (39, 15, TooSmall),
            (40, 6, TooSmall),
            (40, 7, Minimal),
            (200, 10, Wide),
            (30, 10, TooSmall),
            (20, 5, TooSmall),
        ] {
            assert_eq!(LayoutMode::for_size(w, h), m, "{w}x{h}");
        }
    }

    #[test]
    fn every_size_and_view_yields_disjoint_in_bounds_rects() {
        for (w, h) in SIZES {
            let area = Rect { x: 0, y: 0, width: w, height: h };
            for v in VIEWS {
                let p = plan(area, v);
                let rs = p.rects();
                for r in &rs {
                    assert!(within(*r, area), "{w}x{h} {v:?}: {r:?} outside");
                }
                for (i, a) in rs.iter().enumerate() {
                    for b in &rs[i + 1..] {
                        assert!(!overlaps(*a, *b), "{w}x{h} {v:?}: {a:?} overlaps {b:?}");
                    }
                }
                if p.mode != LayoutMode::TooSmall {
                    assert!(!p.panes.is_empty());
                    assert!(p.panes.iter().all(|r| r.height >= 3 && r.width >= 10), "{w}x{h} {v:?}: panes too small {:?}", p.panes);
                }
            }
        }
    }

    #[test]
    fn modes_choose_the_documented_structure() {
        let p = |w, h, v| plan(Rect { x: 0, y: 0, width: w, height: h }, v);
        let wide = p(200, 60, View::Dual);
        assert_eq!((wide.mode, wide.dock, wide.panes.len()), (LayoutMode::Wide, Dock::Side, 2));
        let std = p(120, 35, View::Dual);
        assert_eq!((std.mode, std.dock, std.panes.len()), (LayoutMode::Standard, Dock::Below, 2));
        let std_short = p(120, 14, View::Dual);
        assert_eq!((std_short.dock, std_short.details), (Dock::Hidden, None), "short windows give the space to the lists");
        let compact = p(80, 24, View::Dual);
        assert_eq!((compact.mode, compact.dock, compact.panes.len()), (LayoutMode::Compact, Dock::Strip, 1));
        let min = p(40, 15, View::Dual);
        assert_eq!((min.mode, min.dock, min.panes.len()), (LayoutMode::Minimal, Dock::Hidden, 1));
        assert!(p(20, 5, View::Dual).panes.is_empty());
        assert_eq!(p(100, 30, View::Projects).panes.len(), 2);
        assert_eq!(p(80, 30, View::Projects).panes.len(), 1);
        assert_eq!(p(200, 60, View::Unified).panes.len(), 1);
    }

    #[test]
    fn header_is_dropped_when_short() {
        let p = |h| plan(Rect { x: 0, y: 0, width: 120, height: h }, View::Dual);
        assert!(p(35).header.is_some());
        assert!(p(12).header.is_none());
        let short = p(12);
        assert!(short.panes[0].height >= 6, "{:?}", short.panes);
    }

    #[test]
    fn tabs_always_fit_and_keep_the_active_label() {
        for w in [0u16, 5, 20, 33, 40, 45, 59, 60, 80, 100, 200] {
            for v in VIEWS {
                let slots = tab_slots(w, v);
                let end = slots.last().map(|s| s.x + s.width).unwrap_or(0);
                assert!(end <= w || w < 9, "w={w} {v:?}: end {end}");
                assert!(slots.iter().any(|s| s.group == Group::of(v)), "w={w}: active group kept");
            }
        }
        assert_eq!(tab_slots(120, View::Dual).len(), 7, "six destinations plus Settings");
        assert!(tab_slots(120, View::Dual)[0].label.contains("History"));
        let narrow = tab_slots(40, View::Projects);
        assert_eq!(narrow.len(), 7);
        assert_eq!(narrow[1].label, " Projects ", "the active group keeps its full label");
        assert_eq!(narrow[0].label, "Hist", "inactive groups drop their padding at the narrowest width");
    }

    #[test]
    fn dialogs_stay_inside_the_viewport() {
        for (w, h) in SIZES {
            let a = Rect { x: 0, y: 0, width: w, height: h };
            let d = dialog_rect(a, 90, 30);
            assert!(within(d, a), "{w}x{h}: {d:?}");
        }
        let a = Rect { x: 0, y: 0, width: 40, height: 10 };
        assert_eq!(dialog_rect(a, 90, 30), a, "full screen when tiny");
        let big = dialog_rect(Rect { x: 0, y: 0, width: 200, height: 60 }, 80, 20);
        assert_eq!((big.width, big.height), (80, 20));
    }

    #[test]
    fn scroll_thumb_geometry() {
        assert_eq!(scroll_thumb(10, 5, 10, 0), None);
        assert_eq!(scroll_thumb(0, 100, 10, 0), None);
        assert_eq!(scroll_thumb(10, 100, 10, 0), Some((0, 1)));
        assert_eq!(scroll_thumb(10, 100, 10, 90), Some((9, 1)), "thumb reaches the bottom at the last offset");
        let (s, l) = scroll_thumb(10, 20, 10, 5).unwrap();
        assert!(s + l <= 10 && l == 5);
        assert_eq!(scroll_thumb(10, 20, 10, 9999).map(|(s, l)| s + l), Some(10), "offset is clamped");
    }
}
