use super::*;
use std::fmt::Write;

impl Tab {
    pub fn clear_filter(&mut self) {
        self.grid = Default::default();
        self.searching = false;
        self.filter.clear();
        if let Some(Ok(q)) = &self.result {
            self.order = ordered(q, "", self.sort);
        }
    }
}

impl Studio {
    pub fn results(&mut self, ui: &mut Ui, r: Rect) {
        let t = &mut self.tabs[self.active];
        let y = r.top() + 23.;
        fill(ui, rect(r.left(), r.top(), r.width(), 46.), PANEL);
        let mut x = r.left() + 12.;
        let mut message = None;
        let tight = r.width() < 837.;
        for (i, (v, ic, title, width)) in [
            (
                View::Table,
                Icon::Table,
                self.lang.text("Results", "Ergebnis"),
                102.,
            ),
            (
                View::Chart,
                Icon::Chart,
                self.lang.text("Chart", "Diagramm"),
                111.,
            ),
            (
                View::Plan,
                Icon::Plan,
                self.lang.text("Query plan", "Abfrageplan"),
                126.,
            ),
            (
                View::History,
                Icon::Time,
                self.lang.text("History", "Verlauf"),
                90.,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let w = if tight && v != View::Table {
                42.
            } else {
                width
            };
            let tab = rect(x, r.top(), w, 45.);
            let resp = hit(ui, tab, ("view", i));
            let sel = v == t.view;
            let col = if sel {
                ACC
            } else if resp.hovered() {
                FG
            } else {
                MUTED
            };
            icon(ui, x + 19., y, ic, col);
            if w > 42. {
                label(ui, x + 35., y, title, bold(13.5), col);
            }
            if sel {
                fill(ui, rect(x + 5., y + 21., w - 10., 2.), ACC);
            }
            if resp.on_hover_text(title).clicked() {
                t.view = v;
            }
            x += w;
        }
        let mut right = r.right() - 46.;
        if tool(
            ui,
            rect(right, y - 15., 34., 30.),
            "max",
            if self.full {
                Icon::Shrink
            } else {
                Icon::Expand
            },
            "",
            self.lang.text(
                "Expand or restore results  ·  F6",
                "Ergebnisbereich umschalten  ·  F6",
            ),
        ) {
            self.full = !self.full;
        }
        let data = t.result.as_ref().and_then(|a| a.as_ref().ok());
        if let Some(q) = data
            && matches!(t.view, View::Table | View::Chart)
            && !q.columns.is_empty()
        {
            let csv_w = if tight { 36. } else { 74. };
            right -= csv_w + 3.;
            if tool(
                ui,
                rect(right, y - 15., csv_w, 30.),
                "export",
                Icon::Download,
                if tight { "" } else { "CSV" },
                self.lang.text(
                    "Save filtered rows as CSV",
                    "Gefilterte Zeilen als CSV speichern",
                ),
            ) && let Some(p) = FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name(self.lang.text("Results.csv", "Ergebnis.csv"))
                .save_file()
            {
                match save_text(&p, "csv", &delimited(q, &t.order, ','), self.lang) {
                    Ok(()) => message = Some(self.lang.text("CSV saved", "CSV gespeichert")),
                    Err(e) => show_err(&e),
                }
            }
            right -= 37.;
            if tool(
                ui,
                rect(right, y - 15., 34., 30.),
                "copy",
                Icon::Copy,
                "",
                self.lang.text(
                    "Copy filtered rows with headers",
                    "Gefilterte Tabelle mit Spaltennamen kopieren",
                ),
            ) {
                ui.ctx().copy_text(delimited(q, &t.order, '\t'));
                message = Some(self.lang.text("Table copied", "Tabelle kopiert"));
            }
            right -= 37.;
            let mut focus = false;
            if tool(
                ui,
                rect(right, y - 15., 34., 30.),
                "filter",
                if t.searching {
                    Icon::Close
                } else {
                    Icon::Filter
                },
                "",
                self.lang
                    .text("Filter results  ·  Ctrl+F", "Ergebnis filtern  ·  Strg+F"),
            ) {
                t.searching = !t.searching;
                focus = t.searching;
                if !t.searching {
                    t.grid = Default::default();
                    t.filter.clear();
                    t.order = ordered(q, &t.filter, t.sort);
                }
            }
            if t.searching {
                let width = (right - x - 94.).clamp(86., 205.);
                if sidebar::search(
                    ui,
                    rect(right - width - 3., y - 15., width, 30.),
                    "filterbox",
                    &mut t.filter,
                    self.lang.text("Filter", "Filtern"),
                    focus,
                    self.lang,
                ) {
                    t.grid = Default::default();
                    t.order = ordered(q, &t.filter, t.sort);
                }
                let count = format!("{} / {}", t.order.len(), q.rows.len());
                let color = if t.order.is_empty() { GOLD } else { ACC };
                let cw = ui
                    .painter()
                    .layout_no_wrap(count.clone(), mono(12.5), color)
                    .size()
                    .x;
                if right - x - width > cw + 20. {
                    end(ui, right - width - 16., y, count, mono(12.5), color);
                }
            } else {
                let info = format!(
                    "{}   ·   {}",
                    self.lang.rows(t.order.len()),
                    duration(t.elapsed)
                );
                end(ui, right - 16., y, &info, font(13.), MUTED);
                let info_width = ui
                    .painter()
                    .layout_no_wrap(info.clone(), font(13.), MUTED)
                    .size()
                    .x;
                if right - x > info_width + 55. {
                    icon(ui, right - 36. - info_width, y, Icon::Check, ACC);
                }
                if right - x > info_width + 227.
                    && t.view == View::Table
                    && !t.order.is_empty()
                    && !self.pending.as_ref().is_some_and(|(id, _)| *id == t.id)
                {
                    let browse = rect(right - 213. - info_width, y - 14., 158., 28.);
                    let resp = hit(ui, browse, "browse");
                    let focused = ui.memory(|m| m.has_focus(grid::id(t.id)));
                    let color = if focused { ACC } else { MUTED };
                    ui.painter().rect_filled(
                        browse,
                        6.,
                        if focused {
                            TINT
                        } else if resp.hovered() {
                            LINE
                        } else {
                            SOFT
                        },
                    );
                    icon(ui, browse.left() + 16., y, Icon::Table, color);
                    label(
                        ui,
                        browse.left() + 31.,
                        y,
                        self.lang.text("Browse cells", "Zellenauswahl"),
                        bold(12.5),
                        color,
                    );
                    end(
                        ui,
                        browse.right() - 10.,
                        y,
                        self.lang.text("Ctrl G", "Strg G"),
                        mono(11.5),
                        color,
                    );
                    if resp
                        .on_hover_text(self.lang.text(
                            "Use arrow keys to select a cell, then Enter for details.",
                            "Mit Pfeiltasten eine Zelle wählen, dann Enter für Details.",
                        ))
                        .clicked()
                    {
                        self.focus = false;
                        t.grid.cell.get_or_insert((0, 0));
                        t.grid.reveal = true;
                        grid::focus(ui.ctx(), t.id);
                    }
                }
            }
        }
        line(ui, r.left(), r.top() + 46., r.width(), 0.);
        let body = rect(r.left(), r.top() + 47., r.width(), r.height() - 47.);
        let mut load = None;
        if t.view == View::History {
            let mut sub = child(ui, body, "log");
            sub.spacing_mut().item_spacing = Vec2::ZERO;
            if self.log.is_empty() {
                middle(
                    &sub,
                    body,
                    self.lang.text("No queries yet", "Noch keine Abfragen"),
                    font(15.),
                    DIM,
                );
            }
            ScrollArea::vertical().auto_shrink(false).show_rows(
                &mut sub,
                46.,
                self.log.len(),
                |u, range| {
                    for n in range {
                        let entry = &self.log[n];
                        let (_, row) = u.allocate_space(vec2(body.width(), 46.));
                        let resp = hit(u, row, ("history", n));
                        if resp.hovered() {
                            fill(u, row, SOFT);
                        }
                        let cy = row.center().y;
                        icon(
                            u,
                            row.left() + 24.,
                            cy,
                            if entry.ok { Icon::Check } else { Icon::Close },
                            if entry.ok { ACC } else { RED },
                        );
                        ellipsis(
                            u,
                            rect(row.left() + 50., cy - 11., row.width() - 185., 22.),
                            &entry.sql.replace(['\n', '\r'], " "),
                            mono(14.),
                            FG,
                        );
                        end(
                            u,
                            row.right() - 47.,
                            cy,
                            duration(entry.elapsed),
                            mono(13.),
                            MUTED,
                        );
                        icon(u, row.right() - 23., cy, Icon::Right, DIM);
                        line(u, row.left(), row.bottom(), row.width(), 0.);
                        if resp
                            .on_hover_text(self.lang.text("Open in new tab", "In neuem Tab öffnen"))
                            .clicked()
                        {
                            load = Some(entry.sql.clone());
                        }
                    }
                },
            );
        } else if self.pending.as_ref().is_some_and(|(id, _)| *id == t.id) {
            middle(
                ui,
                body,
                self.lang.text("Running query …", "Abfrage läuft …"),
                font(15.),
                ACC,
            );
        } else if let Some(res) = &t.result {
            match res {
                Err(e) => {
                    let mut u = child(ui, body.shrink(22.), "error");
                    u.label(
                        RichText::new(self.lang.text("Query failed", "Abfrage fehlgeschlagen"))
                            .font(bold(17.))
                            .color(RED),
                    );
                    u.label(RichText::new(e).font(mono(15.)));
                    u.label(
                        RichText::new(if t.preview {
                            self.lang.text(
                                "Nothing was saved. Edit the SQL and choose Preview again.",
                                "Nichts gespeichert. SQL korrigieren und erneut Vorschau wählen.",
                            )
                        } else {
                            self.lang.text(
                                "Edit the query, then press Ctrl+Enter to run it again.",
                                "Im Editor korrigieren und mit Strg+Enter erneut ausführen.",
                            )
                        })
                        .color(MUTED),
                    );
                }
                Ok(_) if t.preview => {
                    middle(
                        ui,
                        body.translate(vec2(0., -13.)),
                        self.lang.text(
                            "Preview complete · No changes saved",
                            "Vorschau abgeschlossen · Nichts gespeichert",
                        ),
                        bold(16.),
                        GOLD,
                    );
                    middle(
                        ui,
                        body.translate(vec2(0., 15.)),
                        self.lang.text(
                            "Run the SQL to apply your changes.",
                            "Erst beim Ausführen werden Änderungen gespeichert.",
                        ),
                        font(14.),
                        MUTED,
                    );
                }
                Ok(q) => match t.view {
                    View::Plan => {
                        if let Some(plan) = &t.plan {
                            let all: Vec<_> = (0..plan.rows.len()).collect();
                            draw_grid(ui, body, plan, &all, None, (t.id, 0), self.lang);
                        } else {
                            middle(ui, body, &q.plan, mono(14.), ACC);
                        }
                    }
                    View::Chart => chart::show(ui, body, q, &t.order, &mut t.axes, self.lang),
                    _ if q.columns.is_empty() => {
                        middle(ui, body.translate(vec2(0., -13.)), &q.plan, bold(17.), ACC);
                        middle(
                            ui,
                            body.translate(vec2(0., 16.)),
                            format!(
                                "{} {}   ·   {}",
                                self.lang.rows(q.affected),
                                self.lang.text("affected", "geändert"),
                                duration(t.elapsed)
                            ),
                            font(14.),
                            MUTED,
                        );
                    }
                    _ => {
                        let mut bounds = body;
                        if t.grid.cell.is_some() && body.height() >= 116. {
                            let foot = body.with_min_y(body.bottom() - 40.);
                            bounds.max.y = foot.top();
                            if let Some(msg) = t.grid.footer(ui, foot, q, &t.order, self.lang, t.id)
                            {
                                message = Some(msg);
                            }
                        }
                        let (sort, copied) = draw_grid(
                            ui,
                            bounds,
                            q,
                            &t.order,
                            Some((&mut t.grid, t.sort)),
                            (t.id, t.execution),
                            self.lang,
                        );
                        if let Some(idx) = sort {
                            t.grid = Default::default();
                            t.sort = match t.sort {
                                Some((c, false)) if c == idx => Some((idx, true)),
                                Some((c, true)) if c == idx => None,
                                _ => Some((idx, false)),
                            };
                            t.order = ordered(q, &t.filter, t.sort);
                        }
                        if copied {
                            message = Some(self.lang.text("Value copied", "Wert kopiert"));
                        }
                    }
                },
            }
        } else if self.schema.tables.is_empty() {
            let lang = self.lang;
            middle(
                ui,
                body.translate(vec2(0., -37.)),
                lang.text("Create your first table", "Erste Tabelle anlegen"),
                bold(19.),
                FG,
            );
            middle(
                ui,
                body.translate(vec2(0., -10.)),
                lang.text(
                    "Choose a name, columns and data types. No SQL required.",
                    "Wähle Namen, Spalten und Datentypen. SQL ist dafür nicht nötig.",
                ),
                font(14.),
                MUTED,
            );
            let mut buttons = child(
                ui,
                rect(body.left(), body.center().y + 10., body.width(), 38.),
                "start",
            );
            let mut table = false;
            let mut migrate = false;
            let mut open = false;
            let names = [
                lang.text("Create table", "Tabelle erstellen"),
                lang.text("Migrate…", "Migrieren…"),
                lang.text("Open…", "Öffnen…"),
            ];
            let width = names
                .iter()
                .map(|name| {
                    ui.painter()
                        .layout_no_wrap((*name).to_owned(), bold(14.), FG)
                        .size()
                        .x
                        + 2. * ui.spacing().button_padding.x
                })
                .sum::<f32>()
                + 2. * ui.spacing().item_spacing.x;
            buttons.horizontal_centered(|ui| {
                ui.add_space(((body.width() - width) * 0.5).max(0.));
                table = workspace::primary(ui, true, names[0]);
                migrate = ui.button(names[1]).clicked();
                open = ui.button(names[2]).clicked();
            });
            if table {
                self.open_guide();
            }
            if migrate {
                self.open_migration();
            }
            if open {
                self.switch(false);
            }
        } else {
            middle(
                ui,
                body.translate(vec2(0., -13.)),
                self.lang
                    .text("Ready for your query", "Bereit für deine Abfrage"),
                bold(16.),
                FG,
            );
            middle(
                ui,
                body.translate(vec2(0., 15.)),
                self.lang
                    .text("Press Ctrl+Enter to run", "Mit Strg+Enter ausführen"),
                font(14.),
                MUTED,
            );
        }
        if let Some(sql) = load {
            self.add_named("History", "Verlauf", &sql);
        }
        if let Some(m) = message {
            self.notify(m);
        }
    }
}

fn ordered(q: &QueryResult, filter: &str, sort: Option<(usize, bool)>) -> Vec<usize> {
    let needle = filter.to_lowercase();
    let mut order: Vec<_> = (0..q.rows.len())
        .filter(|i| {
            needle.is_empty()
                || q.rows[*i]
                    .iter()
                    .any(|v| v.to_string().to_lowercase().contains(&needle))
        })
        .collect();
    if let Some((col, desc)) = sort {
        order.sort_by(|&a, &b| {
            let cmp = q.rows[a][col].cmp(&q.rows[b][col]);
            if desc { cmp.reverse() } else { cmp }
        });
    }
    order
}

pub(super) fn delimited(q: &QueryResult, order: &[usize], sep: char) -> String {
    format_rows(q, order, sep, true)
}

pub(super) fn copy_row(q: &QueryResult, idx: usize) -> String {
    format_rows(q, &[idx], '\t', false)
}

fn format_rows(q: &QueryResult, order: &[usize], sep: char, headers: bool) -> String {
    let mut s = String::new();
    let mut field = |i: usize, v: &str, last: bool| {
        if i > 0 {
            s.push(sep);
        }
        if v.contains([sep, '"', '\r', '\n']) {
            let _ = write!(s, "\"{}\"", v.replace('"', "\"\""));
        } else {
            s.push_str(v);
        }
        if last && headers {
            s.push_str("\r\n");
        }
    };
    if headers {
        for (i, name) in q.columns.iter().enumerate() {
            field(i, name, i + 1 == q.columns.len());
        }
    }
    for &num in order {
        for (i, v) in q.rows[num].iter().enumerate() {
            let value = if *v == Value::Null {
                String::new()
            } else {
                v.to_string()
            };
            field(i, &value, i + 1 == q.columns.len());
        }
    }
    s
}

type GridState<'a> = (&'a mut grid::Selection, Option<(usize, bool)>);
fn draw_grid(
    ui: &mut Ui,
    r: Rect,
    q: &QueryResult,
    order: &[usize],
    state: Option<GridState<'_>>,
    id: (usize, usize),
    lang: Lang,
) -> (Option<usize>, bool) {
    let active = state.is_some();
    let mut fallback = grid::Selection::default();
    let (grid, sort) = state.unwrap_or((&mut fallback, None));
    if active {
        let fid = grid::id(id.0);
        ui.interact(r, fid, Sense::focusable_noninteractive());
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                fid,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
    }
    let mut u = child(ui, r, "grid");
    u.spacing_mut().item_spacing = Vec2::ZERO;
    let mut clicked = None;
    let mut copied = false;
    let nums = 54.;
    let widths: Vec<_> = q
        .columns
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let text = q
                .rows
                .iter()
                .take(32)
                .map(|row| match &row[i] {
                    Value::Text(v) => v.chars().take(60).count(),
                    v => v.to_string().len(),
                })
                .max()
                .unwrap_or_default();
            let base = if name.ends_with("status") {
                119.
            } else if name.ends_with("datum") || name.ends_with("date") {
                130.
            } else {
                78.
            };
            (text as f32 * 7.9 + 39.)
                .max(name.chars().count() as f32 * 7.6 + 65.)
                .clamp(base, 365.)
        })
        .collect();
    let sum: f32 = widths.iter().sum();
    let mult = ((r.width() - nums) / sum.max(1.)).max(1.);
    let total = nums + sum * mult;
    let h = 37.;
    let mut x0 = r.left();
    let mut scroller = ScrollArea::both()
        .id_salt(("grid", id, sort, order.len()))
        .auto_shrink(false);
    grid.page = ((r.height() - h - 8.) / h).floor().max(1.) as usize;
    if grid.reveal
        && let Some((n, i)) = grid.cell
    {
        let x = nums + widths[..i].iter().sum::<f32>() * mult;
        let y = n as f32 * h;
        let dx = grid
            .offset
            .x
            .min(x)
            .max(x + widths[i] * mult - r.width() + 9.)
            .min(x);
        let dy = grid
            .offset
            .y
            .min(y)
            .max(y + 2. * h - r.height() + 9.)
            .min(y);
        scroller = scroller.scroll_offset(vec2(dx, dy));
        grid.reveal = false;
    }
    let scroll = scroller.show_rows(
        &mut child(
            &mut u,
            rect(r.left(), r.top() + h, r.width(), r.height() - h),
            "body",
        ),
        h,
        order.len(),
        |u, range| {
            u.set_min_width(total);
            x0 = u.max_rect().left();
            for n in range {
                let idx = order[n];
                let (_, row) = u.allocate_space(vec2(total, h));
                let y = row.center().y;
                let hovered = u.rect_contains_pointer(row);
                let chosen = grid.cell.is_some_and(|(selected, _)| selected == n);
                fill(
                    u,
                    row,
                    if chosen {
                        c(0x192f31)
                    } else if hovered {
                        c(0x1d2b32)
                    } else if n % 2 == 1 {
                        c(0x141920)
                    } else {
                        c(0x12171d)
                    },
                );
                if active {
                    let number = rect(x0, row.top(), nums, h);
                    let click = hit(u, number, ("number", n))
                        .on_hover_text(lang.text("Inspect row", "Zeile ansehen"));
                    if click.hovered() {
                        fill(u, number, TINT);
                    }
                    if click.clicked() {
                        grid.cell = Some((n, 0));
                        grid.inspect = true;
                    }
                }
                end(
                    u,
                    x0 + nums - 15.,
                    y,
                    n + 1,
                    mono(12.5),
                    if chosen { ACC } else { DIM },
                );
                let mut x = x0 + nums;
                for (i, v) in q.rows[idx].iter().enumerate() {
                    let w = widths[i] * mult;
                    let cell = rect(x, row.top(), w, h);
                    if u.is_rect_visible(cell) {
                        let resp = hit(u, cell, ("cell", idx, i));
                        if resp.clicked() {
                            if active {
                                grid.cell = Some((n, i));
                                grid.reveal = true;
                                grid::focus(u.ctx(), id.0);
                            }
                            u.ctx().copy_text(v.to_string());
                            copied = true;
                        }
                        line(u, x, row.top(), 0., h);
                        if grid.cell == Some((n, i)) {
                            u.painter().rect(
                                cell.shrink(1.),
                                4.,
                                TINT,
                                Stroke::new(1.5_f32, ACC),
                                StrokeKind::Inside,
                            );
                        }
                        draw_value(u, cell, &q.columns[i], v, lang);
                        if resp.hovered() {
                            resp.on_hover_text(
                                v.to_string().chars().take(2048).collect::<String>(),
                            );
                        }
                    }
                    x += w;
                }
                line(u, x0, row.bottom() - 0.5, total, 0.);
            }
        },
    );
    grid.offset = scroll.state.offset;
    x0 = r.left() - scroll.state.offset.x;
    fill(&u, rect(r.left(), r.top(), r.width(), h), SOFT);
    let y = r.top() + h * 0.5;
    middle(&u, rect(x0, r.top(), nums, h), "#", mono(13.5), DIM);
    let mut x = x0 + nums;
    for (i, name) in q.columns.iter().enumerate() {
        let w = widths[i] * mult;
        let cell = rect(x, r.top(), w, h);
        let resp = hit(&u, cell, ("header", i));
        if grid.cell.is_some_and(|(_, col)| col == i) {
            fill(&u, cell, TINT);
        } else if id.1 > 0 && resp.hovered() {
            fill(&u, cell, LINE);
        }
        line(&u, x, r.top(), 0., h);
        let ic = match q
            .rows
            .iter()
            .take(128)
            .find_map(|row| (row[i] != Value::Null).then_some(&row[i]))
        {
            Some(Value::Real(_) | Value::Int(_)) => Icon::Hash,
            _ if name.ends_with("datum") || name.ends_with("date") => Icon::Calendar,
            _ => Icon::Text,
        };
        icon(&u, x + 19., y, ic, DIM);
        ellipsis(&u, rect(x + 35., r.top(), w - 53., h), name, bold(13.5), FG);
        if id.1 > 0 {
            if let Some((j, desc)) = sort
                && j == i
            {
                icon(
                    &u,
                    x + w - 15.,
                    y,
                    if desc { Icon::Down } else { Icon::Up },
                    ACC,
                );
            }
            if resp
                .on_hover_text(format!("{name}  ·  {}", lang.text("Sort", "Sortieren")))
                .clicked()
            {
                clicked = Some(i);
            }
        }
        x += w;
    }
    line(&u, r.left(), r.top() + h - 0.5, r.width(), 0.);
    if order.is_empty() {
        middle(
            &u,
            r,
            lang.text("No matches", "Keine Treffer"),
            font(15.),
            DIM,
        );
    }
    (clicked, copied)
}

fn draw_value(ui: &Ui, cell: Rect, name: &str, v: &Value, lang: Lang) {
    let x = cell.left() + 16.;
    let y = cell.center().y;
    if name.ends_with("status")
        && let Value::Text(s) = v
    {
        let (bg, fg) = match s.as_str() {
            "Paid" | "Bezahlt" => (c(0x153831), ACC),
            "Shipped" | "Versendet" => (c(0x1b304a), BLUE),
            "Open" | "Offen" => (c(0x3e3021), GOLD),
            "Cancelled" | "Canceled" | "Storniert" => (c(0x40262b), RED),
            _ => (LINE, MUTED),
        };
        let w = (s.chars().count() as f32 * 7. + 32.).min(cell.width() - 26.);
        ui.painter()
            .rect_filled(rect(x - 3., y - 11., w, 22.), 5., bg);
        ui.painter().circle_filled(pos2(x + 8., y), 3., fg);
        ellipsis(ui, rect(x + 17., y - 11., w - 24., 22.), s, bold(12.5), fg);
        return;
    }
    let (txt, f, col) = match v {
        Value::Null => ("NULL".to_string(), mono(13.), DIM),
        Value::Text(s) => (
            s.chars()
                .take(256)
                .collect::<String>()
                .replace(['\n', '\r'], " "),
            font(14.5),
            FG,
        ),
        Value::Real(v) if name.ends_with("_eur") => {
            (lang.number(format!("{v:.2} €")), mono(14.5), FG)
        }
        Value::Int(_) => (v.to_string(), mono(14.), MUTED),
        Value::Bool(_) => (v.to_string(), mono(14.), BLUE),
        _ => (v.to_string(), mono(14.), FG),
    };
    ellipsis(ui, cell.shrink2(vec2(16., 1.)), &txt, f, col);
}
