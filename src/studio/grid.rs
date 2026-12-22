//! Result coordinates are positions in the currently filtered, sorted view.
use super::*;

#[derive(Default)]
pub(super) struct Selection {
    pub cell: Option<(usize, usize)>,
    pub inspect: bool,
    pub reveal: bool,
    pub offset: Vec2,
    pub page: usize,
    copied: Option<(Instant, String)>,
}

pub fn id(tab: usize) -> Id {
    Id::new(("result-focus", tab))
}

pub fn focus(ctx: &Context, tab: usize) {
    ctx.memory_mut(|m| m.request_focus(id(tab)));
}

#[derive(PartialEq)]
enum CopyTarget {
    Cell,
    Row,
}

// Native egui-winit turns both Ctrl+C and Ctrl+Shift+C into Event::Copy.
// Other integrations can send raw key events instead.
fn copy_request(ctx: &Context) -> Option<CopyTarget> {
    ctx.input_mut(|input| {
        let shift = input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
        let ctrl = input.consume_key(Modifiers::COMMAND, Key::C);
        let len = input.events.len();
        input.events.retain(|e| !matches!(e, Event::Copy));
        if shift || (len != input.events.len() && input.modifiers.shift) {
            Some(CopyTarget::Row)
        } else if ctrl || len != input.events.len() {
            Some(CopyTarget::Cell)
        } else {
            None
        }
    })
}

impl Studio {
    pub fn focus_grid(&mut self, ctx: &Context) {
        let t = &mut self.tabs[self.active];
        if t.order.is_empty() || self.pending.as_ref().is_some_and(|(id, _)| *id == t.id) {
            self.notify(
                self.lang
                    .text("No visible rows to inspect", "Keine sichtbaren Zeilen"),
            );
            return;
        }
        self.focus = false;
        t.view = View::Table;
        t.grid.cell.get_or_insert((0, 0));
        t.grid.reveal = true;
        focus(ctx, t.id);
    }

    pub fn grid_keys(&mut self, ctx: &Context) -> bool {
        let tab = &mut self.tabs[self.active];
        let grid = &mut tab.grid;
        let Some((mut row, mut col)) = grid.cell else {
            return false;
        };
        let Some(Ok(q)) = &tab.result else {
            return false;
        };
        if tab.view != View::Table
            || tab.order.is_empty()
            || q.columns.is_empty()
            || self.pending.as_ref().is_some_and(|(id, _)| *id == tab.id)
        {
            return false;
        }
        let key = |k| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let fid = id(tab.id);
        if ctx
            .memory(|m| m.has_focus(fid) || (m.focused().is_none() && m.had_focus_last_frame(fid)))
            && key(Key::Escape)
        {
            grid.cell = None;
            self.full = false;
            self.focus = true;
            return true;
        }
        if !ctx.memory(|m| m.has_focus(fid)) {
            return false;
        }
        let last = tab.order.len() - 1;
        let max_col = q.columns.len() - 1;
        let command = |k| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        let copy = copy_request(ctx);
        if copy == Some(CopyTarget::Row) {
            ctx.copy_text(results::copy_row(q, tab.order[row]));
            self.notify(self.lang.text("Row copied", "Zeile kopiert"));
        } else if copy == Some(CopyTarget::Cell) {
            ctx.copy_text(q.rows[tab.order[row]][col].to_string());
            self.notify(self.lang.text("Value copied", "Wert kopiert"));
        } else if key(Key::Enter) {
            grid.inspect = true;
        } else {
            if command(Key::Home) {
                row = 0;
            } else if command(Key::End) {
                row = last;
            } else if key(Key::Home) {
                col = 0;
            } else if key(Key::End) {
                col = max_col;
            } else if key(Key::PageUp) {
                row = row.saturating_sub(grid.page.max(1));
            } else if key(Key::PageDown) {
                row = (row + grid.page.max(1)).min(last);
            } else if key(Key::ArrowDown) {
                row = (row + 1).min(last);
            } else if key(Key::ArrowUp) {
                row = row.saturating_sub(1);
            } else if key(Key::ArrowRight) {
                col = (col + 1).min(max_col);
            } else if key(Key::ArrowLeft) {
                col = col.saturating_sub(1);
            } else {
                return false;
            }
            grid.cell = Some((row, col));
            grid.reveal = true;
        }
        true
    }

    pub fn row_modal(&mut self, ctx: &Context) {
        let lang = self.lang;
        let t = &mut self.tabs[self.active];
        let grid = &mut t.grid;
        let (Some((mut n, col)), Some(Ok(q))) = (grid.cell, &t.result) else {
            grid.inspect = false;
            return;
        };
        if n >= t.order.len() {
            grid.inspect = false;
            return;
        }
        let count = t.order.len();
        let response = workspace::dialog("row-inspector").show(ctx, |ui| {
            let width = (ctx.content_rect().width() - 90.).clamp(380., 652.);
            ui.set_width(width);
            let (_, head) = ui.allocate_space(vec2(width, 34.));
            let x = head.left();
            let y = head.center().y;
            icon(ui, x + 11., y, Icon::Table, ACC);
            label(
                ui,
                x + 32.,
                y,
                lang.text("Row details", "Zeilendetails"),
                bold(21.),
                FG,
            );
            let btn = |dx| rect(head.right() - dx, y - 15., 30., 30.);
            if tool(
                ui,
                btn(237.),
                "prev-row",
                Icon::Up,
                "",
                lang.text("Previous row  ·  ↑", "Vorige Zeile  ·  ↑"),
            ) || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp))
            {
                n = n.saturating_sub(1);
            }
            if tool(
                ui,
                btn(81.),
                "next-row",
                Icon::Down,
                "",
                lang.text("Next row  ·  ↓", "Nächste Zeile  ·  ↓"),
            ) || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown))
            {
                n = (n + 1).min(count - 1);
            }
            if tool(
                ui,
                btn(30.),
                "close-row",
                Icon::Close,
                "",
                lang.text("Close  ·  Esc", "Schließen  ·  Esc"),
            ) {
                ui.close();
            }
            if grid.cell != Some((n, col)) {
                grid.cell = Some((n, col));
                grid.reveal = true;
                grid.copied = None;
            }
            middle(
                ui,
                rect(head.right() - 207., head.top(), 126., 34.),
                format!("{} / {count}", n + 1),
                mono(14.),
                ACC,
            );
            ui.add_space(6.);
            let h = (ctx.content_rect().height() - 246.).clamp(140., 418.);
            let row = &q.rows[t.order[n]];
            ScrollArea::vertical()
                .id_salt(("row-fields", t.id, t.execution, n))
                .max_height(h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (i, (name, v)) in q.columns.iter().zip(row).enumerate() {
                        let active = i == col;
                        let frame = Frame::new()
                            .fill(if active { TINT } else { PANEL })
                            .inner_margin(10)
                            .corner_radius(6.);
                        frame.show(ui, |ui| {
                            let width = width - 35.;
                            ui.set_width(width);
                            let name_w = (width * 0.30).min(180.);
                            let start = ui.cursor().min;
                            let shown = preview(v, 4096);
                            let color = match v {
                                Value::Null => DIM,
                                Value::Text(_) => FG,
                                _ => BLUE,
                            };
                            let value_w = width - name_w - 52.;
                            let text = ui.painter().layout(shown, mono(15.), color, value_w);
                            let h = text.size().y.max(25.);
                            ui.allocate_space(vec2(width, h));
                            let name_r = rect(start.x, start.y, name_w - 9., 25.);
                            ellipsis(
                                ui,
                                name_r,
                                name,
                                bold(14.),
                                if active { ACC } else { MUTED },
                            );
                            ui.interact(name_r, ui.id().with(("field", i)), Sense::hover())
                                .on_hover_text(name);
                            ui.painter().galley(
                                start + vec2(name_w, ((25. - text.size().y) * 0.5).max(0.)),
                                text,
                                color,
                            );
                            if tool(
                                ui,
                                rect(start.x + width - 32., start.y - 2., 32., 29.),
                                ("copy-field", i),
                                Icon::Copy,
                                "",
                                lang.text("Copy full value", "Vollständigen Wert kopieren"),
                            ) {
                                ctx.copy_text(v.to_string());
                                grid.copied = Some((
                                    Instant::now(),
                                    lang.text("Value copied", "Wert kopiert").into(),
                                ));
                            }
                        });
                    }
                });
            ui.add_space(3.);
            ui.separator();
            let (_, foot) = ui.allocate_space(vec2(width, 32.));
            let button = rect(foot.right() - 152., foot.top(), 152., 32.);
            ui.painter().rect_filled(button, 6., SOFT);
            let copy = copy_request(ctx);
            if tool(
                ui,
                button,
                "row-tsv",
                Icon::Copy,
                lang.text("Copy row", "Zeile kopieren"),
                lang.text("Copy as tab-separated text", "Mit Tabulatoren kopieren"),
            ) || copy == Some(CopyTarget::Row)
            {
                ctx.copy_text(results::copy_row(q, t.order[n]));
                grid.copied = Some((
                    Instant::now(),
                    lang.text("Row copied", "Zeile kopiert").into(),
                ));
            } else if copy == Some(CopyTarget::Cell) {
                ctx.copy_text(row[col].to_string());
                grid.copied = Some((
                    Instant::now(),
                    lang.text("Value copied", "Wert kopiert").into(),
                ));
            }
            let (hint, color) = match &grid.copied {
                Some((time, msg)) if time.elapsed() < Duration::from_secs(2) => {
                    ctx.request_repaint_after(
                        Duration::from_secs(2).saturating_sub(time.elapsed()),
                    );
                    (msg.as_str(), ACC)
                }
                _ => (
                    lang.text(
                        "↑ ↓  Browse rows    ·    Esc  Back to results",
                        "↑ ↓  Zeilen wechseln    ·    Esc  Zurück zum Ergebnis",
                    ),
                    MUTED,
                ),
            };
            ellipsis(
                ui,
                foot.with_max_x(button.left() - 15.),
                hint,
                font(13.5),
                color,
            );
        });
        if response.should_close() {
            grid.inspect = false;
            grid.copied = None;
            grid.reveal = true;
            self.return_focus = Some(id(t.id));
            ctx.request_repaint();
        }
    }
}

fn preview(v: &Value, max: usize) -> String {
    let Value::Text(s) = v else {
        return v.to_string();
    };
    let mut chars = s.chars();
    let mut value = chars.by_ref().take(max).collect::<String>();
    if chars.next().is_some() {
        value.push('…');
    }
    value
}

impl Selection {
    pub fn footer(
        &mut self,
        ui: &Ui,
        area: Rect,
        q: &QueryResult,
        order: &[usize],
        lang: Lang,
        tab: usize,
    ) -> Option<&'static str> {
        let (n, c) = self.cell?;
        let idx = *order.get(n)?;
        let v = &q.rows[idx][c];
        fill(ui, area, TOP);
        line(ui, area.left(), area.top(), area.width(), 0.);
        let y = area.center().y;
        let mut x = area.left() + 15.;
        let position = format!("{} {} / {}", lang.text("Row", "Zeile"), n + 1, order.len());
        let width = (position.chars().count() as f32 * 7.5 + 10.).min(172.);
        ellipsis(ui, rect(x, y - 12., width, 24.), &position, mono(13.), ACC);
        x += width + 4.;
        let inspect = rect(area.right() - 127., y - 14., 116., 28.);
        let copy = rect(inspect.left() - 141., y - 14., 135., 28.);
        let cell = rect(copy.left() - 123., y - 14., 118., 28.);
        let available = cell.left() - x - 8.;
        let col_w = (q.columns[c].chars().count() as f32 * 7.7 + 17.).min(available * 0.5);
        ellipsis(
            ui,
            rect(x, y - 11., col_w, 22.),
            &q.columns[c],
            bold(13.),
            MUTED,
        );
        ellipsis(
            ui,
            rect(x + col_w, y - 11., available - col_w, 22.),
            &preview(v, 256).replace(['\r', '\n'], " "),
            mono(13.5),
            FG,
        );
        ui.painter().rect_filled(inspect, 5., SOFT);
        if tool(
            ui,
            inspect,
            "inspect",
            Icon::Table,
            "Details",
            lang.text("Row details  ·  Enter", "Zeilendetails  ·  Enter"),
        ) {
            self.inspect = true;
        }
        end(ui, inspect.right() - 6., y, "Enter", mono(11.), DIM);
        if tool(
            ui,
            cell,
            "copy-cell",
            Icon::Copy,
            lang.text("Copy value", "Wert kopieren"),
            lang.text("Copy value  ·  Ctrl+C", "Wert kopieren  ·  Strg+C"),
        ) {
            focus(ui.ctx(), tab);
            ui.ctx().copy_text(v.to_string());
            return Some(lang.text("Value copied", "Wert kopiert"));
        }
        if tool(
            ui,
            copy,
            "copy-row",
            Icon::Copy,
            lang.text("Copy row", "Zeile kopieren"),
            lang.text(
                "Copy row  ·  Ctrl+Shift+C",
                "Zeile kopieren  ·  Strg+Shift+C",
            ),
        ) {
            focus(ui.ctx(), tab);
            ui.ctx().copy_text(results::copy_row(q, idx));
            return Some(lang.text("Row copied", "Zeile kopiert"));
        }
        None
    }
}
