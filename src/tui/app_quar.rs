//! The "Recover deleted conversations" dialog: lists AgentTerm's quarantine, marks conversations (one by one or a whole
//! deletion batch) and restores them after an explicit confirmation. All path and identity rules live in
//! `quarantine`; this module only drives them. Copying runs on a worker thread and the index is reconciled by the
//! regular incremental refresh afterwards.
use super::*;
use crate::quarantine::{self, Block, Record};

#[derive(Clone, Debug)]
pub struct QuarRow {
    pub rec: Record,
    /// Why this record cannot be restored right now (checked when the dialog opens and again at restore time).
    pub block: Option<Block>,
    /// Identity (size) seen by the preview; the restore refuses a file that changed since.
    pub size: u64,
    pub marked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct QuarDlg {
    pub rows: Vec<QuarRow>,
    pub sel: usize,
    /// Second step: the exact list is shown and restoring needs one more explicit click or key.
    pub confirm: bool,
}

impl QuarDlg {
    pub fn marked(&self) -> usize {
        self.rows.iter().filter(|r| r.marked).count()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuarOp {
    Up,
    Down,
    Home,
    End,
    /// Select row `i` (mouse) and toggle its mark.
    Pick(usize),
    Toggle,
    MarkBatch,
    MarkAll,
    Clear,
    /// First press asks for confirmation, the second one restores.
    Restore,
    Back,
    Close,
}

impl QuarOp {
    pub fn from_action(a: Action) -> Option<QuarOp> {
        Some(match a {
            Action::QuarantineBatch => QuarOp::MarkBatch,
            Action::QuarantineRestore => QuarOp::Restore,
            Action::QuarantineBack => QuarOp::Back,
            Action::QuarantineClose => QuarOp::Close,
            Action::QuarantineAll => QuarOp::MarkAll,
            _ => return None,
        })
    }

    fn from_key(code: KeyCode) -> Option<QuarOp> {
        Some(match code {
            KeyCode::Up => QuarOp::Up,
            KeyCode::Down => QuarOp::Down,
            KeyCode::Home => QuarOp::Home,
            KeyCode::End => QuarOp::End,
            KeyCode::Char(' ') => QuarOp::Toggle,
            KeyCode::Char('b') => QuarOp::MarkBatch,
            KeyCode::Char('a') => QuarOp::MarkAll,
            KeyCode::Char('c') => QuarOp::Clear,
            KeyCode::Enter | KeyCode::Char('r') => QuarOp::Restore,
            KeyCode::Esc | KeyCode::Char('q') => QuarOp::Back,
            _ => return None,
        })
    }
}

impl App {
    fn trash_dir(&self) -> PathBuf {
        self.paths.data_dir.join("trash")
    }

    pub fn open_quarantine(&mut self) {
        let trash = self.trash_dir();
        let rows: Vec<QuarRow> = quarantine::list(&trash)
            .into_iter()
            .map(|rec| match quarantine::validate(&rec, &trash, &self.adapters) {
                Ok(size) => QuarRow { rec, block: None, size, marked: false },
                Err(b) => QuarRow { size: rec.size, rec, block: Some(b), marked: false },
            })
            .collect();
        self.dialog = Some(Dialog::Quarantine(Box::new(QuarDlg { rows, sel: 0, confirm: false })));
    }

    /// Runs `op` on the open dialog (mouse path); the dialog closes when the operation says so.
    pub(super) fn quar_op(&mut self, op: QuarOp) {
        let Some(Dialog::Quarantine(mut d)) = self.dialog.take() else { return };
        let keep = self.quar_apply(&mut d, op);
        if keep && self.dialog.is_none() {
            self.dialog = Some(Dialog::Quarantine(d));
        }
    }

    pub(super) fn quar_key(&mut self, d: &mut QuarDlg, k: KeyEvent) -> bool {
        match QuarOp::from_key(k.code) {
            Some(op) => self.quar_apply(d, op),
            None => true,
        }
    }

    /// Applies an operation from the keyboard or the mouse. Returns whether the dialog stays open.
    pub(super) fn quar_apply(&mut self, d: &mut QuarDlg, op: QuarOp) -> bool {
        let n = d.rows.len();
        match op {
            QuarOp::Up => d.sel = d.sel.saturating_sub(1),
            QuarOp::Down => d.sel = (d.sel + 1).min(n.saturating_sub(1)),
            QuarOp::Home => d.sel = 0,
            QuarOp::End => d.sel = n.saturating_sub(1),
            QuarOp::Pick(i) => {
                d.sel = i.min(n.saturating_sub(1));
                return self.quar_apply(d, QuarOp::Toggle);
            }
            QuarOp::Toggle => {
                d.confirm = false;
                if let Some(r) = d.rows.get_mut(d.sel) {
                    match &r.block {
                        None => r.marked = !r.marked,
                        Some(b) => self.error(format!("Cannot restore this one: {}.", b.describe())),
                    }
                }
            }
            QuarOp::MarkBatch => {
                d.confirm = false;
                if let Some(batch) = d.rows.get(d.sel).map(|r| r.rec.batch.clone()) {
                    for r in d.rows.iter_mut().filter(|r| r.rec.batch == batch && r.block.is_none()) {
                        r.marked = true;
                    }
                }
            }
            QuarOp::MarkAll => {
                d.confirm = false;
                for r in d.rows.iter_mut().filter(|r| r.block.is_none()) {
                    r.marked = true;
                }
            }
            QuarOp::Clear => {
                d.confirm = false;
                d.rows.iter_mut().for_each(|r| r.marked = false);
            }
            QuarOp::Back => {
                if d.confirm {
                    d.confirm = false;
                } else {
                    return false;
                }
            }
            QuarOp::Close => return false,
            QuarOp::Restore => {
                if d.marked() == 0 {
                    // Nothing marked: the selected row is the request.
                    if let Some(r) = d.rows.get_mut(d.sel) {
                        match &r.block {
                            None => r.marked = true,
                            Some(b) => {
                                self.error(format!("Cannot restore this one: {}.", b.describe()));
                                return true;
                            }
                        }
                    } else {
                        self.info("Nothing to restore.");
                        return true;
                    }
                }
                if !d.confirm {
                    d.confirm = true;
                    return true;
                }
                self.start_restore(d);
                return false;
            }
        }
        true
    }

    /// Runs the confirmed restore on a worker; the result arrives as `Msg::Restored`.
    fn start_restore(&mut self, d: &QuarDlg) {
        let work: Vec<(Record, u64)> = d.rows.iter().filter(|r| r.marked && r.block.is_none()).map(|r| (r.rec.clone(), r.size)).collect();
        let (tx, cfg, trash) = (self.tx.clone(), self.cfg.clone(), self.trash_dir());
        self.dialog = Some(Dialog::Working { text: format!("Restoring {} conversation(s)...", work.len()) });
        std::thread::spawn(move || {
            let adapters = crate::agents::build_adapters(&cfg);
            let results = work.into_iter().map(|(r, size)| (quarantine::restore(&r, &trash, &adapters, size), r)).collect();
            let _ = tx.send(Msg::Restored(results));
        });
    }

    pub(super) fn quar_done(&mut self, results: Vec<(Result<(), Block>, Record)>) {
        let ok = results.iter().filter(|(r, _)| r.is_ok()).count();
        let mut text = vec![format!("Restored {ok} of {} conversation(s).", results.len())];
        for (r, rec) in &results {
            let name = rec.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match r {
                Ok(()) => text.push(format!("  restored  {name} -> {}", rec.original.display())),
                Err(b) => text.push(format!("  NOT restored  {name}: {}", b.describe())),
            }
        }
        text.push(String::new());
        text.push("The index is being updated. Nothing was overwritten; copies that could not be restored stay in the trash.".into());
        self.dialog = Some(Dialog::Info { title: "Recovery result".into(), text: text.join("\n") });
        if ok > 0 {
            self.start_refresh();
        }
    }
}
