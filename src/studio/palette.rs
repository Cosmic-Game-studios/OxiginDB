//! The palette never executes editor text. Only a table preview runs SQL,
//! generated from a quoted catalog name and a fixed row limit.
use super::*;

const DRAFT_BYTES: usize = 4 << 20;
const DRAFTS: usize = 8;

pub(super) struct Draft {
    title: String,
    translated_title: Option<(&'static str, &'static str)>,
    text: String,
    dirty: bool,
}

impl Draft {
    pub fn fits(tab: &Tab) -> bool {
        !tab.text.is_empty() && tab.text.len() <= DRAFT_BYTES
    }
}

#[derive(Default)]
pub(super) struct Palette {
    query: String,
    group: usize,
    selected: usize,
    offset: f32,
    previous: Option<Id>,
    entries: Vec<Entry>,
    ready: bool,
}

#[derive(Clone)]
enum Action {
    New,
    Builder,
    Table(String),
    Switch(usize),
    Guide,
    Migration,
    Database,
    Open,
    Load,
    Save,
    Backup,
    Search,
    Grid,
    Filter,
    History,
    Plan,
    Chart,
    Editor,
    Expand,
    Sidebar,
    Restore,
    Help,
}

struct Entry {
    action: Action,
    title: String,
    icon: Icon,
    hint: String,
    rank: u8,
}

impl Studio {
    pub fn remember_tab(&mut self, tab: Tab) {
        if !Draft::fits(&tab) {
            return;
        }
        let dirty = tab.dirty;
        self.closed.push(Draft {
            title: tab.title,
            translated_title: tab.translated_title,
            text: tab.text,
            dirty,
        });
        while self.closed.len() > DRAFTS
            || self.closed.iter().map(|d| d.text.len()).sum::<usize>() > DRAFT_BYTES
        {
            self.closed.remove(0);
        }
        if dirty {
            self.notify(self.lang.text(
                "Tab closed  ·  Reopen with Ctrl+Shift+R",
                "Tab geschlossen  ·  Strg+Shift+R zum Öffnen",
            ));
        }
    }

    pub fn reopen_tab(&mut self) {
        let Some(draft) = self.closed.pop() else {
            self.notify(self.lang.text(
                "No closed tabs in this workspace",
                "Keine geschlossenen Tabs in diesem Arbeitsbereich",
            ));
            return;
        };
        let title = draft
            .translated_title
            .map_or(draft.title.as_str(), |(en, de)| self.lang.text(en, de));
        self.add(title, "");
        let t = &mut self.tabs[self.active];
        t.text = draft.text;
        t.translated_title = draft.translated_title;
        t.dirty = draft.dirty;
        self.notify(self.lang.text(
            "Tab restored  ·  SQL has not run",
            "Tab wiederhergestellt  ·  SQL nicht ausgeführt",
        ));
    }

    pub fn switch_tab(&mut self, idx: usize) {
        self.active = idx;
        self.full = false;
        self.focus = true;
    }

    pub fn focus_tables(&mut self, ctx: &Context) {
        self.sidebar = true;
        self.focus = false;
        ctx.memory_mut(|m| m.request_focus(sidebar::search_id("tables")));
    }

    pub fn open_palette(&mut self, ctx: &Context) {
        self.tabs[self.active].completion.open = false;
        self.focus = false;
        self.palette = Some(Palette {
            previous: ctx.memory(|m| m.focused()),
            ..Default::default()
        });
        ctx.memory_mut(|m| m.request_focus(Id::new("commands-input")));
    }

    fn choose(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::New => self.add_named("Query", "Abfrage", ""),
            Action::Builder => self.open_builder(),
            Action::Table(name) => {
                self.expanded = Some(name.clone());
                self.select_table(&name);
            }
            Action::Switch(idx) => self.switch_tab(idx),
            Action::Guide => self.open_guide(),
            Action::Migration => self.open_migration(),
            Action::Database => self.switch(true),
            Action::Open => self.switch(false),
            Action::Load => self.load_sql(),
            Action::Save => self.save_sql(),
            Action::Backup => self.save_copy(),
            Action::Search => {
                self.focus_tables(ctx);
                self.return_focus = Some(sidebar::search_id("tables"));
            }
            Action::Grid => {
                self.focus_grid(ctx);
                if self.tabs[self.active].grid.cell.is_some() {
                    self.return_focus = Some(grid::id(self.tabs[self.active].id));
                }
            }
            Action::Filter => {
                self.focus_filter(ctx);
                if self.tabs[self.active].searching {
                    self.return_focus = Some(sidebar::search_id("filterbox"));
                }
            }
            Action::History => self.tabs[self.active].view = View::History,
            Action::Plan => self.tabs[self.active].view = View::Plan,
            Action::Chart => self.tabs[self.active].view = View::Chart,
            Action::Editor => self.switch_tab(self.active),
            Action::Expand => self.full = !self.full,
            Action::Sidebar => self.sidebar = !self.sidebar,
            Action::Restore => self.reopen_tab(),
            Action::Help => self.help = true,
        }
    }

    pub fn palette_modal(&mut self, ctx: &Context) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        let mut action = None;
        let response = workspace::dialog("commands").show(ctx, |ui| {
            action = palette.show(ui, self);
        });
        if let Some(action) = action {
            self.choose(ctx, action);
        } else if response.should_close()
            || ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K))
        {
            self.return_focus = palette.previous;
        } else {
            self.palette = Some(palette);
            return;
        }
        ctx.request_repaint();
    }
}

impl Palette {
    fn refresh(&mut self, app: &Studio) {
        let lang = app.lang;
        let query = self.query.trim().to_lowercase();
        let mut entries = Vec::new();
        let mut add = |group, title: &str, icon, hint: String, action| {
            if self.group != 0 && self.group != group {
                return;
            }
            let rank = if query.is_empty() {
                0
            } else {
                let name = title.to_lowercase();
                if name == query {
                    0
                } else if name.starts_with(&query) {
                    1
                } else {
                    let haystack = format!("{name} {}", hint.to_lowercase());
                    if !query.split_whitespace().all(|word| haystack.contains(word)) {
                        return;
                    }
                    2
                }
            };
            entries.push(Entry {
                action,
                title: title.to_owned(),
                icon,
                hint,
                rank,
            });
        };
        let actions = [
            (
                Action::New,
                Icon::Plus,
                "New query",
                "Neue Abfrage",
                "Ctrl+T",
            ),
            (
                Action::Builder,
                Icon::Plan,
                "Query builder",
                "SQL-Builder",
                "Ctrl+J",
            ),
            (
                Action::Guide,
                Icon::Table,
                "Create table",
                "Tabelle erstellen",
                "Ctrl+Shift+T",
            ),
            (
                Action::Grid,
                Icon::Hash,
                "Navigate results",
                "Im Ergebnis navigieren",
                "Ctrl+G",
            ),
            (
                Action::Filter,
                Icon::Filter,
                "Filter results",
                "Ergebnis filtern",
                "Ctrl+F",
            ),
            (
                Action::Restore,
                Icon::Time,
                "Reopen closed tab",
                "Geschlossenen Tab öffnen",
                "Ctrl+Shift+R",
            ),
            (
                Action::History,
                Icon::Time,
                "Query history",
                "Abfrageverlauf",
                "",
            ),
            (Action::Plan, Icon::Plan, "Query plan", "Abfrageplan", ""),
            (Action::Chart, Icon::Chart, "Chart", "Diagramm", ""),
            (
                Action::Editor,
                Icon::Code,
                "Focus SQL editor",
                "Zum SQL-Editor",
                "Ctrl+E",
            ),
            (
                Action::Expand,
                Icon::Expand,
                "Expand or restore results",
                "Ergebnisgröße umschalten",
                "F6",
            ),
            (
                Action::Database,
                Icon::Database,
                "New database",
                "Neue Datenbank",
                "Ctrl+N",
            ),
            (
                Action::Open,
                Icon::Folder,
                "Open database",
                "Datenbank öffnen",
                "Ctrl+Shift+O",
            ),
            (
                Action::Migration,
                Icon::Download,
                "Migrate database",
                "Datenbank migrieren",
                "Ctrl+Shift+M",
            ),
            (
                Action::Backup,
                Icon::Copy,
                "Save database backup",
                "Datenbank sichern",
                "",
            ),
            (
                Action::Load,
                Icon::File,
                "Open SQL file",
                "SQL-Datei öffnen",
                "Ctrl+O",
            ),
            (
                Action::Save,
                Icon::Save,
                "Save SQL file",
                "SQL-Datei speichern",
                "Ctrl+S",
            ),
            (
                Action::Search,
                Icon::Search,
                "Search tables",
                "Tabellen suchen",
                "Ctrl+Shift+F",
            ),
            (
                Action::Sidebar,
                Icon::Sidebar,
                "Toggle Explorer",
                "Explorer umschalten",
                "Ctrl+B",
            ),
            (
                Action::Help,
                Icon::Help,
                "Keyboard shortcuts",
                "Tastenkürzel",
                "F1",
            ),
        ];
        let mut actions = actions
            .into_iter()
            .filter(|(action, ..)| !matches!(action, Action::Restore) || !app.closed.is_empty());
        // Keep the most common actions, tables and open scripts within reach
        // in the unfiltered view. Every section is also directly accessible.
        for (action, icon, en, de, key) in actions.by_ref().take(3) {
            add(
                1,
                lang.text(en, de),
                icon,
                key.replace("Ctrl", lang.text("Ctrl", "Strg")),
                action,
            );
        }
        let mut tables = app.schema.tables.iter();
        let table_hint =
            |rows| format!("{}  ·  {}", lang.text("Table", "Tabelle"), lang.rows(rows));
        for t in tables.by_ref().take(4) {
            add(
                2,
                &t.name,
                Icon::Table,
                table_hint(t.rows),
                Action::Table(t.name.clone()),
            );
        }
        for (i, t) in app.tabs.iter().enumerate() {
            let state = if t.dirty {
                lang.text("  ·  Unsaved", "  ·  Ungespeichert")
            } else if app.active == i {
                lang.text("  ·  Active", "  ·  Aktiv")
            } else {
                ""
            };
            add(
                3,
                &t.title,
                Icon::Code,
                format!("Tab {}{state}", i + 1),
                Action::Switch(i),
            );
        }
        for (action, icon, en, de, key) in actions {
            add(
                1,
                lang.text(en, de),
                icon,
                key.replace("Ctrl", lang.text("Ctrl", "Strg")),
                action,
            );
        }
        for t in tables {
            add(
                2,
                &t.name,
                Icon::Table,
                table_hint(t.rows),
                Action::Table(t.name.clone()),
            );
        }
        entries.sort_by_key(|e| e.rank);
        self.entries = entries;
        self.selected = 0;
        self.offset = 0.;
        self.ready = true;
    }

    fn show(&mut self, ui: &mut Ui, app: &Studio) -> Option<Action> {
        let lang = app.lang;
        let w = (ui.ctx().content_rect().width() - 80.).clamp(380., 624.);
        ui.set_width(w);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let key = |k| ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let down = key(Key::ArrowDown);
        let up = key(Key::ArrowUp);
        let enter = key(Key::Enter);
        let prev = ui
            .ctx()
            .input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Tab));
        let next = key(Key::Tab);
        let was = self.group;
        if prev || next {
            self.group = (self.group + if prev { 3 } else { 1 }) % 4;
        }

        let (_, input) = ui.allocate_space(vec2(w, 48.));
        ui.painter()
            .rect(input, 8., BG, Stroke::new(1.2_f32, ACC), StrokeKind::Inside);
        let y = input.center().y;
        icon(ui, input.left() + 22., y, Icon::Search, ACC);
        let edit = ui.place(
            input.shrink2(vec2(42., 7.)),
            TextEdit::singleline(&mut self.query)
                .id(Id::new("commands-input"))
                .frame(false)
                .font(font(18.))
                .desired_width(w - 84.)
                .hint_text(
                    RichText::new(lang.text(
                        "Search actions, tables and tabs…",
                        "Aktionen, Tabellen und Tabs suchen…",
                    ))
                    .color(MUTED),
                ),
        );
        edit.request_focus();
        if tool(
            ui,
            rect(input.right() - 38., y - 14., 28., 28.),
            "cancel",
            Icon::Close,
            "",
            lang.text("Close  ·  Esc", "Schließen  ·  Esc"),
        ) {
            ui.close();
        }

        let (_, tabs) = ui.allocate_space(vec2(w, 54.));
        let mut left = tabs.left();
        for (i, label_txt) in [
            lang.text("All", "Alle"),
            lang.text("Actions", "Aktionen"),
            lang.text("Tables", "Tabellen"),
            "Tabs",
        ]
        .iter()
        .enumerate()
        {
            let tab = rect(left, tabs.top() + 12., if i == 0 { 52. } else { 79. }, 30.);
            let response = hit(ui, tab, ("scope", i));
            if response.clicked() {
                self.group = i;
            }
            let active = i == self.group;
            if active || response.hovered() {
                ui.painter()
                    .rect_filled(tab, 7., if active { TINT } else { SOFT });
            }
            middle(
                ui,
                tab,
                label_txt,
                bold(13.5),
                if active { ACC } else { MUTED },
            );
            left = tab.right() + 4.;
        }
        let reset = !self.ready || edit.changed() || self.group != was;
        if reset {
            self.refresh(app);
        }
        let n = self.entries.len();
        if n > 0 && (down || up) {
            self.selected = (self.selected + if down { 1 } else { n - 1 }) % n;
        }
        end(
            ui,
            tabs.right() - 6.,
            tabs.center().y,
            format!("{} / {n}", if n > 0 { self.selected + 1 } else { 0 }),
            mono(12.5),
            MUTED,
        );
        let h = 46.;
        let count = ((ui.ctx().content_rect().height() - 224.) / h)
            .floor()
            .clamp(3., 9.);
        let area = count * h;
        let mut action = None;
        if n == 0 {
            let (_, blank) = ui.allocate_space(vec2(w, area));
            middle(
                ui,
                blank,
                lang.text(
                    "No matches. Try another name or category.",
                    "Keine Treffer. Versuche einen anderen Namen oder Bereich.",
                ),
                font(14.),
                MUTED,
            );
        } else {
            let mut list = ScrollArea::vertical()
                .id_salt("choices")
                .max_height(area)
                .auto_shrink(false);
            if up || down || reset || enter {
                let y = self.selected as f32 * h;
                self.offset = self.offset.min(y).max(y + h - area);
                list = list.vertical_scroll_offset(self.offset);
            }
            let result = list.show_rows(ui, h, n, |ui, range| {
                for i in range {
                    let e = &self.entries[i];
                    let (_, row) = ui.allocate_space(vec2(w - 10., h));
                    let row = row.shrink2(vec2(0., 2.));
                    let resp = hit(ui, row, ("choice", i));
                    let selected = i == self.selected;
                    if selected || resp.hovered() {
                        ui.painter()
                            .rect_filled(row, 7., if selected { TINT } else { SOFT });
                    }
                    let color = match e.action {
                        Action::Table(_) => BLUE,
                        Action::Switch(_) => GOLD,
                        _ => ACC,
                    };
                    let y = row.center().y;
                    let tile = rect(row.left() + 9., y - 14., 28., 28.);
                    ui.painter()
                        .rect_filled(tile, 6., color.gamma_multiply(0.13));
                    icon(ui, tile.center().x, y, e.icon, color);
                    ellipsis(
                        ui,
                        rect(row.left() + 49., y - 15., row.width() - 247., 30.),
                        &e.title,
                        bold(15.),
                        if selected { ACC } else { FG },
                    );
                    match e.action {
                        Action::Switch(_) | Action::Table(_) => {
                            end(ui, row.right() - 17., y, &e.hint, font(13.), MUTED)
                        }
                        _ if !e.hint.is_empty() => {
                            let width = e.hint.len() as f32 * 7. + 18.;
                            let cap = rect(row.right() - 15. - width, y - 11., width, 22.);
                            ui.painter()
                                .rect_filled(cap, 4., if selected { DARK } else { LINE });
                            middle(
                                ui,
                                cap,
                                &e.hint,
                                mono(12.5),
                                if selected { ACC } else { MUTED },
                            );
                        }
                        _ => {}
                    }
                    if resp.clicked() || (enter && selected) {
                        action = Some(e.action.clone());
                    }
                }
            });
            self.offset = result.state.offset.y;
        }
        let (_, footer) = ui.allocate_space(vec2(w, 43.));
        line(ui, footer.left(), footer.top() + 6., w, 0.);
        let y = footer.center().y + 6.;
        let mut x = footer.left() + 2.;
        for (key, caption, advance) in [
            ("↑ ↓", lang.text("Navigate", "Bewegen"), 128.),
            ("Tab", lang.text("Category", "Bereich"), 125.),
            ("Enter", lang.text("Open", "Öffnen"), 116.),
            ("Esc", lang.text("Close", "Schließen"), 109.),
        ] {
            if x + advance > footer.right() {
                break;
            }
            label(ui, x, y, key, mono(13.), ACC);
            label(
                ui,
                x + key.chars().count() as f32 * 7.5 + 9.,
                y,
                caption,
                font(13.),
                MUTED,
            );
            x += advance;
        }
        action
    }
}
