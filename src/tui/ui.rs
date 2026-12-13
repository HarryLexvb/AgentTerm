//! Rendering. Reads `App` state, derives geometry from `layout`, colors from `theme`,
//! and records clickable regions into `App::hits` for the frame being drawn.
use super::app::{Action, App, CleanTarget, DashItem, Dialog, Hit, PairMode, Pane, Staged, View, WsPurpose, describe_issue};
use super::layout::{self, Dock, LayoutMode};
use super::menu;
use super::theme::{Glyphs, Theme, ThemeId};
use crate::domain::{AgentId, Message, ResumeIssue, Role, Session};
use crate::localtime::{format_exact, format_when, local_offset, now_epoch};
use crate::registry::{Launch, LaunchState, fmt_age};
use crate::sanitize::{clean, one_line};
use crate::workspaces::Workspace;
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Truncates to a display width, appending an ellipsis when clipped.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// Keeps the end of `s` that fits in `width` columns (for text inputs that scroll horizontally).
pub fn tail_fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut w = 0;
    for c in s.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if w + cw > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.iter().rev().collect()
}

/// Hard-wraps text to a display width.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let mut line = String::new();
        let mut w = 0;
        for word in raw.split_inclusive(' ') {
            let ww = word.width();
            if w + ww > width && !line.is_empty() {
                out.push(std::mem::take(&mut line).trim_end().to_string());
                w = 0;
            }
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if w + cw > width {
                    out.push(std::mem::take(&mut line));
                    w = 0;
                }
                line.push(c);
                w += cw;
            }
        }
        out.push(line.trim_end().to_string());
    }
    out
}

/// Splits `text` into spans, styling the case-insensitive occurrences of any token with `hl`.
pub fn highlight(text: &str, tokens: &[String], base: Style, hl: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    if tokens.is_empty() || chars.is_empty() {
        return vec![Span::styled(text.to_string(), base)];
    }
    let lower = |c: char| {
        let mut it = c.to_lowercase();
        match (it.next(), it.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    };
    let hay: Vec<char> = chars.iter().map(|c| lower(*c)).collect();
    let mut mask = vec![false; chars.len()];
    for t in tokens {
        let needle: Vec<char> = t.chars().map(lower).collect();
        if needle.is_empty() || needle.len() > hay.len() {
            continue;
        }
        for i in 0..=hay.len() - needle.len() {
            if hay[i..i + needle.len()] == needle[..] {
                mask[i..i + needle.len()].iter_mut().for_each(|m| *m = true);
            }
        }
    }
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let m = mask[i];
        let mut j = i;
        while j < chars.len() && mask[j] == m {
            j += 1;
        }
        spans.push(Span::styled(chars[i..j].iter().collect::<String>(), if m { hl } else { base }));
        i = j;
    }
    spans
}

/// Per-frame constants shared by every widget.
struct Ctx {
    theme: Theme,
    g: Glyphs,
    mode: LayoutMode,
    now: i64,
    tokens: Vec<String>,
}

pub fn too_small_lines(w: u16, h: u16) -> Vec<String> {
    let (mw, mh) = (layout::MIN_WIDTH, layout::MIN_HEIGHT);
    let lines = if w >= 30 {
        vec!["Terminal too small".to_string(), format!("Need at least {mw}x{mh}"), format!("Current size: {w}x{h}")]
    } else {
        vec!["Too small".to_string(), format!("min {mw}x{mh}"), format!("now {w}x{h}")]
    };
    lines.into_iter().take(h as usize).map(|l| fit(&l, w as usize)).collect()
}

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    app.pane_areas.clear();
    let area = f.area();
    app.viewport = area;
    let theme = app.theme;
    f.render_widget(Block::default().style(theme.base()), area);
    let plan = layout::plan(area, app.view);
    app.layout_mode = plan.mode;
    if plan.mode == LayoutMode::TooSmall {
        let lines: Vec<Line> = too_small_lines(area.width, area.height).into_iter().map(|l| Line::styled(l, theme.warning())).collect();
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), area);
        return;
    }
    let ctx = Ctx { theme, g: Glyphs::new(theme.icons), mode: plan.mode, now: now_epoch(), tokens: crate::search::tokens(&app.search) };

    if let Some(r) = plan.header {
        draw_header(f, app, &ctx, r);
    }
    draw_tabs(f, app, &ctx, plan.tabs);
    draw_search(f, app, &ctx, plan.search);
    if let Some(r) = plan.toolbar {
        draw_toolbar(f, app, &ctx, r);
    }
    draw_main(f, app, &ctx, &plan.panes);
    if let Some(r) = plan.pair {
        draw_pair_strip(f, app, &ctx, r);
    }
    if let Some(r) = plan.details {
        match plan.dock {
            Dock::Strip => draw_strip(f, app, &ctx, r),
            _ => draw_details_panel(f, app, &ctx, r, plan.dock),
        }
    }
    draw_footer(f, app, &ctx, plan.footer);
    if app.dialog.is_some() {
        // A modal dialog owns the mouse: background regions are no longer clickable.
        app.hits.clear();
        app.menu = None;
        draw_dialog(f, app, &ctx, area);
    } else if app.menu.is_some() {
        draw_menu(f, app, &ctx, area);
    }
}

/// Action buttons below the search row. Every button is an `Action` the keyboard also reaches; entries that cannot
/// work in the current context are not listed. When the row is too narrow the least important buttons drop first.
fn draw_toolbar(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.base());
    let mut items = app.toolbar_items();
    let sel = if app.marked.is_empty() {
        String::new()
    } else {
        let hidden = app.hidden_marked();
        if hidden > 0 { format!(" {} selected ({hidden} hidden) ", app.marked.len()) } else { format!(" {} selected ", app.marked.len()) }
    };
    let total = |items: &[menu::Item], sel: &str| sel.width() + items.iter().map(|i| i.label.width() + 1).sum::<usize>();
    // Narrow terminals drop the least important buttons first (the scope buttons, then the rest); the destructive
    // ones stay reachable. The active scope stays visible in the search row either way.
    let shrink = |items: &mut Vec<menu::Item>, sel: &str, drop: &dyn Fn(&menu::Item) -> bool| {
        if total(items, sel) > area.width as usize {
            items.retain(|i| !drop(i));
        }
    };
    // The recovery button goes first: it is also reachable by key U, the empty-area menu and the palette.
    shrink(&mut items, &sel, &|i| i.action == Action::Quarantine);
    for action in [Action::CycleSort, Action::CycleArchive, Action::ToggleScope] {
        shrink(&mut items, &sel, &|i| i.action == action);
    }
    for drop in ["[Refresh]", "[Favorite]", "[Select]", "[New]", "[Resume]"] {
        shrink(&mut items, &sel, &|i| i.label == drop);
    }
    let mut x = area.x;
    let mut spans = Vec::new();
    if !sel.is_empty() {
        spans.push(Span::styled(sel.clone(), c.theme.accent()));
        x += sel.width() as u16;
    }
    for it in &items {
        let w = it.label.width() as u16;
        if x + w > area.x + area.width {
            break;
        }
        spans.push(Span::styled(it.label.clone(), if it.danger { c.theme.warning() } else { c.theme.tab() }));
        spans.push(Span::raw(" "));
        app.hits.push((Rect { x, y: area.y, width: w, height: 1 }, Hit::Action(it.action)));
        x += w + 1;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The context menu, placed next to its anchor and kept inside the terminal (recomputed every frame, so a resize
/// repositions it). Disabled entries are dimmed; the selected one is highlighted.
fn draw_menu(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    let Some(m) = app.menu.as_mut() else { return };
    m.place(area);
    let r = m.rect;
    if r.width < 6 || r.height < 3 {
        app.menu = None;
        return;
    }
    f.render_widget(Clear, r);
    let block =
        Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(c.theme.border(true)).style(c.theme.surface());
    let inner = block.inner(r);
    f.render_widget(block, r);
    let lines: Vec<Line> = m
        .items
        .iter()
        .enumerate()
        .skip(m.offset)
        .take(inner.height as usize)
        .map(|(i, it)| {
            let on = i == m.sel;
            let style = if it.disabled.is_some() {
                c.theme.muted()
            } else if on {
                c.theme.selected(true)
            } else if it.danger {
                c.theme.warning()
            } else {
                c.theme.surface()
            };
            let text = format!(" {}", fit(&it.label, (inner.width as usize).saturating_sub(1)));
            let pad = (inner.width as usize).saturating_sub(text.width());
            Line::styled(format!("{text}{}", " ".repeat(pad)), if on && it.disabled.is_some() { c.theme.selected(true) } else { style })
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn fill(f: &mut Frame, area: Rect, style: Style) {
    f.render_widget(Block::default().style(style), area);
}

/// Text (not only color) marks the sync state: `● Live`, `↻ Updating`, `Ⅱ Paused`, `! Watcher unavailable`.
fn sync_indicator(app: &App, c: &Ctx) -> String {
    use crate::sync::SyncState as S;
    let (sym_u, sym_t) = if c.g.marker == ">" { ("~", "*") } else { ("↻", "●") };
    match &app.sync_state {
        S::Off => String::new(),
        S::Live | S::Updated { .. } => format!("{sym_t} Live · "),
        S::Updating => format!("{sym_u} Updating · "),
        S::Paused => "|| Paused · ".into(),
        S::Unavailable(_) => "! Watcher unavailable · ".into(),
        S::Failed(_) => "! Refresh failed · ".into(),
    }
}

fn draw_header(f: &mut Frame, app: &App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.bar());
    let left = vec![
        Span::styled(" AgentTerm ", c.theme.accent()),
        Span::styled(format!("v{} ", crate::VERSION), c.theme.secondary()),
        Span::styled(format!("{} {} view", c.g.marker, app.view.label()), c.theme.secondary()),
    ];
    let left_w: usize = left.iter().map(|s| s.content.width()).sum();
    let (cx, cl) = app.counts;
    let w = area.width as usize;
    let sync = sync_indicator(app, c);
    let variants = [
        format!("{sync}Codex {cx} · Claude {cl} · {} {}x{} ", c.mode.label(), app.viewport.width, app.viewport.height),
        format!("{sync}Codex {cx} · Claude {cl} "),
        format!("{sync}{} sessions ", cx + cl),
        sync.to_string(),
    ];
    let right = variants.iter().find(|v| left_w + v.width() + 2 <= w).cloned().unwrap_or_default();
    let pad = w.saturating_sub(left_w + right.width());
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(right, c.theme.muted()));
    f.render_widget(Paragraph::new(Line::from(spans)).style(c.theme.bar()), area);
}

fn draw_tabs(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.tab());
    let mut spans: Vec<Span> = Vec::new();
    let mut cursor = 0u16;
    let current = layout::Group::of(app.view);
    for slot in layout::tab_slots(area.width, app.view) {
        if slot.x > cursor {
            spans.push(Span::styled(" ".repeat((slot.x - cursor) as usize), c.theme.tab()));
        }
        let style = if slot.group == current { c.theme.tab_active() } else { c.theme.tab() };
        spans.push(Span::styled(fit(&slot.label, slot.width as usize), style));
        let hit = if slot.group == layout::Group::Settings { Hit::Action(Action::Settings) } else { Hit::Tab(slot.view) };
        app.hits.push((Rect { x: area.x + slot.x, y: area.y, width: slot.width, height: 1 }, hit));
        cursor = slot.x + slot.width;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn result_count(app: &App) -> usize {
    if app.view == View::Projects {
        app.panes.first().map(|p| p.rows.len()).unwrap_or(0)
    } else {
        app.panes.iter().map(|p| p.rows.len()).sum()
    }
}

/// A History filter chip: a view, or one registered agent shown inside the unified history.
enum Chip {
    View(View),
    Agent(AgentId),
}

fn draw_search(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    let hits_base = app.hits.len();
    let focused = app.searching;
    fill(f, area, c.theme.input(focused));
    let prefix = if focused { " Search: " } else { " / " };
    let scope = app.scope_summary();
    let scope_text = if scope.is_empty() || layout::Group::of(app.view) != layout::Group::History {
        String::new()
    } else {
        format!(" [{}] ", scope.join(","))
    };
    let suffix = if app.search.is_empty() {
        scope_text
    } else {
        let n = result_count(app);
        format!("{scope_text}{n}{} result{} ", if app.truncated { "+" } else { "" }, if n == 1 { "" } else { "s" })
    };
    let w = area.width as usize;
    let mut chips: Vec<(Chip, String)> = if layout::Group::of(app.view) == layout::Group::History && w >= 70 {
        [(View::Dual, "Dual"), (View::Codex, "Codex"), (View::Claude, "Claude"), (View::Unified, "All"), (View::Favorites, "Favorites")]
            .into_iter()
            .map(|(v, l)| (Chip::View(v), l.to_string()))
            .collect()
    } else {
        Vec::new()
    };
    // Entries for every other registered agent that can show history (generated from the registry, not hard-coded).
    if !chips.is_empty() && w >= 100 {
        for a in
            app.adapters.iter().filter(|a| !a.kind().is_builtin() && a.capabilities().contains(&crate::agents::Capability::ReadHistory))
        {
            chips.push((Chip::Agent(a.kind()), fit(a.display_name(), 12)));
        }
    }
    let chips_w: usize = chips.iter().map(|(_, l)| l.width() + 2).sum::<usize>() + if chips.is_empty() { 0 } else { 8 };
    let avail = w.saturating_sub(prefix.width() + suffix.width() + 1 + chips_w);
    let mut spans = vec![Span::styled(prefix, c.theme.accent())];
    let used;
    if app.search.is_empty() && !focused {
        let hint = fit("Ctrl+K or /  search titles, projects, ids, dates and messages", avail);
        used = hint.width();
        spans.push(Span::styled(hint, c.theme.muted()));
    } else {
        let mut t = tail_fit(&clean(&app.search, false), avail.saturating_sub(usize::from(focused)));
        if focused {
            t.push_str(c.g.cursor);
        }
        used = t.width();
        spans.push(Span::raw(t));
    }
    let pad = w.saturating_sub(prefix.width() + used + suffix.width() + chips_w);
    spans.push(Span::raw(" ".repeat(pad)));
    if !chips.is_empty() {
        let mut x = area.x + (prefix.width() + used + pad) as u16;
        spans.push(Span::styled("Show: ", c.theme.muted()));
        x += 6;
        for (chip, label) in &chips {
            let cell = format!(" {label} ");
            let wd = cell.width() as u16;
            let (on, hit) = match chip {
                Chip::View(v) => (*v == app.view && !(*v == View::Unified && app.agent_filter.is_some()), Hit::Tab(*v)),
                Chip::Agent(a) => (app.view == View::Unified && app.agent_filter == Some(*a), Hit::AgentChip(*a)),
            };
            spans.push(Span::styled(cell, if on { c.theme.tab_active() } else { c.theme.tab() }));
            app.hits.push((Rect { x, y: area.y, width: wd, height: 1 }, hit));
            x += wd;
        }
        spans.push(Span::raw("  "));
    }
    let none = !app.search.is_empty() && app.panes.iter().all(|p| p.rows.is_empty());
    spans.push(Span::styled(suffix, if none { c.theme.warning() } else { c.theme.secondary() }));
    f.render_widget(Paragraph::new(Line::from(spans)).style(c.theme.input(focused)), area);
    // Inserted first so the view chips drawn on top of the search row win the hit test.
    app.hits.insert(hits_base, (area, Hit::Search));
}

fn draw_main(f: &mut Frame, app: &mut App, c: &Ctx, panes: &[Rect]) {
    let single = panes.len() == 1;
    match app.view {
        View::Dual if !single => {
            app.pane_areas.extend([(panes[0], 0), (panes[1], 1)]);
            draw_pane(f, app, c, panes[0], 0, Some(AgentId::CODEX));
            draw_pane(f, app, c, panes[1], 1, Some(AgentId::CLAUDE));
        }
        View::Dual => {
            let idx = app.focus.min(1);
            app.pane_areas.push((panes[0], idx));
            draw_pane(f, app, c, panes[0], idx, Some(AgentId::BUILTIN[idx]));
        }
        View::Codex => {
            app.pane_areas.push((panes[0], 0));
            draw_pane(f, app, c, panes[0], 0, Some(AgentId::CODEX));
        }
        View::Claude => {
            app.pane_areas.push((panes[0], 0));
            draw_pane(f, app, c, panes[0], 0, Some(AgentId::CLAUDE));
        }
        View::Unified | View::Favorites => {
            app.pane_areas.push((panes[0], 0));
            let filter = if app.view == View::Unified { app.agent_filter } else { None };
            draw_pane(f, app, c, panes[0], 0, filter);
        }
        View::Active | View::Workspaces | View::Dashboard | View::Agents => {
            app.pane_areas.push((panes[0], 0));
            draw_aux(f, app, c, panes[0]);
        }
        View::Projects if !single => {
            app.pane_areas.extend([(panes[0], 0), (panes[1], 1)]);
            draw_projects(f, app, c, panes[0]);
            draw_pane(f, app, c, panes[1], 0, None);
        }
        View::Projects if app.focus == 0 => {
            app.pane_areas.push((panes[0], 0));
            draw_projects(f, app, c, panes[0]);
        }
        View::Projects => {
            app.pane_areas.push((panes[0], 1));
            draw_pane(f, app, c, panes[0], 0, None);
        }
    }
}

fn state_mark(c: &Ctx, s: LaunchState) -> (&'static str, Style) {
    let icons = c.theme.icons;
    match s {
        LaunchState::Running => (if icons { "●" } else { "*" }, c.theme.success()),
        LaunchState::LauncherRunning => (if icons { "◐" } else { "+" }, c.theme.warning()),
        LaunchState::Starting => (if icons { "◌" } else { "~" }, c.theme.warning()),
        LaunchState::Exited => (if icons { "○" } else { "-" }, c.theme.muted()),
        LaunchState::Unknown => ("?", c.theme.warning()),
    }
}

fn dir_tail(dir: &str) -> String {
    let parts: Vec<&str> = dir.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    one_line(&parts[parts.len().saturating_sub(2)..].join("\\"), 48)
}

fn launch_row(l: &Launch, sel: bool, c: &Ctx, width: usize) -> Line<'static> {
    let t = &c.theme;
    let row_style = if sel { t.selected(true) } else { t.surface() };
    let (sym, sym_style) = state_mark(c, l.state);
    let age = format!(" {} ", fmt_age(now_epoch() - l.launched_at));
    let head = format!("{} ", if sel { c.g.marker } else { " " });
    let state = format!("{sym} {:<8} ", l.state.label());
    let tag = l.agent.tag();
    let mut tail = dir_tail(&l.dir);
    if let Some(p) = l.profile.as_ref().filter(|_| width >= 70) {
        tail.push_str(&format!(" @{}", one_line(p, 16)));
    }
    if let Some(w) = l.workspace.as_ref().filter(|_| width >= 90) {
        tail.push_str(&format!(" [{}]", one_line(w, 20)));
    }
    let fixed = head.width() + state.width() + tag.width() + age.width();
    let tail = fit(&tail, width.saturating_sub(fixed).max(1));
    let pad = width.saturating_sub(fixed + tail.width());
    Line::from(vec![
        Span::styled(head, if sel { row_style } else { t.accent() }),
        Span::styled(state, if sel { row_style } else { sym_style }),
        Span::styled(tag, t.agent(l.agent)),
        Span::styled(tail, row_style),
        Span::raw(" ".repeat(pad)),
        Span::styled(age, if sel { row_style } else { t.muted() }),
    ])
    .style(row_style)
}

fn workspace_row(w: &Workspace, sel: bool, c: &Ctx, width: usize) -> Line<'static> {
    let t = &c.theme;
    let row_style = if sel { t.selected(true) } else { t.surface() };
    let head = format!("{} ", if sel { c.g.marker } else { " " });
    let tags: Vec<String> =
        w.entries.iter().map(|e| format!("{}{}", e.agent.tag().trim(), if e.session.is_some() { "" } else { "+" })).collect();
    let slots = format!(" {} ", fit(&tags.join(" "), 28));
    let layout = if width >= 70 { format!(" {} ", w.layout.label()) } else { String::new() };
    let slots = if head.width() + slots.width() + layout.width() + 8 <= width { slots } else { String::new() };
    let name = fit(&one_line(&w.name, 80), width.saturating_sub(head.width() + slots.width() + layout.width()).max(1));
    let pad = width.saturating_sub(head.width() + name.width() + slots.width() + layout.width());
    Line::from(vec![
        Span::styled(head, if sel { row_style } else { t.accent() }),
        Span::styled(name, row_style.add_modifier(Modifier::BOLD)),
        Span::styled(slots, if sel { row_style } else { t.secondary() }),
        Span::raw(" ".repeat(pad)),
        Span::styled(layout, if sel { row_style } else { t.muted() }),
    ])
    .style(row_style)
}

fn dash_item_line(item: &DashItem, sel: bool, c: &Ctx, w: usize) -> Line<'static> {
    let t = &c.theme;
    let row_style = if sel { t.selected(true) } else { t.surface() };
    let (agent, text, dim) = match item {
        DashItem::ResumeLast { agent, label, ready } => (Some(*agent), label.clone(), !*ready),
        DashItem::NewSession(a) => (Some(*a), format!("New {} session", a.label()), false),
        DashItem::OpenHistory(Some(a)) => (Some(*a), format!("Open {} history", a.label()), false),
        DashItem::OpenHistory(None) => (None, "Open all history".to_string(), false),
        DashItem::Workspace { label, .. } => (None, label.clone(), false),
        DashItem::Session(s) => (
            Some(s.agent),
            format!(
                "{} · {} · {} ago",
                one_line(s.display_title(), 50),
                one_line(s.project_name.as_deref().unwrap_or("-"), 20),
                fmt_age((now_epoch() - s.updated_at).max(0))
            ),
            false,
        ),
        DashItem::Project { label, .. } => (None, label.clone(), false),
        DashItem::Header(_) | DashItem::Info(_) => (None, String::new(), false),
    };
    let head = format!("{} ", if sel { c.g.marker } else { " " });
    let tag = agent.map(|a| a.tag()).unwrap_or_else(|| "   ".into());
    let body = fit(&text, w.saturating_sub(head.width() + tag.width()).max(1));
    let pad = w.saturating_sub(head.width() + tag.width() + body.width());
    let body_style = if sel {
        row_style
    } else if dim {
        t.warning()
    } else {
        t.surface()
    };
    Line::from(vec![
        Span::styled(head, if sel { row_style } else { t.accent() }),
        Span::styled(tag, if sel { row_style } else { agent.map(|a| t.agent(a)).unwrap_or_else(|| t.muted()) }),
        Span::styled(body, body_style),
        Span::styled(" ".repeat(pad), row_style),
    ])
    .style(row_style)
}

fn draw_dashboard(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    let block = panel(c, Line::styled(format!(" {} DASHBOARD ", c.g.marker), c.theme.title(true)), true);
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.page = (inner.height as usize).max(1);
    let w = inner.width as usize;
    let visible = (inner.height as usize).max(1);
    // Line index (within all items) of the selected row, so scrolling keeps it visible.
    let selectable = app.dash_selectable();
    let sel_line = selectable.get(app.aux_sel).copied().unwrap_or(0);
    app.aux_offset = scroll_offset(sel_line, app.aux_offset, visible);
    // Keep the section header above the first visible row in view when scrolling to the top of a section.
    if sel_line > 0 && app.aux_offset == sel_line && matches!(app.dash_items.get(sel_line - 1), Some(DashItem::Header(_))) {
        app.aux_offset = sel_line - 1;
    }
    let offset = app.aux_offset;
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    for (row, (idx, item)) in app.dash_items.iter().enumerate().skip(offset).take(visible).enumerate() {
        match item {
            DashItem::Header(h) => lines.push(Line::styled(fit(&format!("{} {h}", c.g.marker), w), c.theme.title(true))),
            DashItem::Info(t) => lines.push(Line::styled(fit(t, w), c.theme.muted())),
            _ => {
                let sel_pos = selectable.iter().position(|i| *i == idx).unwrap_or(0);
                lines.push(dash_item_line(item, idx == sel_line, c, w));
                hits.push((Rect { x: inner.x, y: inner.y + row as u16, width: inner.width, height: 1 }, Hit::Aux(sel_pos)));
            }
        }
    }
    app.hits.extend(hits);
    f.render_widget(Paragraph::new(lines), inner);
    draw_scrollbar(f, c, area, inner, app.dash_items.len(), visible, offset);
}

/// Agents list with a clickable action strip; every action also has a key (r/F5, e, Enter, p, h).
fn draw_agents(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    let n = app.agents.len();
    let busy = if app.discovering { ", refreshing" } else { "" };
    let block = panel(c, Line::styled(format!(" {} AGENTS ({n}{busy}) ", c.g.marker), c.theme.title(true)), true);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let enabled_now = app.selected_agent().map(|r| r.enabled);
    let toggle = if enabled_now == Some(false) { "[Enable]" } else { "[Disable]" };
    let all: [(&str, Action); 6] = [
        ("[Refresh Agents]", Action::AgentsRefresh),
        (toggle, Action::AgentToggle),
        ("[Details]", Action::AgentDetails),
        ("[Path]", Action::AgentPath),
        ("[History]", Action::AgentHistory),
        ("[New]", Action::AgentNew),
    ];
    let mut x = inner.x;
    let mut spans = Vec::new();
    for (i, (label, action)) in all.iter().enumerate() {
        let label = if inner.width < 60 && i == 0 { "[Refresh]" } else { label };
        let w = label.width() as u16;
        if x + w > inner.x + inner.width {
            break;
        }
        spans.push(Span::styled(label.to_string(), c.theme.tab()));
        spans.push(Span::raw(" "));
        app.hits.push((Rect { x, y: inner.y, width: w, height: 1 }, Hit::Action(*action)));
        x += w + 1;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), Rect { x: inner.x, y: inner.y, width: inner.width, height: 1 });
    let list = Rect { x: inner.x, y: inner.y + 1, width: inner.width, height: inner.height - 1 };
    if list.height == 0 {
        return;
    }
    app.page = (list.height as usize).max(1);
    let visible = list.height as usize;
    app.aux_offset = scroll_offset(app.aux_sel, app.aux_offset, visible);
    let (sel, offset, w) = (app.aux_sel, app.aux_offset, list.width as usize);
    let mut lines = Vec::new();
    for (row, i) in (offset..n).take(visible).enumerate() {
        let r = &app.agents[i];
        let on = i == sel;
        let style = if on { c.theme.selected(true) } else { c.theme.surface() };
        let sessions = if r.capabilities.contains(&crate::agents::Capability::DiscoverSessions) {
            format!("{} sessions", app.agent_counts.get(&r.id).copied().unwrap_or(0))
        } else {
            String::new()
        };
        let mut cols: Vec<(String, usize)> = vec![
            (format!("{} {}", if on { c.g.marker } else { " " }, r.display), 22),
            (r.install.label().to_string(), 13),
            (if r.enabled { "Enabled" } else { "Disabled" }.to_string(), 9),
        ];
        if w >= 62 {
            let mode = match r.mode() {
                "history adapter" => "History adapter",
                "launch only" => "Launch only",
                _ => "Discovery only",
            };
            cols.push((mode.to_string(), 17));
        }
        if w >= 84 {
            cols.push((fit(r.version.as_deref().unwrap_or("-"), 14), 15));
        }
        if w >= 100 {
            cols.push((sessions, 14));
        }
        let text: String = cols.iter().map(|(t, wd)| format!("{:<wd$}", fit(t, *wd - 1))).collect();
        lines.push(Line::styled(format!("{:<w$}", fit(&text, w)), style));
        app.hits.push((Rect { x: list.x, y: list.y + row as u16, width: list.width, height: 1 }, Hit::Aux(i)));
    }
    f.render_widget(Paragraph::new(lines), list);
    draw_scrollbar(f, c, area, list, n, visible, offset);
}

fn draw_aux(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    if app.view == View::Dashboard {
        return draw_dashboard(f, app, c, area);
    }
    if app.view == View::Agents {
        return draw_agents(f, app, c, area);
    }
    let n = app.aux_len();
    let label = if app.view == View::Active { "ACTIVE SESSIONS" } else { "WORKSPACES" };
    let block = panel(c, Line::styled(format!(" {} {label} ({n}) ", c.g.marker), c.theme.title(true)), true);
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.page = (inner.height as usize).max(1);
    if n == 0 {
        let lines: Vec<String> = if app.view == View::Active {
            vec![
                "No sessions launched from AgentTerm yet.".into(),
                "Launched sessions appear here and are verified against running processes.".into(),
            ]
        } else {
            vec!["No saved workspaces.".into(), "Press n to create one, or S on a session to save it as a workspace.".into()]
        };
        let lines: Vec<Line> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| Line::styled(fit(l, inner.width as usize), if i == 0 { c.theme.secondary() } else { c.theme.muted() }))
            .collect();
        f.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let visible = (inner.height as usize).max(1);
    app.aux_offset = scroll_offset(app.aux_sel, app.aux_offset, visible);
    let (sel, offset, w) = (app.aux_sel, app.aux_offset, inner.width as usize);
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    for (row, i) in (offset..n).take(visible).enumerate() {
        lines.push(if app.view == View::Active {
            launch_row(&app.active[i], i == sel, c, w)
        } else {
            workspace_row(&app.workspaces.items[i], i == sel, c, w)
        });
        hits.push((Rect { x: inner.x, y: inner.y + row as u16, width: inner.width, height: 1 }, Hit::Aux(i)));
    }
    app.hits.extend(hits);
    f.render_widget(Paragraph::new(lines), inner);
    draw_scrollbar(f, c, area, inner, n, visible, offset);
}

/// Detail lines for the selected launch or workspace.
fn aux_detail_lines(app: &App, c: &Ctx, width: usize, wrap_values: bool) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    match app.view {
        View::Active => match app.selected_launch() {
            Some(l) => {
                let (sym, style) = state_mark(c, l.state);
                out.push(Line::from(vec![
                    Span::styled(format!("{sym} {} ", l.state.label()), style),
                    Span::styled(l.agent.label().to_string(), c.theme.agent(l.agent)),
                ]));
                kv(c, "Directory", &one_line(&l.dir, 300), width, wrap_values, &mut out);
                kv(c, "Session", l.native_id.as_deref().unwrap_or("new (id unknown at launch)"), width, wrap_values, &mut out);
                kv(c, "Profile", l.profile.as_deref().unwrap_or("default"), width, wrap_values, &mut out);
                kv(c, "Launched", &format!("{} ago", fmt_age(now_epoch() - l.launched_at)), width, wrap_values, &mut out);
                let pids = format!(
                    "wrapper {} · agent {}",
                    l.wrapper_pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
                    l.agent_pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into())
                );
                kv(c, "Processes", &pids, width, wrap_values, &mut out);
                kv(
                    c,
                    "Verified",
                    &l.verified_at.map(|t| format!("{} ago", fmt_age(now_epoch() - t))).unwrap_or_else(|| "never".into()),
                    width,
                    wrap_values,
                    &mut out,
                );
            }
            None => out.push(Line::styled("No launch selected.", c.theme.muted())),
        },
        View::Agents => match app.selected_agent() {
            Some(r) => {
                out.push(Line::from(vec![
                    Span::styled(format!("{} ", r.display), c.theme.agent(r.id)),
                    Span::raw(format!("{} - {}", r.install.label(), r.mode())),
                ]));
                kv(
                    c,
                    "Executable",
                    &r.exe.as_ref().map(|p| one_line(&p.display().to_string(), 300)).unwrap_or_else(|| "not found".into()),
                    width,
                    wrap_values,
                    &mut out,
                );
                kv(c, "Version", r.version.as_deref().unwrap_or("unknown"), width, wrap_values, &mut out);
                if !r.functional {
                    out.push(Line::styled(
                        fit("No history, resume or deletion: no adapter understands this tool's files yet.", width),
                        c.theme.muted(),
                    ));
                }
                out.push(Line::styled(fit("Enter: full details", width), c.theme.muted()));
            }
            None => out.push(Line::styled("No agent selected.", c.theme.muted())),
        },
        View::Dashboard => {
            let d = app.dash_detail();
            if d.is_empty() {
                out.push(Line::styled("Select a row and press Enter.", c.theme.muted()));
            }
            for (i, l) in d.iter().enumerate() {
                out.extend(wrapped(l, width, if i == 0 { c.theme.base().add_modifier(Modifier::BOLD) } else { c.theme.muted() }));
            }
        }
        _ => match app.selected_workspace() {
            Some(w) => {
                out.push(Line::styled(one_line(&w.name, 200), c.theme.base().add_modifier(Modifier::BOLD)));
                kv(c, "Layout", w.layout.label(), width, wrap_values, &mut out);
                for (i, (agent, st)) in app.workspace_status(w).into_iter().enumerate() {
                    let slot = w.entries.get(i).map(|s| s.dir.clone()).unwrap_or_default();
                    let ready = st.is_ready();
                    out.push(Line::from(vec![
                        Span::styled(format!("{}.{:<8}", i + 1, agent.label()), c.theme.agent(agent)),
                        Span::styled(
                            if ready { "ready " } else { "! needs attention " },
                            if ready { c.theme.success() } else { c.theme.warning() },
                        ),
                        Span::raw(fit(&one_line(&slot, 200), width.saturating_sub(26).max(4))),
                    ]));
                    if !ready || wrap_values {
                        out.push(Line::styled(fit(&format!("        {}", st.describe()), width), c.theme.muted()));
                    }
                }
                if w.entries.is_empty() {
                    out.push(Line::styled("No entries. Edit the workspace and add one.", c.theme.muted()));
                }
            }
            None => out.push(Line::styled("No workspace selected.", c.theme.muted())),
        },
    }
    out
}

fn scroll_offset(sel: usize, offset: usize, height: usize) -> usize {
    if sel < offset {
        sel
    } else if sel >= offset + height {
        sel + 1 - height
    } else {
        offset
    }
}

fn panel<'a>(c: &Ctx, title: Line<'a>, focused: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused { BorderType::Thick } else { BorderType::Plain })
        .border_style(c.theme.border(focused))
        .style(c.theme.surface())
        .title(title)
}

fn draw_scrollbar(f: &mut Frame, c: &Ctx, panel: Rect, inner: Rect, total: usize, visible: usize, offset: usize) {
    if panel.width == 0 {
        return;
    }
    if let Some((start, len)) = layout::scroll_thumb(inner.height, total, visible, offset) {
        let x = panel.x + panel.width - 1;
        for i in start..start + len {
            f.render_widget(Paragraph::new(Span::styled(c.g.thumb, c.theme.scrollbar())), Rect { x, y: inner.y + i, width: 1, height: 1 });
        }
    }
}

fn empty_lines(app: &App) -> Vec<String> {
    if app.refreshing && app.counts == (0, 0) {
        vec!["Indexing sessions…".into()]
    } else if !app.search.is_empty() {
        vec![format!("No matches for “{}”.", one_line(&app.search, 40)), "Esc clears the search.".into()]
    } else if app.view == View::Favorites {
        vec!["No favorites yet.".into(), "Press f on a session to add one.".into()]
    } else if app.view == View::Projects {
        vec!["No projects yet.".into()]
    } else {
        vec!["No sessions found.".into(), "Start an agent session, then press F5.".into()]
    }
}

fn draw_empty(f: &mut Frame, app: &App, c: &Ctx, inner: Rect) {
    let lines: Vec<Line> = empty_lines(app)
        .iter()
        .enumerate()
        .map(|(i, l)| Line::styled(fit(l, inner.width as usize), if i == 0 { c.theme.secondary() } else { c.theme.muted() }))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_projects(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    let focused = app.focus == 0;
    let marker = if focused { format!("{} ", c.g.marker) } else { String::new() };
    let title = Line::styled(format!(" {marker}PROJECTS ({}) ", app.projects.len()), c.theme.title(focused));
    let block = panel(c, title, focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let h = inner.height as usize;
    if focused {
        app.page = h.max(1);
    }
    app.project_offset = scroll_offset(app.project_sel, app.project_offset, h.max(1));
    if app.projects.is_empty() {
        draw_empty(f, app, c, inner);
        return;
    }
    let width = inner.width as usize;
    let mut lines = Vec::new();
    for (row, (i, p)) in app.projects.iter().enumerate().skip(app.project_offset).take(h).enumerate() {
        let sel = i == app.project_sel;
        let count = format!(" {}", p.sessions);
        let name = fit(&format!("{} {}", if sel { c.g.marker } else { " " }, one_line(&p.name, 60)), width.saturating_sub(count.width()));
        let pad = width.saturating_sub(name.width() + count.width());
        let style = if sel { c.theme.selected(focused) } else { c.theme.surface() };
        let count_style = if sel { style } else { c.theme.muted() };
        lines.push(Line::from(vec![Span::raw(name), Span::raw(" ".repeat(pad)), Span::styled(count, count_style)]).style(style));
        app.hits.push((Rect { x: inner.x, y: inner.y + row as u16, width: inner.width, height: 1 }, Hit::Project(i)));
    }
    f.render_widget(Paragraph::new(lines), inner);
    draw_scrollbar(f, c, area, inner, app.projects.len(), h, app.project_offset);
}

fn pane_title(app: &mut App, c: &Ctx, area: Rect, idx: usize, agent: Option<AgentId>, focused: bool) -> Line<'static> {
    let count_of = |i: usize| app.panes.get(i).map(|p| p.rows.len()).unwrap_or(0);
    let plus = if app.truncated { "+" } else { "" };
    if app.view == View::Dual && c.mode.single_list() {
        // One list at a time: the title doubles as clickable agent tabs.
        let mut spans = vec![Span::raw(" ")];
        let mut x = area.x + 1;
        for (i, a) in AgentId::BUILTIN.iter().enumerate() {
            let name = if i == 0 { "CODEX" } else { "CLAUDE" };
            let label = format!(" {name} {}{plus} ", count_of(i));
            let w = label.width() as u16;
            let style = if i == idx { c.theme.agent(*a).add_modifier(Modifier::REVERSED) } else { c.theme.agent(*a) };
            spans.push(Span::styled(label, style));
            spans.push(Span::raw(" "));
            if x + w < area.x + area.width {
                app.hits.push((Rect { x, y: area.y, width: w, height: 1 }, Hit::PaneSwitch(i)));
            }
            x += w + 1;
        }
        return Line::from(spans);
    }
    let (label, style) = match agent {
        Some(AgentId::CLAUDE) => ("CLAUDE CODE".to_string(), c.theme.agent(AgentId::CLAUDE)),
        Some(a) => (a.label().to_uppercase(), c.theme.agent(a)),
        None if app.view == View::Projects => ("SESSIONS".to_string(), c.theme.title(focused)),
        None => (app.view.label().to_uppercase(), c.theme.title(focused)),
    };
    let marker = if focused { format!("{} ", c.g.marker) } else { String::new() };
    Line::styled(format!(" {marker}{label} ({}{plus}) ", count_of(idx.min(app.panes.len().saturating_sub(1)))), style)
}

fn draw_pane(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect, idx: usize, agent: Option<AgentId>) {
    let focused = if app.view == View::Projects { app.focus == 1 } else { app.focus == idx };
    let title = pane_title(app, c, area, idx, agent, focused);
    let block = panel(c, title, focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.panes.get(idx).is_none_or(|p| p.rows.is_empty()) {
        draw_empty(f, app, c, inner);
        if focused {
            app.page = inner.height.max(1) as usize;
        }
        return;
    }
    let two_line = matches!(c.mode, LayoutMode::Wide | LayoutMode::Standard) && inner.height >= 30 && inner.width >= 44;
    let row_h = if two_line { 2 } else { 1 };
    let visible = (inner.height as usize / row_h).max(1);
    if focused {
        app.page = visible;
    }
    let marked = app.marked.clone();
    let pane: &mut Pane = &mut app.panes[idx];
    pane.offset = scroll_offset(pane.sel, pane.offset, visible);
    let mixed = agent.is_none();
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    for (row, (i, s)) in pane.rows.iter().enumerate().skip(pane.offset).take(visible).enumerate() {
        let sel = i == pane.sel;
        lines.extend(session_rows(s, sel, focused, mixed, two_line, inner.width as usize, c, marked.contains(&s.internal_id)));
        hits.push((
            Rect { x: inner.x, y: inner.y + (row * row_h) as u16, width: inner.width, height: row_h as u16 },
            Hit::Row { pane: idx, index: i },
        ));
    }
    let (total, offset) = (pane.rows.len(), pane.offset);
    app.hits.extend(hits);
    f.render_widget(Paragraph::new(lines), inner);
    draw_scrollbar(f, c, area, inner, total, visible, offset);
}

fn when(s: &Session, c: &Ctx, compact: bool) -> String {
    format_when(s.updated_at, c.now, local_offset, compact)
}

#[allow(clippy::too_many_arguments)]
fn session_rows(
    s: &Session,
    sel: bool,
    focused: bool,
    mixed: bool,
    two_line: bool,
    width: usize,
    c: &Ctx,
    marked: bool,
) -> Vec<Line<'static>> {
    let t = &c.theme;
    let row_style = if sel { t.selected(focused) } else { t.surface() };
    let muted = if sel { row_style } else { t.muted() };
    let mut spans = vec![Span::styled(if sel { c.g.marker } else { " " }.to_string(), if sel { row_style } else { t.accent() })];
    spans.push(if s.favorite { Span::styled(c.g.star.to_string(), t.favorite()) } else { Span::raw(" ") });
    spans.push(if marked { Span::styled("+", t.warning()) } else { Span::raw(" ") });
    let mut fixed = 3;
    if mixed {
        spans.push(Span::styled(s.agent.tag(), t.agent(s.agent)));
        fixed += 3;
    }
    let project = s.project_name.as_deref().map(|p| one_line(p, 24));
    let date = when(s, c, width < 64);
    let right = if width < 46 {
        String::new()
    } else if two_line || width < 72 {
        format!(" {date} ")
    } else {
        match &project {
            Some(p) => format!(" {p} · {date} "),
            None => format!(" {date} "),
        }
    };
    let arch = if s.archived && width >= 60 { " [archived]" } else { "" };
    let avail = width.saturating_sub(fixed + right.width() + arch.width());
    let title = fit(&one_line(s.display_title(), 160), avail.max(1));
    let mut used = fixed + title.width();
    spans.extend(highlight(&title, &c.tokens, row_style, t.search_match()));
    if !arch.is_empty() {
        spans.push(Span::styled(arch, muted));
        used += arch.width();
    }
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used + right.width()))));
    spans.push(Span::styled(right, muted));
    let mut lines = vec![Line::from(spans).style(row_style)];
    if two_line {
        let mut meta: Vec<String> = project.iter().cloned().collect();
        if let Some(d) = &s.working_directory {
            let parts: Vec<String> = d.components().filter_map(|c| c.as_os_str().to_str().map(str::to_string)).collect();
            let tail = parts[parts.len().saturating_sub(2)..].join("\\");
            if !tail.is_empty() && Some(&tail) != project.as_ref() {
                meta.push(one_line(&tail, 40));
            }
        }
        meta.push(format!("{} msg{}", s.message_count, if s.message_count == 1 { "" } else { "s" }));
        if let Some(p) = &s.profile_id {
            meta.push(format!("@{}", one_line(p, 20)));
        }
        let text = fit(&format!("   {}", meta.join(" · ")), width);
        let style = if sel { row_style } else { t.surface().patch(t.muted()) };
        lines.push(Line::styled(text, style).style(row_style));
    }
    lines
}

// ---- details ----

fn kv(c: &Ctx, label: &str, value: &str, width: usize, wrap_values: bool, out: &mut Vec<Line<'static>>) {
    let lw = 11;
    let vw = width.saturating_sub(lw).max(4);
    let parts = if wrap_values { wrap(value, vw) } else { vec![fit(value, vw)] };
    for (i, p) in parts.into_iter().enumerate() {
        let head = if i == 0 { format!("{label:<lw$}") } else { " ".repeat(lw) };
        out.push(Line::from(vec![Span::styled(head, c.theme.muted()), Span::raw(p)]));
    }
}

fn resume_state(app: &App, s: &Session) -> Option<ResumeIssue> {
    crate::agents::adapter_for(&app.adapters, s.agent).and_then(|a| a.resume_issue(s, &app.profiles))
}

fn details_lines(app: &App, c: &Ctx, width: usize, wrap_values: bool) -> Vec<Line<'static>> {
    if app.view.is_aux() {
        return aux_detail_lines(app, c, width, wrap_values);
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let off = local_offset;
    match app.selected() {
        Some(s) => {
            let title = one_line(s.display_title(), 300);
            let bold = c.theme.base().add_modifier(Modifier::BOLD);
            let label_w = s.agent.label().width() + 1;
            let tag = Span::styled(format!("{} ", s.agent.label()), c.theme.agent(s.agent));
            let parts =
                if wrap_values { wrap(&title, width.saturating_sub(label_w)) } else { vec![fit(&title, width.saturating_sub(label_w))] };
            for (i, p) in parts.into_iter().enumerate() {
                out.push(if i == 0 {
                    Line::from(vec![tag.clone(), Span::styled(p, bold)])
                } else {
                    Line::styled(format!("{}{p}", " ".repeat(label_w)), bold)
                });
            }
            let resume = match resume_state(app, s) {
                None => Span::styled("available", c.theme.success()),
                Some(i) => {
                    Span::styled(fit(&format!("! needs attention: {}", describe_issue(&i)), width.saturating_sub(11)), c.theme.warning())
                }
            };
            out.push(Line::from(vec![Span::styled(format!("{:<11}", "Resume"), c.theme.muted()), resume]));
            let dir = s.working_directory.as_ref().map(|d| one_line(&d.to_string_lossy(), 400)).unwrap_or_else(|| "not recorded".into());
            kv(c, "Directory", &dir, width, wrap_values, &mut out);
            kv(c, "Project", s.project_name.as_deref().unwrap_or("not recorded"), width, wrap_values, &mut out);
            kv(c, "Profile", s.profile_id.as_deref().unwrap_or("not recorded"), width, wrap_values, &mut out);
            let modified = format!("{}  ({})", format_exact(s.updated_at, off), format_when(s.updated_at, c.now, off, false));
            kv(c, "Modified", &modified, width, wrap_values, &mut out);
            if wrap_values {
                out.push(Line::styled(format!("{:<11}(session file time, not the last message)", ""), c.theme.muted()));
            }
            if let Some(cr) = s.created_at {
                kv(c, "Started", &format_exact(cr, off), width, wrap_values, &mut out);
            }
            kv(c, "Messages", &s.message_count.to_string(), width, wrap_values, &mut out);
            if s.provider.is_some() || s.model.is_some() || !s.agent.is_builtin() {
                // As recorded by the agent; unknown stays unknown (neither is derived from the other).
                kv(c, "Provider", s.provider.as_deref().unwrap_or("unknown"), width, wrap_values, &mut out);
                kv(c, "Model", s.model.as_deref().unwrap_or("unknown"), width, wrap_values, &mut out);
            }
            kv(c, "ID", &one_line(&s.native_id, 80), width, wrap_values, &mut out);
            if s.archived {
                kv(c, "Archived", "yes", width, wrap_values, &mut out);
            }
            if let Some(a) = &s.alias {
                kv(c, "Alias", &one_line(a, 80), width, wrap_values, &mut out);
            }
        }
        None if app.view == View::Projects && app.focus == 0 => {
            if let Some(p) = app.projects.get(app.project_sel) {
                out.push(Line::styled(fit(&one_line(&p.name, 100), width), c.theme.base().add_modifier(Modifier::BOLD)));
                kv(c, "Directory", &one_line(&p.directory.to_string_lossy(), 400), width, wrap_values, &mut out);
                kv(c, "Sessions", &p.sessions.to_string(), width, wrap_values, &mut out);
                kv(c, "Latest", &format_when(p.latest, c.now, off, false), width, wrap_values, &mut out);
                out.push(Line::styled("Press Enter to browse its sessions.", c.theme.muted()));
            } else {
                out.push(Line::styled("Nothing selected.", c.theme.muted()));
            }
        }
        None => out.push(Line::styled("Nothing selected.", c.theme.muted())),
    }
    out
}

const BUTTONS: [(&str, Action); 7] = [
    ("[Enter Resume]", Action::Resume),
    ("[Space Preview]", Action::Preview),
    ("[o Folder]", Action::OpenFolder),
    ("[f Favorite]", Action::Favorite),
    ("[n New]", Action::NewSession),
    ("[w Workspace]", Action::Workspace),
    ("[F6 Theme]", Action::Theme),
];

/// Flow layout for the action buttons: (label, action, x, row). Buttons that do not fit are dropped.
pub fn layout_buttons(width: u16, max_rows: u16) -> Vec<(&'static str, Action, u16, u16)> {
    let (mut x, mut row, mut out) = (0u16, 0u16, Vec::new());
    for (label, action) in BUTTONS {
        let w = label.width() as u16;
        if x > 0 && x + w > width {
            row += 1;
            x = 0;
        }
        if row >= max_rows || w > width {
            break;
        }
        out.push((label, action, x, row));
        x += w + 1;
    }
    out
}

fn draw_details_panel(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect, dock: Dock) {
    let title = if dock == Dock::Side || app.view.is_aux() { " Details " } else { " Selected session " };
    let block = panel(c, Line::styled(title, c.theme.title(false)), false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let max_rows = if dock == Dock::Side { 3 } else { 1 }.min(inner.height.saturating_sub(1).max(1));
    let buttons = if app.view.is_aux() { Vec::new() } else { layout_buttons(inner.width, max_rows) };
    let used_rows = buttons.iter().map(|b| b.3 + 1).max().unwrap_or(0);
    let body_h = inner.height.saturating_sub(used_rows);
    let lines: Vec<Line> = details_lines(app, c, inner.width as usize, dock == Dock::Side).into_iter().take(body_h as usize).collect();
    f.render_widget(Paragraph::new(lines), Rect { height: body_h, ..inner });
    let by = inner.y + inner.height - used_rows;
    for (label, action, x, row) in buttons {
        let r = Rect { x: inner.x + x, y: by + row, width: label.width() as u16, height: 1 };
        f.render_widget(Paragraph::new(Span::styled(label, c.theme.button())), r);
        app.hits.push((r, Hit::Action(action)));
    }
}

fn draw_strip(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.bar());
    let w = area.width as usize;
    let lines = match app.selected() {
        _ if app.view.is_aux() => aux_detail_lines(app, c, w, false).into_iter().take(2).collect(),
        Some(s) => {
            let label_w = s.agent.label().width() + 3;
            let l1 = Line::from(vec![
                Span::styled(format!(" {} ", s.agent.label()), c.theme.agent(s.agent)),
                Span::styled(fit(&one_line(s.display_title(), 200), w.saturating_sub(label_w)), c.theme.bar().add_modifier(Modifier::BOLD)),
            ]);
            let dir = s
                .working_directory
                .as_ref()
                .map(|d| one_line(&d.to_string_lossy(), 300))
                .unwrap_or_else(|| "directory not recorded".into());
            let flag = if resume_state(app, s).is_some() { " ! resume needs attention (i)" } else { "" };
            let text = format!(" {} · {}", when(s, c, false), dir);
            let l2 = Line::from(vec![
                Span::styled(fit(&text, w.saturating_sub(flag.width())), c.theme.bar()),
                Span::styled(flag, c.theme.warning()),
            ]);
            vec![l1, l2]
        }
        None => match app.projects.get(app.project_sel).filter(|_| app.view == View::Projects && app.focus == 0) {
            Some(p) => vec![
                Line::styled(format!(" {}", fit(&one_line(&p.name, 100), w.saturating_sub(2))), c.theme.bar().add_modifier(Modifier::BOLD)),
                Line::styled(
                    fit(
                        &format!(
                            " {} sessions · {} workspace(s) · {} · f favorite · a alias",
                            p.sessions,
                            crate::projects::workspaces_in(&p.directory, &app.workspaces.items).len(),
                            one_line(&p.directory.to_string_lossy(), 300)
                        ),
                        w,
                    ),
                    c.theme.bar(),
                ),
            ],
            None => vec![Line::styled(" Nothing selected.", c.theme.muted()), Line::raw("")],
        },
    };
    f.render_widget(Paragraph::new(lines).style(c.theme.bar()), area);
    app.hits.push((area, Hit::Action(Action::Details)));
}

/// One clickable or plain piece of the split-workspace strip.
#[derive(Clone)]
struct Seg {
    text: String,
    action: Option<Action>,
    style: Style,
}

/// The workspace selection strip: staged sessions in order, arrangement, and Add / List / Launch / Clear controls. Every
/// control is also a keyboard shortcut (`+`, `L`, `V`, `-`); state is spelled out in text, never color alone.
fn draw_pair_strip(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.bar());
    let w = area.width as usize;
    let btn = c.theme.tab();
    let muted = c.theme.muted();
    let seg = |t: &str, a: Option<Action>, st: Style| Seg { text: t.to_string(), action: a, style: st };
    let staged = app.staged.clone();
    let n = staged.len();
    let bad = staged.iter().any(|s| s.problem.is_some());
    let variants: Vec<Vec<Seg>> = if let Some(l) = &app.launch {
        // Launch progress replaces the selection controls while a launch runs. Marks: . pending, ~ terminal command
        // issued, + wrapper registered, ? not seen in time, ! failed, - not opened. Nothing here claims "ready".
        let mark = |s: &crate::launch::EntryState| {
            use crate::launch::EntryState as E;
            match s {
                E::Pending => ".",
                E::Spawned => "~",
                E::Registered => "+",
                E::TimedOut => "?",
                E::Failed(_) => "!",
                E::Cancelled => "-",
            }
        };
        let total = l.states.len();
        let cancelling = l.job.is_cancelled();
        let cancel = if cancelling {
            seg("Cancelling...", None, c.theme.warning())
        } else {
            seg("[Cancel]", Some(Action::CancelLaunch), c.theme.warning())
        };
        let tags: String = l.tags.iter().zip(&l.states).map(|(t, s)| format!("{t}{} ", mark(s))).collect();
        vec![
            vec![
                seg(&format!(" Launching {total}: {} started, {} registered  ", l.started(), l.registered()), None, muted),
                seg(&tags, None, muted),
                cancel.clone(),
                seg(" (Esc)", None, muted),
            ],
            vec![seg(&format!(" Launching {}/{total} ", l.started()), None, muted), seg(&tags, None, muted), cancel.clone()],
            vec![seg(&format!(" Launching {}/{total} ", l.started()), None, muted), cancel.clone()],
            vec![cancel],
        ]
    } else if n == 0 {
        let mut v = Vec::new();
        if app.tip_visible {
            v.push(vec![
                seg(" Tip: Enter opens a session in a tab. To open several side by side: select one, ", None, muted),
                seg("[+ Add]", Some(Action::Stage), btn),
                seg(", pick others (any agent), ", None, muted),
                seg("[+ Add]", Some(Action::Stage), btn),
                seg(" again, then Launch. ", None, muted),
                seg("[x]", Some(Action::DismissTip), btn),
            ]);
            v.push(vec![
                seg(" Tip: select a session, ", None, muted),
                seg("[+ Add]", Some(Action::Stage), btn),
                seg(" to build a workspace ", None, muted),
                seg("[x]", Some(Action::DismissTip), btn),
            ]);
        }
        v.push(vec![
            seg(" Workspace selection: select a session, then ", None, muted),
            seg("[+ Add]", Some(Action::Stage), btn),
            seg("  (Enter opens it in a tab)", None, muted),
        ]);
        v.push(vec![seg(" Selection: ", None, muted), seg("[+ Add]", Some(Action::Stage), btn)]);
        v.push(vec![seg(" ", None, muted), seg("[+ Add]", Some(Action::Stage), btn)]);
        v
    } else {
        let entries = |name_w: usize, with_x: bool| -> Vec<Seg> {
            let mut out = Vec::new();
            for (i, st) in staged.iter().enumerate() {
                let label = if name_w == 0 {
                    st.agent().tag()
                } else {
                    format!("{}{} ", st.agent().tag(), fit(&clean(&st.project(), false), name_w))
                };
                let style = if st.problem.is_some() { c.theme.warning() } else { c.theme.agent(st.agent()) };
                out.push(Seg {
                    text: format!("{}{}", if st.problem.is_some() { "!" } else { "" }, label),
                    action: Some(Action::StagedList),
                    style,
                });
                if with_x {
                    out.push(Seg { text: "[x]".into(), action: Some(Action::Unstage(i)), style: btn });
                    out.push(seg(" ", None, muted));
                }
            }
            out
        };
        let modes = |full: bool| -> Vec<Seg> {
            if full {
                PairMode::ALL
                    .iter()
                    .map(|m| {
                        let on = *m == app.pair_mode;
                        let ok = app.mode_available(*m, n);
                        Seg {
                            text: format!(
                                "{}{} {} ",
                                if on {
                                    "(*)"
                                } else if ok {
                                    "( )"
                                } else {
                                    "(-)"
                                },
                                m.glyph(n),
                                m.label()
                            ),
                            action: ok.then_some(Action::SetMode(*m)),
                            style: if on {
                                c.theme.tab_active()
                            } else if ok {
                                btn
                            } else {
                                muted
                            },
                        }
                    })
                    .collect()
            } else {
                vec![Seg {
                    text: format!("[{} {}]", app.pair_mode.glyph(n), app.pair_mode.label()),
                    action: Some(Action::SetMode(app.pair_mode.next_where(|m| app.mode_available(m, n)))),
                    style: btn,
                }]
            }
        };
        let launch = if bad {
            seg("[Launch: fix issues]", Some(Action::LaunchPair), c.theme.warning())
        } else {
            seg("[Launch >]", Some(Action::LaunchPair), c.theme.tab_active())
        };
        let mut v = Vec::new();
        for (name_w, with_x, full) in [(14usize, true, true), (10, true, false), (8, false, false), (0, false, false)] {
            let mut row = vec![seg(&format!(" Selection {n}: "), None, muted)];
            row.extend(entries(name_w, with_x));
            row.extend(modes(full));
            row.push(Seg { text: launch.text.clone(), action: launch.action, style: launch.style });
            row.push(seg(" ", None, muted));
            row.push(seg("[List]", Some(Action::StagedList), btn));
            row.push(seg("[Clear]", Some(Action::ClearPair), btn));
            row.push(seg("[+ Add]", Some(Action::Stage), btn));
            v.push(row);
        }
        v.push(vec![
            seg(&format!(" {n}: "), None, muted),
            Seg { text: launch.text.replace("Launch >", "Launch").replace(": fix issues", ""), action: launch.action, style: launch.style },
            seg("[List]", Some(Action::StagedList), btn),
            seg("[+]", Some(Action::Stage), btn),
        ]);
        v
    };
    let total = |r: &Vec<Seg>| r.iter().map(|s| s.text.width()).sum::<usize>();
    let chosen = variants.iter().find(|r| total(r) <= w).or(variants.last());
    let Some(row) = chosen else { return };
    let mut x = area.x;
    let mut spans = Vec::new();
    for sgm in row {
        let wd = sgm.text.width().min((area.x + area.width).saturating_sub(x) as usize);
        if wd == 0 {
            break;
        }
        let t = fit(&sgm.text, wd);
        if let Some(a) = sgm.action {
            app.hits.push((Rect { x, y: area.y, width: wd as u16, height: 1 }, Hit::Action(a)));
        }
        spans.push(Span::styled(t, sgm.style));
        x += wd as u16;
    }
    f.render_widget(Paragraph::new(Line::from(spans)).style(c.theme.bar()), area);
}

/// The workspace selection dialog: ordered entries with reorder/remove controls, the arrangement and launch actions.
/// Every control is also a key (see the footer) so keyboard and mouse reach the same actions.
fn draw_staging(
    f: &mut Frame,
    c: &Ctx,
    area: Rect,
    staged: &[Staged],
    sel: usize,
    (mode, avail): (PairMode, [bool; 4]),
    hits: &mut Vec<(Rect, Hit)>,
) -> Rect {
    let n = staged.len();
    let want_h = (n as u16 + 8).clamp(10, area.height.saturating_sub(2).max(10));
    let r = layout::dialog_rect(area, 94, want_h);
    let inner = dialog_shell(f, c, r, &format!("Workspace selection ({n})"));
    let w = inner.width as usize;
    let line_at = |f: &mut Frame, y: u16, line: Line<'static>| {
        if y < inner.y + inner.height {
            f.render_widget(Paragraph::new(line), Rect { y, height: 1, ..inner });
        }
    };
    // Arrangement row.
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut x = inner.x;
    let full: usize = PairMode::ALL.iter().map(|m| format!("(*){} {} ", m.glyph(n), m.label()).width()).sum::<usize>() + 7;
    spans.push(Span::styled("Opens as ", c.theme.muted()));
    x += 9;
    for (mi, m) in PairMode::ALL.into_iter().enumerate() {
        let ok = avail[mi];
        let on = m == mode;
        let text = if full <= w {
            format!(
                "{}{} {} ",
                if on {
                    "(*)"
                } else if ok {
                    "( )"
                } else {
                    "(-)"
                },
                m.glyph(n),
                m.label()
            )
        } else if on {
            format!("[{} {}] ", m.glyph(n), m.label())
        } else {
            continue;
        };
        let wd = text.width() as u16;
        if ok {
            hits.push((Rect { x, y: inner.y, width: wd.min(inner.x + inner.width - x), height: 1 }, Hit::Action(Action::SetMode(m))));
        }
        x += wd;
        spans.push(Span::styled(
            text,
            if on {
                c.theme.tab_active()
            } else if ok {
                c.theme.tab()
            } else {
                c.theme.muted()
            },
        ));
    }
    line_at(f, inner.y, Line::from(spans));
    // Entries.
    let list_top = inner.y + 2;
    let list_h = (inner.height as usize).saturating_sub(5).max(1);
    let off = scroll_offset(sel, 0, list_h);
    if staged.is_empty() {
        line_at(f, list_top, Line::styled(fit("Empty. Close this and press + on a session (any agent) to add it.", w), c.theme.muted()));
    }
    for (i, st) in staged.iter().enumerate().skip(off).take(list_h) {
        let y = list_top + (i - off) as u16;
        let on = i == sel;
        let base = if on { c.theme.selected(true) } else { c.theme.surface() };
        let meta = [st.entry.provider.clone(), st.entry.model.clone()].into_iter().flatten().collect::<Vec<_>>().join("/");
        let tail = " [^][v][x]";
        let body_w = w.saturating_sub(tail.width() + 2);
        let head = format!("{} {}. {}", if on { c.g.marker } else { " " }, i + 1, st.agent().tag());
        let mut text = format!("{} · {}", fit(&clean(&st.title(), false), 34), clean(&st.project(), false));
        if !meta.is_empty() {
            text.push_str(&format!(" · {}", clean(&meta, false)));
        }
        let (text, style) = match &st.problem {
            Some(p) => (format!("{} ! {}", fit(&text, 28), p), c.theme.warning()),
            None => (text, base),
        };
        let used = head.width();
        let line = Line::from(vec![
            Span::styled(head, if on { base } else { c.theme.agent(st.agent()) }),
            Span::styled(fit(&text, body_w.saturating_sub(used)), if st.problem.is_some() { style } else { base }),
        ]);
        line_at(f, y, line.style(base));
        hits.push((Rect { x: inner.x, y, width: inner.width, height: 1 }, Hit::Pick(i)));
        let bx = inner.x + inner.width.saturating_sub(tail.width() as u16);
        line_at_at(f, inner, y, bx, tail, c.theme.tab());
        for (k, act) in [Action::StageMove(i, true), Action::StageMove(i, false), Action::Unstage(i)].into_iter().enumerate() {
            hits.push((Rect { x: bx + 1 + 3 * k as u16, y, width: 3, height: 1 }, Hit::Action(act)));
        }
    }
    // Buttons and hint.
    let by = inner.y + inner.height.saturating_sub(2);
    let btns: [(&str, Action); 4] = [
        ("[Launch >]", Action::LaunchPair),
        ("[Save as workspace]", Action::StageSave),
        ("[+ New session]", Action::StageNew),
        ("[Clear]", Action::ClearPair),
    ];
    let mut spans = Vec::new();
    let mut x = inner.x;
    for (label, act) in btns {
        let wd = label.width() as u16;
        if x + wd > inner.x + inner.width {
            break;
        }
        hits.push((Rect { x, y: by, width: wd, height: 1 }, Hit::Action(act)));
        spans.push(Span::styled(label.to_string(), if act == Action::LaunchPair { c.theme.tab_active() } else { c.theme.tab() }));
        spans.push(Span::raw(" "));
        x += wd + 1;
    }
    line_at(f, by, Line::from(spans));
    line_at(
        f,
        by + 1,
        Line::styled(
            fit("Up/Down select · < > reorder · x remove · a new session · g agent · v arrangement · Enter launch · s save · Esc close", w),
            c.theme.muted(),
        ),
    );
    r
}

/// Draws `text` at an absolute column of row `y` inside `inner` (used for per-row controls).
fn line_at_at(f: &mut Frame, inner: Rect, y: u16, x: u16, text: &str, style: Style) {
    let wd = (text.width() as u16).min(inner.x + inner.width - x);
    f.render_widget(Paragraph::new(Span::styled(text.to_string(), style)), Rect { x, y, width: wd, height: 1 });
}

fn draw_footer(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    fill(f, area, c.theme.bar());
    let w = area.width as usize;
    let hints: &[&str] = if app.view == View::Active {
        &[
            "Enter Details  r Verify  x Forget  p Profiles  F1 Help  q Quit",
            "Enter Details  r Verify  F1 Help  q Quit",
            "F1 Help  q Quit",
            "F1 Help",
        ]
    } else if app.view == View::Dashboard {
        &[
            "Enter Run  Up/Down Move  r Reload  Ctrl+P Commands  F1 Help  q Quit",
            "Enter Run  Ctrl+P Commands  F1 Help  q Quit",
            "Enter Run  F1 Help",
            "F1 Help",
        ]
    } else if app.view == View::Agents {
        &[
            "Enter Details  r/F5 Refresh  e Enable/Disable  p Path  h History  n New  F1 Help",
            "Enter Details  F5 Refresh  e Enable  F1 Help",
            "F5 Refresh  F1 Help",
            "F1 Help",
        ]
    } else if app.view == View::Workspaces {
        &[
            "Enter Launch  n New  e Edit  r Rename  d Copy  x Delete  F1 Help",
            "Enter Launch  n New  e Edit  F1 Help  q Quit",
            "Enter Launch  F1 Help",
            "F1 Help",
        ]
    } else if c.mode == LayoutMode::Minimal {
        &["Enter Resume  / Search  F1 Help  q Quit", "Enter Resume  F1 Help  q Quit", "Enter  F1 Help  q Quit", "F1 Help  q"]
    } else {
        &[
            "Enter Resume  + Add  L Launch selection  Space Preview  F5 Refresh  F1 Help  q Quit",
            "Enter Resume  F5 Refresh  F6 Theme  F1 Help  q Quit",
            "F1 Help  F6 Theme  q Quit",
            "F1 Help  q Quit",
            "F1 Help",
        ]
    };
    let share = if app.status_is_error { w * 2 / 5 } else { w / 2 };
    let hint = hints.iter().find(|h| h.width() + 2 <= share).copied().unwrap_or("");
    let (prefix, style) = if app.status_is_error {
        ("! ", c.theme.error())
    } else if app.refreshing {
        ("… ", c.theme.warning())
    } else {
        ("", c.theme.bar())
    };
    let status = fit(&format!(" {prefix}{}", app.status), w.saturating_sub(hint.width() + 2));
    let pad = w.saturating_sub(status.width() + hint.width() + 1);
    let line =
        Line::from(vec![Span::styled(status, style), Span::raw(" ".repeat(pad)), Span::styled(hint, c.theme.muted()), Span::raw(" ")]);
    f.render_widget(Paragraph::new(line).style(c.theme.bar()), area);
    if !hint.is_empty() {
        let hw = hint.width() as u16;
        app.hits.push((Rect { x: area.x + area.width.saturating_sub(hw + 1), y: area.y, width: hw, height: 1 }, Hit::Action(Action::Help)));
    }
}

// ---- dialogs ----

/// Shortcuts that matter most in the current view; shown above the full list.
fn view_help(v: View) -> &'static [(&'static str, &'static str)] {
    match v {
        View::Active => &[("Here: Active", "Enter details · r re-verify · x forget a finished record")],
        View::Workspaces => &[("Here: Workspaces", "Enter launch · n new · e edit · r rename · d copy · x delete")],
        View::Agents => &[(
            "Here: Agents",
            "Enter details · r or F5 refresh · e enable/disable (AgentTerm only) · p executable path · h history and n new session (only for tools with an adapter)",
        )],
        View::Dashboard => &[("Here: Home", "Enter runs the highlighted action · Up/Down move")],
        View::Projects => &[("Here: Projects", "Enter opens the project's sessions · f favorite · a alias · n new session in it")],
        _ => &[
            ("Here: History", "Enter opens the session in a tab (Settings can make Enter add it to the split workspace instead)"),
            (
                "Split workspace",
                "Click [+ Add] (or +) on sessions of any agent (several of one agent are fine), pick Side/Stacked/Tabs/Window, then Launch (or L). [List] or W reviews, reorders and removes entries. Clear or - cancels.",
            ),
        ],
    }
}

const HELP: &[(&str, &str)] = &[
    ("Enter", "Resume the selected session in a new terminal tab (or add it to the split workspace if [ui] enter_opens = \"split\")"),
    ("Space", "Preview the conversation (last messages)"),
    ("i", "Details overlay for the selected session"),
    ("/  or Ctrl+K", "Search titles, projects, ids, dates and message text"),
    ("Ctrl+P", "Command palette (typed actions only)"),
    ("n  or Ctrl+N", "New session"),
    ("w  or Ctrl+W", "Dual-agent workspace (Codex left, Claude right)"),
    ("0-7", "Dual, Codex, Claude, Unified, Projects, Favorites, Active, Workspaces (Ctrl+0-7 also works where the terminal passes it)"),
    ("p", "Profiles: choose which profile resumes the selected session (incompatible choices are blocked)"),
    ("S", "Save the selected session(s) as a named workspace"),
    (
        "+  W  L  V  -",
        "Workspace selection without saving: + adds the selected session (any agent, in order), W reviews/reorders/removes (< > x), L launches exactly those entries (two as split panes, more as tabs), V changes the arrangement, - clears",
    ),
    ("Active view", "Enter details · r re-verify · x forget a finished record · AgentTerm never stops agent processes"),
    ("Workspaces view", "Enter launch · n new · e edit · r rename · d duplicate · x delete the saved entry"),
    ("F3 / F4", "Next / previous view"),
    ("P", "Pause / resume live history sync (F5 always refreshes manually)"),
    ("Tab, Left/Right", "Switch panel (compact layouts show one list at a time)"),
    ("Up/Down PgUp PgDn Home End", "Navigate"),
    ("f", "Toggle favorite"),
    ("F2  or a", "Rename (local alias)"),
    ("o", "Open project folder"),
    ("F6  or t", "Choose a theme (preview, Enter saves, Esc cancels)"),
    ("F5  or R", "Refresh the index"),
    ("U", "Recover conversations deleted with a recoverable copy (also [Recover])"),
    ("C", "History scope: all projects (default) / this folder only"),
    ("B", "History status: all statuses / non-archived / archived"),
    ("O", "History order: updated / created (also on the toolbar buttons)"),
    ("Esc", "Back, clear search, close dialog"),
    ("Mouse", "Click tabs, rows, buttons; double-click resumes; wheel scrolls the list under the pointer"),
    (
        "Right-click",
        "Context menu for the row under the pointer (Menu key or Shift+F10 for the selected row); Esc or a click outside closes it",
    ),
    (
        "Ctrl+click, Shift+click",
        "Toggle a row / select a range of rows. Ctrl+A selects the visible rows; Esc or [Clear] unselects. Selection is kept by session, not by position",
    ),
    (
        "Toolbar",
        "[New] [Resume] [Refresh] [Select] [Favorite] [Delete] [Clean All] act on the selection; [Clean All] opens History cleanup (agent, project or everything, with a preview and typed confirmation)",
    ),
    ("q", "Quit (launched agents keep running)"),
    ("Dates", "Local time. They come from the session file's modification time, not the last message."),
];

fn human_bytes(n: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[i]) }
}

fn dialog_shell(f: &mut Frame, c: &Ctx, r: Rect, title: &str) -> Rect {
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(c.theme.border(true))
        .style(c.theme.surface())
        .title(Line::styled(format!(" {} ", fit(title, (r.width as usize).saturating_sub(4))), c.theme.title(true)));
    let inner = block.inner(r);
    f.render_widget(block, r);
    inner
}

/// Draws `build(inner_width) -> (lines, focus_line)` in a dialog sized to its content and clamped to the viewport.
/// When the content is taller than the dialog, the window follows `focus_line`.
fn lines_dialog(
    f: &mut Frame,
    c: &Ctx,
    area: Rect,
    want_w: u16,
    title: &str,
    build: impl FnOnce(usize) -> (Vec<Line<'static>>, usize),
) -> Rect {
    let probe = layout::dialog_rect(area, want_w, 3);
    let (lines, focus) = build((probe.width as usize).saturating_sub(2).max(1));
    let r = layout::dialog_rect(area, want_w, lines.len() as u16 + 2);
    let inner = dialog_shell(f, c, r, title);
    let h = inner.height as usize;
    let start = if lines.len() <= h { 0 } else { (focus + 1).saturating_sub(h).min(lines.len() - h) };
    f.render_widget(Paragraph::new(lines.into_iter().skip(start).take(h).collect::<Vec<_>>()), inner);
    r
}

fn input_line(c: &Ctx, label: &str, text: &str, width: usize, active: bool) -> Line<'static> {
    let avail = width.saturating_sub(label.width() + 1);
    let mut t = tail_fit(&clean(text, false), avail);
    if active {
        t.push_str(c.g.cursor);
    }
    Line::from(vec![Span::styled(label.to_string(), c.theme.muted()), Span::styled(t, c.theme.input(active))])
}

fn wrapped(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    wrap(text, width).into_iter().map(|l| Line::styled(l, style)).collect()
}

/// Conversation preview lines at a given width: role headers, a gutter, code-fence styling.
pub fn preview_lines(theme: &Theme, g: &Glyphs, messages: &[Message], width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let body_w = width.saturating_sub(2).max(8);
    for m in messages {
        let (name, style) = match m.role {
            Role::User => ("You", theme.user()),
            Role::Assistant => ("Assistant", theme.assistant()),
        };
        let rule = "─".repeat(width.saturating_sub(name.width() + 5));
        lines.push(Line::from(vec![Span::styled(format!("{} {name} ", g.marker), style), Span::styled(rule, theme.muted())]));
        let mut in_code = false;
        for raw in clean(&m.text, true).split('\n') {
            let fence = raw.trim_start().starts_with("```");
            if fence {
                in_code = !in_code;
            }
            let body_style = if in_code || fence { theme.code() } else { theme.surface() };
            for part in wrap(raw, body_w) {
                lines.push(Line::from(vec![Span::styled(format!("{} ", g.track), theme.muted()), Span::styled(part, body_style)]));
            }
        }
        lines.push(Line::raw(""));
    }
    lines
}

fn draw_dialog(f: &mut Frame, app: &mut App, c: &Ctx, area: Rect) {
    if matches!(app.dialog, Some(Dialog::Details)) {
        let probe = layout::dialog_rect(area, 84, 3);
        let lines = details_lines(app, c, (probe.width as usize).saturating_sub(2).max(1), true);
        let r = layout::dialog_rect(area, 84, lines.len() as u16 + 3);
        let inner = dialog_shell(f, c, r, "Session details");
        let body_h = inner.height.saturating_sub(1);
        f.render_widget(Paragraph::new(lines.into_iter().take(body_h as usize).collect::<Vec<_>>()), Rect { height: body_h, ..inner });
        let hint = fit("Esc close · Enter resume · Space preview", inner.width as usize);
        f.render_widget(
            Paragraph::new(Span::styled(hint, c.theme.muted())),
            Rect { y: inner.y + body_h, height: 1.min(inner.height), ..inner },
        );
        app.hits.push((area, Hit::Dismiss));
        app.hits.push((r, Hit::Noop));
        return;
    }
    let theme_now = app.theme;
    let mut modal_input = false;
    let mut theme_hits: Vec<(Rect, Hit)> = Vec::new();
    let mut page: Option<usize> = None;
    let ws_statuses = match &app.dialog {
        Some(Dialog::WsEdit { ws, .. }) => app.workspace_status(ws),
        _ => Vec::new(),
    };
    let staging_snapshot = matches!(app.dialog, Some(Dialog::Staging)).then(|| (app.staged.clone(), app.staged_sel, app.pair_mode));
    let staging_avail = matches!(app.dialog, Some(Dialog::Staging)).then(|| {
        let n = app.staged.len();
        PairMode::ALL.map(|m| app.mode_available(m, n))
    });
    let (prof_rows, all_profiles) = match &app.dialog {
        Some(Dialog::Profiles { session, .. }) => (app.profiles_for(session.as_ref()), app.profiles.clone()),
        _ => (Vec::new(), Vec::new()),
    };
    let app_cfg = app.cfg.clone();
    let app_view = app.view;
    let app_hidden = app.hidden_marked();
    let Some(dialog) = app.dialog.as_mut() else { return };
    let r = match dialog {
        Dialog::Details => return,
        Dialog::Help { scroll } => {
            let probe = layout::dialog_rect(area, 92, 3);
            let inner_w = (probe.width as usize).saturating_sub(2).max(20);
            let key_w = if inner_w >= 70 { 28 } else { 0 };
            let mut lines: Vec<Line<'static>> = Vec::new();
            for (k, d) in view_help(app_view).iter().chain(HELP.iter()) {
                if key_w > 0 {
                    for (i, p) in wrap(d, inner_w.saturating_sub(key_w + 1)).into_iter().enumerate() {
                        let key = if i == 0 { fit(k, key_w) } else { String::new() };
                        lines.push(Line::from(vec![Span::styled(format!("{key:<key_w$} "), c.theme.accent()), Span::raw(p)]));
                    }
                } else {
                    lines.push(Line::styled(fit(k, inner_w), c.theme.accent()));
                    for p in wrap(d, inner_w.saturating_sub(2)) {
                        lines.push(Line::raw(format!("  {p}")));
                    }
                }
            }
            let r = layout::dialog_rect(area, 92, lines.len() as u16 + 3);
            let inner = dialog_shell(f, c, r, "Help");
            let body_h = inner.height.saturating_sub(1) as usize;
            let max = lines.len().saturating_sub(body_h);
            *scroll = (*scroll).min(max);
            page = Some(body_h.max(1));
            f.render_widget(
                Paragraph::new(lines.into_iter().skip(*scroll).take(body_h).collect::<Vec<_>>()),
                Rect { height: body_h as u16, ..inner },
            );
            let hint = if max > 0 { "↑/↓ PgUp/PgDn scroll · Esc close" } else { "Esc close" };
            f.render_widget(
                Paragraph::new(Span::styled(fit(hint, inner.width as usize), c.theme.muted())),
                Rect { y: inner.y + inner.height.saturating_sub(1), height: 1.min(inner.height), ..inner },
            );
            r
        }
        Dialog::Preview { title, messages, scroll, cache } => {
            let r = layout::dialog_rect(area, area.width.saturating_sub(6), area.height.saturating_sub(4));
            let inner = dialog_shell(f, c, r, &format!("Preview: {}", one_line(title, 80)));
            let width = inner.width as usize;
            if cache.as_ref().is_none_or(|(w, _)| *w != width) {
                let mut lines = preview_lines(&c.theme, &c.g, messages, width);
                if lines.is_empty() {
                    lines.push(Line::styled("No readable user/assistant messages in this session.", c.theme.muted()));
                }
                *cache = Some((width, lines));
            }
            let lines: &[Line<'static>] = cache.as_ref().map(|(_, l)| l.as_slice()).unwrap_or(&[]);
            let body_h = inner.height.saturating_sub(1) as usize;
            let max = lines.len().saturating_sub(body_h);
            *scroll = (*scroll).min(max);
            page = Some(body_h.max(1));
            let body = Rect { height: body_h as u16, ..inner };
            f.render_widget(Paragraph::new(lines.iter().skip(*scroll).take(body_h).cloned().collect::<Vec<_>>()), body);
            let hint = format!("↑/↓ PgUp/PgDn scroll · End = latest · Esc close · last {} messages", messages.len());
            f.render_widget(
                Paragraph::new(Span::styled(fit(&hint, width), c.theme.muted())),
                Rect { y: inner.y + inner.height.saturating_sub(1), height: 1.min(inner.height), ..inner },
            );
            draw_scrollbar(f, c, r, body, lines.len(), body_h, *scroll);
            r
        }
        Dialog::Alias { text, .. } => {
            modal_input = true;
            lines_dialog(f, c, area, 60, "Local alias", |w| {
                let mut l = vec![input_line(c, "Alias: ", text, w, true), Line::raw("")];
                l.extend(wrapped("Enter save (empty clears) · Esc cancel", w, c.theme.muted()));
                (l, 0)
            })
        }
        Dialog::ProjectAlias { text, .. } => {
            modal_input = true;
            lines_dialog(f, c, area, 60, "Project alias", |w| {
                let mut l = vec![input_line(c, "Alias: ", text, w, true), Line::raw("")];
                l.extend(wrapped(
                    "Stored in AgentTerm's data, never in the project. Enter save (empty clears) · Esc cancel",
                    w,
                    c.theme.muted(),
                ));
                (l, 0)
            })
        }
        Dialog::NewSession { agent, dir, profile } => {
            modal_input = true;
            lines_dialog(f, c, area, 76, "New session", |w| {
                let mut l = vec![Line::from(vec![
                    Span::raw("Agent: "),
                    Span::styled(format!(" {} ", agent.label()), c.theme.agent(*agent).add_modifier(Modifier::REVERSED)),
                    Span::styled("  (Tab to switch)", c.theme.muted()),
                ])];
                l.push(input_line(c, "Directory: ", dir, w, true));
                l.push(Line::from(vec![
                    Span::styled("Profile: ", c.theme.muted()),
                    Span::raw(profile.clone().unwrap_or_else(|| "default login".into())),
                    Span::styled("  (F2 to cycle)", c.theme.muted()),
                ]));
                l.push(Line::raw(""));
                l.extend(wrapped("Enter start in a new terminal tab · F3 browse folders · Esc cancel", w, c.theme.muted()));
                (l, 1)
            })
        }
        Dialog::Resolve { session, issue, dir } => {
            modal_input = true;
            lines_dialog(f, c, area, 80, "Resume", |w| {
                let mut l = wrapped(
                    &format!("Cannot resume \"{}\" as-is:", one_line(session.display_title(), 50)),
                    w,
                    c.theme.base().add_modifier(Modifier::BOLD),
                );
                l.extend(wrapped(&describe_issue(issue), w, c.theme.warning()));
                l.push(Line::raw(""));
                let focus;
                match issue {
                    ResumeIssue::ProfileMismatch { .. } => {
                        l.extend(wrapped(
                            "AgentTerm never switches accounts and will not start this session under another account. Switch with claude-swap, then retry.",
                            w,
                            Style::default(),
                        ));
                        focus = l.len();
                        l.extend(wrapped("Enter / Esc = close", w, c.theme.muted()));
                    }
                    ResumeIssue::UnknownOwnership { .. } => {
                        l.extend(wrapped(
                            "Organization metadata is only attribution, and none was recorded. If you know this session belongs to the active account, you can resolve it.",
                            w,
                            Style::default(),
                        ));
                        focus = l.len();
                        l.extend(wrapped("Enter = I confirm, launch with the active login · Esc = cancel", w, c.theme.muted()));
                    }
                    ResumeIssue::ArchivedSession => {
                        focus = l.len();
                        l.extend(wrapped("Enter / Esc = close. AgentTerm does not move or modify agent files.", w, c.theme.muted()));
                    }
                    _ => {
                        l.push(input_line(c, "Replacement directory: ", dir, w, true));
                        focus = l.len() - 1;
                        l.extend(wrapped(
                            if session.agent == AgentId::CLAUDE {
                                "Resume compatibility unknown: Claude finds conversations by project directory, so another directory may not locate this session."
                            } else {
                                "Resume compatibility unknown: the session will run in the replacement directory, not its original one."
                            },
                            w,
                            c.theme.warning(),
                        ));
                        l.extend(wrapped("Enter = launch there · Esc = cancel (original metadata is kept)", w, c.theme.muted()));
                    }
                }
                (l, focus)
            })
        }
        Dialog::Staging => {
            modal_input = true;
            let (staged, sel, mode) = staging_snapshot.clone().unwrap_or_default();
            let avail = staging_avail.unwrap_or([true; 4]);
            draw_staging(f, c, area, &staged, sel, (mode, avail), &mut theme_hits)
        }
        Dialog::Working { text } => lines_dialog(f, c, area, 70, "Working", |w| {
            let mut l = wrapped(text, w, Style::default());
            l.push(Line::raw(""));
            l.push(Line::styled("The interface stays responsive. Esc cancels.", c.theme.muted()));
            (l, 0)
        }),
        Dialog::Quarantine(d) => {
            let want_h = area.height.saturating_sub(4).clamp(12, 26);
            let r = layout::dialog_rect(area, 104, want_h);
            let inner = dialog_shell(f, c, r, "Recover deleted conversations");
            let w = inner.width as usize;
            let list_h = (inner.height as usize).saturating_sub(5).max(1);
            let off = scroll_offset(d.sel, 0, list_h);
            let marked = d.marked();
            let head = if d.rows.is_empty() {
                "Nothing to recover: AgentTerm's trash holds no conversation. (Only deletions that kept a recoverable copy can be restored.)".to_string()
            } else if d.confirm {
                format!("Restore {marked} conversation(s) to their original places? Existing files are never overwritten. Confirm below.")
            } else {
                format!("{} recoverable · {marked} marked · click a row to mark it", d.rows.len())
            };
            let mut lines = vec![Line::styled(fit(&head, w), if d.confirm { c.theme.warning() } else { c.theme.secondary() })];
            for (i, row) in d.rows.iter().enumerate().skip(off).take(list_h) {
                let on = i == d.sel;
                let mark = if row.marked {
                    "[x]"
                } else if row.block.is_some() {
                    "[-]"
                } else {
                    "[ ]"
                };
                let when = crate::localtime::format_exact(row.rec.at, crate::localtime::local_offset);
                let name = row.rec.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let text = format!(
                    "{} {mark} {:<7} {}  batch {}  {}  {}",
                    if on { c.g.marker } else { " " },
                    one_line(&row.rec.agent, 7),
                    when,
                    row.rec.batch,
                    human_bytes(row.size),
                    one_line(&name, 60)
                );
                let style = if on {
                    c.theme.selected(true)
                } else if row.block.is_some() {
                    c.theme.muted()
                } else {
                    c.theme.surface()
                };
                lines.push(Line::styled(fit(&text, w), style));
                theme_hits.push((Rect { x: inner.x, y: inner.y + 1 + (i - off) as u16, width: inner.width, height: 1 }, Hit::Pick(i)));
            }
            f.render_widget(Paragraph::new(lines), inner);
            // Where the selected conversation came from, and why it may be blocked.
            let detail_y = inner.y + 1 + list_h as u16;
            let mut detail: Vec<Line<'static>> = Vec::new();
            if let Some(row) = d.rows.get(d.sel) {
                detail.push(Line::styled(fit(&format!("Original destination: {}", row.rec.original.display()), w), c.theme.muted()));
                match &row.block {
                    Some(b) => detail.push(Line::styled(fit(&format!("Cannot be restored: {}", b.describe()), w), c.theme.warning())),
                    None => detail.push(Line::styled(
                        fit("Can be restored: the location is free and inside the agent's history folder.", w),
                        c.theme.success(),
                    )),
                }
            }
            f.render_widget(Paragraph::new(detail), Rect { y: detail_y, height: 2.min(inner.height), ..inner });
            // Buttons: the same operations as the keys.
            let by = inner.y + inner.height.saturating_sub(2);
            let mut buttons: Vec<(String, Action)> = Vec::new();
            if d.confirm {
                buttons.push((format!("[Confirm restore {marked}]"), Action::QuarantineRestore));
                buttons.push(("[Back]".into(), Action::QuarantineBack));
            } else {
                buttons.push((
                    if marked > 0 { format!("[Restore {marked}]") } else { "[Restore selected]".to_string() },
                    Action::QuarantineRestore,
                ));
                buttons.push(("[Mark this batch]".into(), Action::QuarantineBatch));
                buttons.push(("[Mark all]".into(), Action::QuarantineAll));
                buttons.push(("[Close]".into(), Action::QuarantineClose));
            }
            let (mut x, mut spans) = (inner.x, Vec::new());
            for (label, action) in buttons {
                let bw = label.width() as u16;
                if x + bw > inner.x + inner.width {
                    break;
                }
                spans.push(Span::styled(
                    label,
                    if d.confirm && action == Action::QuarantineRestore { c.theme.warning() } else { c.theme.tab() },
                ));
                spans.push(Span::raw(" "));
                theme_hits.push((Rect { x, y: by, width: bw, height: 1 }, Hit::Action(action)));
                x += bw + 1;
            }
            f.render_widget(Paragraph::new(Line::from(spans)), Rect { y: by, height: 1, ..inner });
            f.render_widget(
                Paragraph::new(Line::styled(
                    fit("Space mark · b batch · a all · c clear · Enter restore (twice to confirm) · Esc back", w),
                    c.theme.muted(),
                )),
                Rect { y: by + 1, height: 1.min(inner.height), ..inner },
            );
            r
        }
        Dialog::Cleanup(d) => {
            let mut opt_lines = [0usize; 4];
            let r = lines_dialog(f, c, area, 92, "History cleanup", |w| {
                let target = match &d.target {
                    CleanTarget::All => "every agent".to_string(),
                    CleanTarget::Agent(a) => a.label().to_string(),
                    CleanTarget::Project(p) => format!("project {}", p.display()),
                };
                let mut l = wrapped(
                    &format!("Scope: {target}. Nothing is deleted until you review the exact list and confirm."),
                    w,
                    Style::default(),
                );
                l.push(Line::raw(""));
                for r in &d.rows {
                    let (txt, st) = if r.supported {
                        (format!("  {}: {} indexed conversation(s)", r.label, r.indexed), Style::default())
                    } else {
                        (format!("  {}: {} indexed · deletion is not supported, these are skipped", r.label, r.indexed), c.theme.warning())
                    };
                    l.extend(wrapped(&txt, w, st));
                }
                l.push(Line::raw(""));
                let mark = |on: bool| if on { "[x]" } else { "[ ]" };
                let opts = [
                    format!("{} Keep favorites (f)", mark(d.keep_favorites)),
                    format!("{} COMPLETE cleanup: also favorites and archived conversations (c)", mark(d.complete)),
                    format!("{} Keep a recoverable copy in AgentTerm's trash instead of deleting outright (b)", mark(d.backup)),
                    "[ Preview what would be deleted ] (Enter / p)".to_string(),
                ];
                for (i, t) in opts.iter().enumerate() {
                    opt_lines[i] = l.len();
                    let on = d.sel == i;
                    l.push(Line::styled(
                        format!("{} {}", if on { c.g.marker } else { " " }, fit(t, w.saturating_sub(2))),
                        if on { c.theme.selected(true) } else { Style::default() },
                    ));
                }
                l.push(Line::raw(""));
                let note = if d.complete {
                    "Complete cleanup includes favorites and archived conversations. Only running, recently used, unsafe or unsupported conversations stay, and the preview lists them. Confirming needs the phrase DELETE ALL."
                } else {
                    "Standard cleanup keeps favorites and archived conversations. Running or recently used conversations are always skipped."
                };
                l.extend(wrapped(note, w, c.theme.muted()));
                l.extend(wrapped("This removes the agent's conversation files and AgentTerm's own records of them (index, favorites, aliases). Credentials, settings, projects and AgentTerm's existing trash are never touched. Click a line or use the keys; Esc cancels.", w, c.theme.muted()));
                (l, 0)
            });
            for (i, line) in opt_lines.iter().enumerate() {
                let y = r.y + 1 + *line as u16;
                if y + 1 < r.y + r.height {
                    theme_hits.push((Rect { x: r.x + 1, y, width: r.width.saturating_sub(2), height: 1 }, Hit::Pick(i)));
                }
            }
            r
        }
        Dialog::Delete { plan, typed } => {
            let bulk = plan.requires_typed_confirmation();
            modal_input = bulk;
            lines_dialog(f, c, area, 90, "Delete conversations", |w| {
                let mut l = wrapped(&format!("Scope: {}", plan.scope.label()), w, Style::default());
                for (a, p, n) in plan.groups() {
                    l.push(Line::raw(format!("  {a} / profile {p}: {n} conversation(s)")));
                }
                let n = plan.deletable_count();
                let t = plan.tally();
                l.push(Line::raw(format!("  To delete: {n} ({} of history files)", human_bytes(t.bytes))));
                if t.kept_favorites + t.kept_archived > 0 {
                    l.push(Line::raw(format!("  Kept as requested: {} favorite(s), {} archived", t.kept_favorites, t.kept_archived)));
                }
                if t.active + t.unsupported + t.unsafe_or_missing > 0 {
                    l.push(Line::styled(
                        format!(
                            "  Skipped for safety: {} running or recently used, {} unsupported agent, {} unsafe or missing",
                            t.active, t.unsupported, t.unsafe_or_missing
                        ),
                        c.theme.warning(),
                    ));
                }
                let mut unsupported: Vec<(String, usize)> = Vec::new();
                for i in plan.blocked().filter(|i| i.block == Some(crate::deletion::Block::UnsupportedAgent)) {
                    let a = i.session.agent.label().to_string();
                    match unsupported.iter_mut().find(|(x, _)| *x == a) {
                        Some(e) => e.1 += 1,
                        None => unsupported.push((a, 1)),
                    }
                }
                for (a, k) in unsupported {
                    l.push(Line::styled(format!("    {a}: {k} skipped, AgentTerm cannot delete this agent's history"), c.theme.warning()));
                }
                if plan.options.complete {
                    l.extend(wrapped("COMPLETE CLEANUP: favorites and archived conversations are included.", w, c.theme.error()));
                }
                if app_hidden > 0 {
                    l.extend(wrapped(
                        &format!(
                            "{app_hidden} selected conversation(s) are hidden by the current search or view; they are included below."
                        ),
                        w,
                        c.theme.warning(),
                    ));
                }
                for i in plan.blocked().filter(|i| i.block.as_ref().is_some_and(|b| !b.is_preserved())).take(4) {
                    let name = one_line(i.session.display_title(), 28);
                    l.extend(wrapped(
                        &format!("  - {name}: {}", i.block.as_ref().map(|b| b.describe()).unwrap_or_default()),
                        w,
                        c.theme.warning(),
                    ));
                }
                let hard = plan.blocked().filter(|i| i.block.as_ref().is_some_and(|b| !b.is_preserved())).count();
                if hard > 4 {
                    l.push(Line::styled(format!("  ... and {} more skipped", hard - 4), c.theme.muted()));
                }
                l.push(Line::raw(""));
                if plan.recoverable() {
                    l.extend(wrapped("Mode: QUARANTINE (recoverable copy). Files move to AgentTerm's trash folder (with a manifest of original paths) and can be moved back by hand; the agent no longer lists them and AgentTerm's index, favorites and aliases for them are removed. Tab switches to permanent.", w, Style::default()));
                } else {
                    l.extend(wrapped(
                        "Mode: PERMANENT. Files are removed and cannot be recovered (not securely erased). Tab switches to quarantine.",
                        w,
                        c.theme.error(),
                    ));
                }
                for warn in plan.activity_warnings() {
                    l.extend(wrapped(&format!("! {warn}"), w, c.theme.warning()));
                }
                l.extend(wrapped("This deletes the local conversation record only. The agent's own metadata (for Codex: its thread database state_*.sqlite and session_index.jsonl; prompt-history files), cloud or remote copies, settings, credentials and projects are not touched, so the agent may still list the thread and traces of the conversation may remain. AgentTerm never closes agents: close the affected ones yourself first.", w, c.theme.muted()));
                if plan.activity.iter().any(|(_, a)| *a == crate::procscan::Activity::Uncertain) && plan.is_bulk() {
                    let state = if plan.agents_closed { "confirmed closed" } else { "NOT confirmed" };
                    l.push(Line::styled(format!("a = toggle \"I closed the affected agents\" ({state})"), c.theme.warning()));
                }
                l.push(Line::raw(""));
                let focus = l.len();
                if n == 0 {
                    l.push(Line::styled("Nothing can be deleted. Esc closes.", c.theme.warning()));
                } else if bulk {
                    l.push(input_line(c, &format!("Type {} then Enter: ", plan.confirmation_phrase()), typed, w, true));
                    l.push(Line::styled("Esc = cancel (default)", c.theme.muted()));
                } else {
                    l.push(Line::styled("y = delete this conversation · Esc or Enter = cancel (default)", c.theme.warning()));
                }
                (l, focus)
            })
        }
        Dialog::ActiveWarn { lines, .. } => lines_dialog(f, c, area, 84, "Already running", |w| {
            let mut l = Vec::new();
            for t in lines.iter() {
                l.extend(wrapped(&format!("! {t}"), w, c.theme.warning()));
            }
            l.push(Line::raw(""));
            l.extend(wrapped("Opening the same session twice can make two agents write to one conversation.", w, Style::default()));
            let focus = l.len();
            l.extend(wrapped("Enter = launch anyway · Esc = cancel", w, c.theme.muted()));
            (l, focus)
        }),
        Dialog::Info { title, text } => lines_dialog(f, c, area, 88, title, |w| {
            let mut l = Vec::new();
            for t in text.lines() {
                l.extend(wrapped(&one_line(t, 400), w, Style::default()));
            }
            (l, 0)
        }),
        Dialog::Confirm { text, .. } => lines_dialog(f, c, area, 70, "Confirm", |w| {
            let mut l = wrapped(text, w, c.theme.warning());
            l.push(Line::raw(""));
            let focus = l.len();
            l.extend(wrapped("Enter / y = confirm · Esc / n = cancel", w, c.theme.muted()));
            (l, focus)
        }),
        Dialog::AgentPath { agent, text } => {
            modal_input = true;
            let title = format!("{} executable", agent.label());
            lines_dialog(f, c, area, 90, &title, |w| {
                let mut l = vec![input_line(c, "Path: ", text, w, true), Line::raw("")];
                l.extend(wrapped("Full path to an existing executable. Empty = search PATH. Enter save · Esc cancel", w, c.theme.muted()));
                (l, 0)
            })
        }
        Dialog::WsName { purpose, text } => {
            modal_input = true;
            let title = match purpose {
                WsPurpose::SaveNew(_) => "Save workspace",
                WsPurpose::Rename(_) => "Rename workspace",
                WsPurpose::Duplicate(_) => "Duplicate workspace",
            };
            lines_dialog(f, c, area, 64, title, |w| {
                let mut l = vec![input_line(c, "Name: ", text, w, true), Line::raw("")];
                l.extend(wrapped("Enter save · Esc cancel", w, c.theme.muted()));
                (l, 0)
            })
        }
        Dialog::WsEdit { ws, row, editing, is_new } => {
            modal_input = true;
            let statuses = ws_statuses;
            lines_dialog(f, c, area, 90, if *is_new { "New workspace" } else { "Edit workspace" }, |w| {
                let mark = |i: usize| if *row == i { c.g.marker } else { " " };
                let mut l = vec![
                    {
                        let mut ln = input_line(c, &format!("{} Name: ", mark(0)), &ws.name, w, *editing && *row == 0);
                        ln.spans.insert(0, Span::raw(""));
                        ln
                    },
                    Line::from(vec![
                        Span::raw(format!("{} ", mark(1))),
                        Span::styled("Layout: ", c.theme.muted()),
                        Span::raw(ws.layout.label().to_string()),
                        Span::styled("  (Space toggles)", c.theme.muted()),
                    ]),
                ];
                let mut focus = *row;
                let n = ws.entries.len();
                for (i, e) in ws.entries.iter().enumerate() {
                    let r = i + 2;
                    if *row == r {
                        focus = l.len();
                    }
                    let what = match &e.session {
                        Some(id) => format!("resume {}", one_line(id, 12)),
                        None => "new session".to_string(),
                    };
                    let label = format!("{} {}. {}: {what} · dir ", mark(r), i + 1, e.agent.label());
                    l.push(input_line(c, &label, &e.dir, w, *editing && *row == r));
                    let meta: Vec<String> =
                        [e.profile.as_ref().map(|p| format!("profile {}", one_line(p, 30))), e.provider.clone(), e.model.clone()]
                            .into_iter()
                            .flatten()
                            .collect();
                    if !meta.is_empty() {
                        l.push(Line::styled(format!("      {}", meta.join(" · ")), c.theme.muted()));
                    }
                    if let Some((_, st)) = statuses.get(i) {
                        let style = if st.is_ready() { c.theme.success() } else { c.theme.warning() };
                        let pre = if st.is_ready() { "      ok: " } else { "      ! " };
                        l.extend(wrapped(&format!("{pre}{}", st.describe()), w, style));
                    }
                }
                if *row == n + 2 {
                    focus = l.len();
                }
                l.push(Line::styled(format!("{} [ + Add entry ]", mark(n + 2)), c.theme.button()));
                if *row == n + 3 {
                    focus = l.len();
                }
                l.push(Line::styled(format!("{} [ Save ]", mark(n + 3)), c.theme.button()));
                l.push(Line::raw(""));
                l.extend(wrapped(
                    "Up/Down move · Enter pick session / edit name · a add entry · x remove · < > reorder · g change agent · d directory · b browse · n new session · p profile · Space layout · s save · l launch · L save+launch · Esc cancel",
                    w,
                    c.theme.muted(),
                ));
                (l, focus)
            })
        }
        Dialog::DirBrowser(b) => {
            modal_input = true;
            let want_h = area.height.saturating_sub(4).clamp(10, 30);
            let r = layout::dialog_rect(area, 100, want_h);
            let inner = dialog_shell(f, c, r, "Choose folder");
            let w = inner.width as usize;
            let mut head: Vec<Line<'static>> = Vec::new();
            if b.path_input {
                head.push(input_line(c, "Path: ", &b.path_text, w, true));
            } else {
                head.push(Line::styled(fit(&format!("Folder: {}", b.title_path()), w), c.theme.secondary()));
                head.push(input_line(c, "Filter: ", &b.filter, w, true));
            }
            let status = if let Some(e) = &b.error {
                Line::styled(fit(&format!("! {e}"), w), c.theme.warning())
            } else if b.loading {
                Line::styled(fit("Loading...", w), c.theme.muted())
            } else {
                let more = if b.truncated { " (first matches only; type to filter)" } else { "" };
                Line::styled(
                    fit(
                        &format!(
                            "{} folder(s){more}{}",
                            b.rows
                                .iter()
                                .filter(|e| matches!(e.kind, crate::dirbrowser::EntryKind::Dir | crate::dirbrowser::EntryKind::Link))
                                .count(),
                            if b.show_hidden { " · hidden shown" } else { "" }
                        ),
                        w,
                    ),
                    c.theme.muted(),
                )
            };
            head.push(status);
            let list_top = inner.y + head.len() as u16;
            let list_h = (inner.height as usize).saturating_sub(head.len() + 2).max(1);
            b.offset = scroll_offset(b.sel, b.offset, list_h);
            f.render_widget(Paragraph::new(head), inner);
            let mut lines = Vec::new();
            for (i, e) in b.rows.iter().enumerate().skip(b.offset).take(list_h) {
                let on = i == b.sel;
                let tag = match e.kind {
                    crate::dirbrowser::EntryKind::SelectHere => "[select]",
                    crate::dirbrowser::EntryKind::Parent => "[up]",
                    crate::dirbrowser::EntryKind::Link => "[link]",
                    crate::dirbrowser::EntryKind::Drive => "[drive]",
                    crate::dirbrowser::EntryKind::Recent => "[recent]",
                    crate::dirbrowser::EntryKind::Dir => "",
                };
                let text = format!("{} {tag} {}", if on { c.g.marker } else { " " }, one_line(&e.name, 120));
                lines.push(Line::styled(fit(&text, w), if on { c.theme.selected(true) } else { c.theme.surface() }));
                theme_hits.push((Rect { x: inner.x, y: list_top + (i - b.offset) as u16, width: inner.width, height: 1 }, Hit::Pick(i)));
            }
            f.render_widget(Paragraph::new(lines), Rect { y: list_top, height: list_h as u16, ..inner });
            let foot_y = inner.y + inner.height.saturating_sub(2);
            f.render_widget(
                Paragraph::new(vec![
                    Line::styled(fit("Type filters · Enter open/select · Left up · Tab type a path · Ctrl+T hidden · Ctrl+D drives · Ctrl+O home · Ctrl+R recent · Esc cancel", w), c.theme.muted()),
                ]),
                Rect { y: foot_y, height: 2.min(inner.height), ..inner },
            );
            r
        }
        Dialog::Palette { query, sel } => {
            modal_input = true;
            let items = super::app::palette_items(query);
            let want_h = (items.len() as u16 + 5).clamp(8, area.height.saturating_sub(4).max(8));
            let r = layout::dialog_rect(area, 70, want_h);
            let inner = dialog_shell(f, c, r, "Command palette");
            let w = inner.width as usize;
            let list_h = (inner.height as usize).saturating_sub(3).max(1);
            *sel = (*sel).min(items.len().saturating_sub(1));
            let off = scroll_offset(*sel, 0, list_h);
            page = Some(list_h);
            let mut lines = vec![input_line(c, "> ", query, w, true)];
            if items.is_empty() {
                lines.push(Line::styled(fit("No matching action.", w), c.theme.muted()));
            }
            for (i, a) in items.iter().enumerate().skip(off).take(list_h) {
                let on = i == *sel;
                let text = format!("{} {}", if on { c.g.marker } else { " " }, a.label());
                lines.push(Line::styled(fit(&text, w), if on { c.theme.selected(true) } else { c.theme.surface() }));
                theme_hits.push((Rect { x: inner.x, y: inner.y + 1 + (i - off) as u16, width: inner.width, height: 1 }, Hit::Pick(i)));
            }
            f.render_widget(Paragraph::new(lines), inner);
            f.render_widget(
                Paragraph::new(Line::styled(fit("Type to filter · Enter run · Esc close", w), c.theme.muted())),
                Rect { y: inner.y + inner.height.saturating_sub(1), height: 1.min(inner.height), ..inner },
            );
            r
        }
        Dialog::Settings { sel, edit, note } => {
            modal_input = true;
            let want_h = area.height.saturating_sub(4).clamp(10, 24);
            let r = layout::dialog_rect(area, 90, want_h);
            let inner = dialog_shell(f, c, r, "Settings");
            let w = inner.width as usize;
            let list_h = (inner.height as usize).saturating_sub(3).max(1);
            let off = scroll_offset(*sel, 0, list_h);
            let mut lines: Vec<Line<'static>> = Vec::new();
            for (i, st) in crate::settings::ALL.iter().enumerate().skip(off).take(list_h) {
                let on = i == *sel;
                let mut val = st.current(&app_cfg);
                if val.is_empty() {
                    val = "(default / PATH)".into();
                }
                if on && let Some(t) = edit {
                    val = format!("{t}{}", c.g.cursor);
                }
                let tag = if st.restart_required() { "  [restart]" } else { "" };
                let text = format!("{} {:<24} {}{tag}", if on { c.g.marker } else { " " }, st.label(), one_line(&val, 200));
                lines.push(Line::styled(fit(&text, w), if on { c.theme.selected(true) } else { c.theme.surface() }));
                theme_hits.push((Rect { x: inner.x, y: inner.y + (i - off) as u16, width: inner.width, height: 1 }, Hit::Pick(i)));
            }
            f.render_widget(Paragraph::new(lines), inner);
            let foot = vec![
                Line::styled(fit(note, w), c.theme.warning()),
                Line::styled(
                    fit(
                        if edit.is_some() {
                            "Esc cancel · Type a value · Enter save"
                        } else {
                            "Esc close · Up/Down move · Left/Right or Space change · Enter edit"
                        },
                        w,
                    ),
                    c.theme.muted(),
                ),
            ];
            f.render_widget(
                Paragraph::new(foot),
                Rect { y: inner.y + inner.height.saturating_sub(2), height: 2.min(inner.height), ..inner },
            );
            r
        }
        Dialog::Export(d) => {
            modal_input = true;
            lines_dialog(f, c, area, 90, "Export conversation", |w| {
                let mut l = wrapped(crate::export::CONFIDENTIALITY_WARNING, w, c.theme.warning());
                l.push(Line::raw(""));
                l.push(Line::styled(fit(&format!("Session: {}", one_line(d.session.display_title(), 80)), w), c.theme.secondary()));
                l.push(Line::styled(
                    fit(
                        &format!(
                            "Format: {} (Tab changes)",
                            match d.format {
                                crate::export::Format::Text => "txt",
                                crate::export::Format::Markdown => "md",
                                crate::export::Format::Json => "json",
                            }
                        ),
                        w,
                    ),
                    c.theme.surface(),
                ));
                l.push(input_line(c, "Save to (new file): ", &d.dest, w, true));
                if let Some(e) = &d.error {
                    l.extend(wrapped(&format!("! {e}"), w, c.theme.warning()));
                }
                l.push(Line::raw(""));
                l.extend(wrapped(
                    "Only visible messages are written, never uploaded. Existing files are never overwritten. Enter export · Esc cancel",
                    w,
                    c.theme.muted(),
                ));
                let focus = l.len();
                (l, focus)
            })
        }
        Dialog::WsPick(p) => {
            modal_input = true;
            let want_h = (area.height.saturating_sub(4)).clamp(10, 30);
            let r = layout::dialog_rect(area, 100, want_h);
            let title = format!("Pick {} session", p.agent.label());
            let inner = dialog_shell(f, c, r, &title);
            let w = inner.width as usize;
            let mut lines: Vec<Line<'static>> = Vec::new();
            let scope = if p.project_only { "this project" } else { "all projects" };
            lines.push(input_line(c, "Search: ", &p.query, w, true));
            lines.push(Line::styled(fit(&format!("{} match(es) · scope: {scope} (Tab toggles)", p.rows.len()), w), c.theme.muted()));
            let footer = 2usize;
            let preview_h = if inner.height >= 18 { 5 } else { 0 };
            let list_h = (inner.height as usize).saturating_sub(lines.len() + footer + preview_h).max(1);
            let start = if p.rows.len() <= list_h { 0 } else { (p.sel + 1).saturating_sub(list_h).min(p.rows.len() - list_h) };
            let now = now_epoch();
            let list_top = inner.y + lines.len() as u16;
            if p.rows.is_empty() {
                lines.push(Line::styled(fit("No sessions match. Type to search, Tab widens the scope.", w), c.theme.muted()));
            }
            for (i, s) in p.rows.iter().enumerate().skip(start).take(list_h) {
                let on = i == p.sel;
                let mut tags = String::new();
                if s.archived {
                    tags.push_str(" [archived]");
                }
                match p.issues.get(i).and_then(|x| x.as_ref()) {
                    Some(why) => tags.push_str(&format!(" · cannot resume: {}", one_line(why, 40))),
                    None => tags.push_str(" · resumable"),
                }
                let profile = s.profile_id.as_deref().map(|x| format!(" · {}", one_line(x, 20))).unwrap_or_default();
                let text = format!(
                    "{} {} · {} · {}{profile}{tags}",
                    if on { c.g.marker } else { " " },
                    one_line(s.display_title(), 40),
                    one_line(s.project_name.as_deref().unwrap_or("-"), 20),
                    fmt_age((now - s.updated_at).max(0)),
                );
                let style = if on { c.theme.selected(true) } else { c.theme.surface() };
                lines.push(Line::styled(fit(&text, w), style));
                theme_hits.push((Rect { x: inner.x, y: list_top + (i - start) as u16, width: inner.width, height: 1 }, Hit::Pick(i)));
            }
            f.render_widget(Paragraph::new(lines), inner);
            let mut tail: Vec<Line<'static>> = Vec::new();
            if preview_h > 0 {
                for l in preview_lines(&c.theme, &c.g, &p.preview, w).into_iter().take(preview_h) {
                    tail.push(l);
                }
            }
            let foot_y = inner.y + inner.height.saturating_sub(footer as u16 + preview_h as u16);
            f.render_widget(Paragraph::new(tail), Rect { y: foot_y + footer as u16, height: preview_h as u16, ..inner });
            let foot = vec![Line::styled(
                fit("Type to search · ↑/↓ move · Tab scope · Enter choose · double-click choose · Esc back", w),
                c.theme.muted(),
            )];
            f.render_widget(Paragraph::new(foot), Rect { y: foot_y, height: 1, ..inner });
            r
        }
        Dialog::Profiles { session, sel } => {
            let (rows, all) = (prof_rows, all_profiles);
            lines_dialog(f, c, area, 92, if session.is_some() { "Resume with profile" } else { "Profiles" }, |w| {
                let mut l: Vec<Line<'static>> = Vec::new();
                match session {
                    Some(s) => {
                        let owner = s.profile_id.as_deref().map(|p| one_line(p, 40)).unwrap_or_else(|| "unknown".into());
                        l.extend(wrapped(
                            &format!("Session: {} · recorded profile: {owner}", one_line(s.display_title(), 50)),
                            w,
                            c.theme.secondary(),
                        ));
                    }
                    None => l.extend(wrapped("No session selected: showing configured profiles.", w, c.theme.secondary())),
                }
                l.push(Line::raw(""));
                let mut focus = 0;
                for (i, p) in rows.iter().enumerate() {
                    let on = i == *sel;
                    let mut tags: Vec<String> = Vec::new();
                    if p.active {
                        tags.push("active login".into());
                    }
                    tags.push(match &p.config_dir {
                        Some(d) => format!("config root {}", one_line(&d.to_string_lossy(), 50)),
                        None => "default location".into(),
                    });
                    if session.as_ref().and_then(|s| s.profile_id.as_deref()) == Some(p.id.as_str()) {
                        tags.push("session owner".into());
                    }
                    let text = format!(
                        "{} {} [{}] {} · {}",
                        if on { c.g.marker } else { " " },
                        one_line(&p.label, 40),
                        p.agent.label(),
                        one_line(&p.id, 30),
                        tags.join(" · ")
                    );
                    if on {
                        focus = l.len();
                    }
                    l.push(Line::styled(fit(&text, w), if on { c.theme.selected(true) } else { c.theme.surface() }));
                    if on && let Some(s) = session {
                        use crate::profiles::Compat;
                        let (txt, style) = match crate::profiles::launch_compat(s.profile_id.as_deref(), p, &all) {
                            Compat::Ok => ("compatible: the session belongs to this profile".to_string(), c.theme.success()),
                            Compat::Warn(m) => (format!("warning: {m}"), c.theme.warning()),
                            Compat::Block(m) => (format!("blocked: {m}"), c.theme.error()),
                        };
                        l.extend(wrapped(&format!("    {txt}"), w, style));
                    }
                }
                if rows.is_empty() {
                    l.push(Line::styled("No profiles found.", c.theme.muted()));
                }
                l.push(Line::raw(""));
                l.extend(wrapped(
                    "AgentTerm never switches accounts or reads credentials; organization metadata is attribution, not proof of login. Enter = resume · Esc = close",
                    w,
                    c.theme.muted(),
                ));
                (l, focus)
            })
        }
        Dialog::Theme { sel, original } => {
            let ids = ThemeId::ALL;
            let r = layout::dialog_rect(area, 56, ids.len() as u16 + 5);
            let inner = dialog_shell(f, c, r, "Theme");
            let w = inner.width as usize;
            let rows = inner.height.saturating_sub(2) as usize;
            let start = if rows >= ids.len() { 0 } else { (*sel + 1).saturating_sub(rows) };
            let mut lines = Vec::new();
            for (i, id) in ids.iter().enumerate().skip(start).take(rows) {
                let cand = theme_now.with_id(*id);
                let on = i == *sel;
                let style = if on { cand.selected(true) } else { cand.surface() };
                let swatch = if cand.icons { "██" } else { "##" };
                let current = if *id == original.id { " (current)" } else { "" };
                let text = fit(&format!("{} {}{current}", if on { c.g.marker } else { " " }, id.label()), w.saturating_sub(11));
                let pad = w.saturating_sub(text.width() + 9);
                lines.push(Line::from(vec![
                    Span::styled(text, style),
                    Span::styled(" ".repeat(pad), style),
                    Span::styled(swatch, cand.agent(AgentId::CODEX)),
                    Span::styled(" ", style),
                    Span::styled(swatch, cand.agent(AgentId::CLAUDE)),
                    Span::styled(" ", style),
                    Span::styled(swatch, cand.accent()),
                    Span::styled(" ", style),
                ]));
                theme_hits.push((Rect { x: inner.x, y: inner.y + (i - start) as u16, width: inner.width, height: 1 }, Hit::ThemeItem(i)));
            }
            f.render_widget(Paragraph::new(lines), Rect { height: rows as u16, ..inner });
            let foot = vec![
                Line::styled(fit(&format!("Color mode: {}", mode_name(theme_now.mode)), w), c.theme.muted()),
                Line::styled(fit("↑/↓ preview · Enter apply & save · Esc cancel", w), c.theme.muted()),
            ];
            f.render_widget(
                Paragraph::new(foot),
                Rect { y: inner.y + inner.height.saturating_sub(2), height: 2.min(inner.height), ..inner },
            );
            r
        }
    };
    if let Some(p) = page {
        app.dialog_page = p;
    }
    if modal_input {
        app.hits.push((r, Hit::Noop));
    } else {
        app.hits.push((area, Hit::Dismiss));
        app.hits.push((r, Hit::Noop));
    }
    app.hits.extend(theme_hits);
}

fn mode_name(m: super::theme::ColorMode) -> &'static str {
    use super::theme::ColorMode::*;
    match m {
        Auto => "auto",
        TrueColor => "truecolor",
        Ansi256 => "ansi256",
        Ansi16 => "ansi16",
        None => "none",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_respects_width_and_unicode() {
        assert_eq!(fit("hello", 10), "hello");
        assert_eq!(fit("hello world", 6), "hello…");
        assert!(fit("日本語のタイトル", 7).width() <= 7);
        assert_eq!(fit("abc", 0), "");
    }

    #[test]
    fn tail_fit_keeps_the_end() {
        assert_eq!(tail_fit("abcdef", 3), "def");
        assert_eq!(tail_fit("abc", 10), "abc");
        assert!(tail_fit("日本語のタイトル", 7).width() <= 7);
        assert_eq!(tail_fit("abc", 0), "");
    }

    #[test]
    fn wrap_bounds_lines() {
        let lines = wrap("the quick brown fox jumps over the lazy dog", 12);
        assert!(lines.iter().all(|l| l.width() <= 12), "{lines:?}");
        assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
        let long = wrap(&"x".repeat(30), 10);
        assert_eq!(long.len(), 3);
    }

    #[test]
    fn highlight_marks_case_insensitive_matches() {
        let base = Style::default();
        let hl = Style::default().add_modifier(Modifier::BOLD);
        let spans = highlight("Fix the Parser bug", &["parser".into(), "fix".into()], base, hl);
        let marked: Vec<&str> = spans.iter().filter(|s| s.style == hl).map(|s| s.content.as_ref()).collect();
        assert_eq!(marked, ["Fix", "Parser"]);
        assert_eq!(spans.iter().map(|s| s.content.as_ref()).collect::<String>(), "Fix the Parser bug");
        assert_eq!(highlight("abc", &[], base, hl).len(), 1);
        assert_eq!(highlight("日本語", &["本".into()], base, hl).len(), 3);
    }

    #[test]
    fn buttons_flow_without_overflow() {
        for w in [10u16, 20, 30, 44, 60, 120] {
            for rows in [1u16, 2, 3] {
                for (label, _, x, row) in layout_buttons(w, rows) {
                    assert!(x + label.width() as u16 <= w, "w={w}");
                    assert!(row < rows);
                }
            }
        }
        assert_eq!(layout_buttons(200, 1).len(), BUTTONS.len());
        assert!(layout_buttons(44, 3).len() >= 5);
    }

    #[test]
    fn too_small_message_fits() {
        for (w, h) in [(39u16, 20u16), (30, 10), (20, 5), (5, 1), (40, 6), (1, 1)] {
            let lines = too_small_lines(w, h);
            assert!(lines.len() <= h as usize);
            assert!(lines.iter().all(|l| l.width() <= w as usize), "{w}x{h}: {lines:?}");
        }
        assert!(too_small_lines(30, 10)[0].contains("too small"));
    }
}
