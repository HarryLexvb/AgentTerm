//! Terminal UI: state (`app`), rendering (`ui`) and the event loop.
pub mod app;
pub mod layout;
pub mod menu;
pub mod theme;
pub mod ui;

use crate::agents::AgentAdapter;
use crate::config::Config;
use crate::error::{Result, io_err};
use crate::platform::AppPaths;
use app::{App, Msg};
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use std::io::stdout;
use std::sync::mpsc;
use std::time::Duration;

/// Restores the terminal on drop (normal exit, error return or panic unwinding).
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> std::io::Result<TerminalGuard> {
        enable_raw_mode()?;
        let guard = TerminalGuard;
        execute!(stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(stdout(), DisableMouseCapture, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

/// Restores the terminal before the panic message prints, so the message lands on the normal screen.
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
        default_hook(info);
    }));
}

/// Hidden verification entry point (`agentterm __selftest <ok|error|panic|render-panic>`): enters the real terminal
/// guard exactly like `run`, fails in the requested way, and reports whether raw mode was restored afterwards.
pub fn selftest(mode: &str) -> Result<()> {
    install_panic_hook();
    let mode_owned = mode.to_string();
    let outcome = std::panic::catch_unwind(move || -> Result<()> {
        let _guard = TerminalGuard::enter().map_err(io_err("initializing terminal"))?;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(stdout())).map_err(io_err("initializing terminal"))?;
        terminal.draw(|f| f.render_widget(ratatui::widgets::Paragraph::new("agentterm selftest"), f.area())).map_err(io_err("drawing"))?;
        match mode_owned.as_str() {
            "error" => Err(crate::error::Error::Invalid("selftest: recoverable error".into())),
            "panic" => panic!("selftest: deliberate panic"),
            "render-panic" => {
                let _ = terminal.draw(|_| panic!("selftest: deliberate render panic"));
                Ok(())
            }
            _ => Ok(()),
        }
    });
    let raw = ratatui::crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    println!("SELFTEST mode={mode} raw_mode_after={raw}");
    match outcome {
        Ok(r) => r,
        Err(_) => Err(crate::error::Error::Invalid("selftest: panic was caught and reported".into())),
    }
}

pub fn run(paths: AppPaths, cfg: Config, adapters: Vec<Box<dyn AgentAdapter>>, start_view: app::View) -> Result<()> {
    let store = crate::storage::Store::open(&paths)?;
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut app = App::new(store, paths.clone(), cfg, adapters, tx, start_view);
    app.reload();
    app.start_refresh();
    app.start_discovery(false);
    app.start_sync();

    install_panic_hook();

    // crossterm drops every color when NO_COLOR is set; honor the resolved mode instead so an explicit
    // `color_mode` in the config still wins while `auto` + NO_COLOR resolves to monochrome on its own.
    ratatui::crossterm::style::Colored::set_ansi_color_disabled(app.theme.mode == theme::ColorMode::None);
    let _guard = TerminalGuard::enter().map_err(io_err("initializing terminal"))?;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(stdout())).map_err(io_err("initializing terminal"))?;
    let mut dirty = true;
    while !app.quit {
        if dirty {
            terminal.draw(|f| ui::draw(f, &mut app)).map_err(io_err("drawing"))?;
            dirty = false;
        }
        // Event-driven: block until input or a background message; no busy redraw.
        if event::poll(Duration::from_millis(250)).map_err(io_err("polling input"))? {
            // Drain whatever is already queued (resize bursts, pasted text) so one redraw covers it all.
            let mut handled = 0;
            let mut redraw = false;
            loop {
                match event::read().map_err(io_err("reading input"))? {
                    Event::Key(k) if k.kind != KeyEventKind::Release => {
                        app.on_key(k);
                        redraw = true;
                    }
                    // Mouse handling sets the app's dirty flag itself: pointer motion does not redraw.
                    Event::Mouse(m) => app.on_mouse(m),
                    // The next draw reads the live viewport; every rectangle and hitbox is recomputed from it.
                    Event::Resize(..) => redraw = true,
                    _ => {}
                }
                handled += 1;
                if app.quit || handled >= 256 || !event::poll(Duration::ZERO).map_err(io_err("polling input"))? {
                    break;
                }
            }
            dirty |= redraw;
        }
        while let Ok(msg) = rx.try_recv() {
            app.on_msg(msg);
            dirty = true;
        }
        app.tick();
        if app.take_dirty() {
            dirty = true;
        }
        // Terminal clipboard request (Copy session ID), written between frames.
        if let Some(seq) = app.pending_osc.take() {
            use std::io::Write;
            let mut out = stdout();
            let _ = out.write_all(seq.as_bytes());
            let _ = out.flush();
        }
    }
    // Controlled shutdown: stop a launch before its next terminal command and wait for the worker. Tabs and panes that
    // already started are never touched.
    if let Some(l) = app.launch.take() {
        l.job.shutdown();
    }
    // A running cleanup stops before its next conversation; completed removals stay removed.
    app.clean = None;
    if let Some(mut h) = app.sync.take() {
        h.shutdown();
    }
    Ok(())
}
