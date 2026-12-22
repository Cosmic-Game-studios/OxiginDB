//! Per-session SQL buffers. Inactive databases own no results or open handles.
use super::{Fields, Sheet, Workspace};
use crate::catalog::Generation;
use std::collections::VecDeque;

const DATABASE_LIMIT: usize = 8;
const CACHE_LIMIT: usize = 4 * 1024 * 1024;
const SQL_LIMIT: usize = 128 * 1024;
pub(super) const NAME_LIMIT: usize = 1024;

pub(super) fn check_size(sql: &str) -> Result<(), String> {
    if sql.len() > SQL_LIMIT {
        return Err("Editor limit reached (128 KiB). Use Import for CSV data.".into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Drafts {
    // None denotes the startup database, held open for the entire server lifetime.
    active: Option<Generation>,
    inactive: VecDeque<Saved>,
    pub(super) restored: bool,
}

struct Saved {
    name: String,
    generation: Option<Generation>,
    tabs: Vec<(String, String, bool)>,
    current: usize,
    closed: Option<(String, String)>,
    table: String,
}

impl Saved {
    fn bytes(&self) -> usize {
        self.name.len()
            + self.table.len()
            + self
                .tabs
                .iter()
                .map(|(n, q, _)| n.len() + q.len())
                .sum::<usize>()
            + self.closed.as_ref().map_or(0, |(n, q)| n.len() + q.len())
    }

    fn restore(self, ws: &mut Workspace) {
        ws.tabs = self
            .tabs
            .into_iter()
            .map(|(name, sql, edited)| {
                let mut sheet = Sheet::new(&name, &sql);
                sheet.edited = edited;
                sheet
            })
            .collect();
        ws.current = self.current;
        ws.closed = self.closed;
        ws.table = self.table;
        ws.drafts.restored = true;
    }
}

impl Drafts {
    fn remove(&mut self, name: &str) -> Option<Saved> {
        let index = self.inactive.iter().position(|saved| saved.name == name)?;
        self.inactive.remove(index)
    }

    fn save(&mut self, ws: Workspace) -> bool {
        self.remove(&ws.db_name);
        self.inactive.push_back(Saved {
            name: ws.db_name,
            generation: self.active.take(),
            tabs: ws
                .tabs
                .into_iter()
                .map(|t| (t.name, t.sql, t.edited))
                .collect(),
            current: ws.current,
            closed: ws.closed,
            table: if ws.table.len() <= NAME_LIMIT {
                ws.table
            } else {
                String::new()
            },
        });
        let mut bytes = self.inactive.iter().map(Saved::bytes).sum::<usize>();
        let mut evicted = false;
        while self.inactive.len() > DATABASE_LIMIT || bytes > CACHE_LIMIT {
            if let Some(old) = self.inactive.pop_front() {
                bytes -= old.bytes();
                evicted = true;
            }
        }
        evicted
    }
}

impl Workspace {
    pub(super) fn save_editor_input(&mut self, fields: &Fields) -> Result<(), String> {
        if let Some(sql) = fields.get("sql") {
            // HTML forms expand line endings. Count exactly the bytes kept in a tab.
            let normalized = sql.replace("\r\n", "\n");
            check_size(&normalized)?;
            let sheet = &mut self.tabs[self.current];
            if sheet.sql != normalized {
                sheet.sql = normalized.into_boxed_str().into_string();
                sheet.edited = true;
            }
        }
        Ok(())
    }

    pub fn before_switch(&mut self, fields: &Fields) -> Result<(), String> {
        if fields.contains_key("sql") || fields.contains_key("epoch") {
            if fields.get("epoch").and_then(|n| n.parse().ok()) != Some(self.epoch) {
                return Err("The editor changed in another tab. The database was not switched. Review the current SQL and try again.".into());
            }
            self.save_editor_input(fields)?;
            self.epoch = self.epoch.wrapping_add(1);
        }
        if let Some(table) = self.entry.pending(&self.db_name) {
            self.select_table(&table);
            self.page = "explorer".into();
            return Err("Finish or cancel the row in progress before switching databases.".into());
        }
        Ok(())
    }

    pub fn forget_database(&mut self, name: &str) {
        self.drafts.remove(name);
    }

    pub fn reset_for_database(&mut self, name: &str, create: bool, generation: Option<Generation>) {
        if !create && self.db_name == name && self.drafts.active == generation {
            self.issue = None;
            self.note = Some(format!("Already connected to {name}."));
            return;
        }
        let mut previous = std::mem::replace(self, Self::new());
        self.db_name = name.into();
        self.dark = previous.dark;
        self.epoch = previous.epoch.wrapping_add(1);
        // Imports always target a fresh file, independent of the current handle.
        self.transfer = std::mem::take(&mut previous.transfer);
        self.drafts = std::mem::take(&mut previous.drafts);
        let has_tabs = previous.initialized || self.drafts.restored;
        self.drafts.restored = false;
        // Release the destination's space before evicting any other database.
        let restore = self
            .drafts
            .remove(name)
            .filter(|s| !create && s.generation == generation);
        let evicted = has_tabs && previous.db_name != name && self.drafts.save(previous);
        self.drafts.active = generation;
        let mut message = if let Some(saved) = restore {
            saved.restore(self);
            let count = self.tabs.len();
            let tabs = if count == 1 { "tab" } else { "tabs" };
            format!("Opened {name}. Restored {count} SQL {tabs}. Run a query for current results.")
        } else if create {
            format!("Created {name}. Your database is empty.")
        } else {
            format!("Opened {name}.")
        };
        if evicted {
            message.push_str(
                " The session limit was reached. The oldest inactive drafts were cleared.",
            );
        }
        self.note = Some(message);
    }
}
