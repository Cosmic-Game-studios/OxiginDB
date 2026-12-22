use super::*;

impl Studio {
    fn tab_bar(&mut self, ui: &mut Ui, r: Rect) {
        fill(ui, r, PANEL);
        let mut u = child(
            ui,
            rect(r.left(), r.top(), r.width() - 229., r.height()),
            "scripts",
        );
        u.spacing_mut().item_spacing = Vec2::ZERO;
        let mut close = None;
        let mut add = false;
        ScrollArea::horizontal()
            .id_salt("tabs")
            .auto_shrink(false)
            .show(&mut u, |u| {
                u.horizontal(|u| {
                    let mut last = u.data(|d| d.get_temp::<usize>(u.id().with("last")));
                    for (idx, tab) in self.tabs.iter().enumerate() {
                        let active = idx == self.active;
                        let width =
                            (tab.title.chars().count() as f32 * 7.6 + 78.).clamp(128., 214.);
                        let (_, row) = u.allocate_space(vec2(width, 42.));
                        let mid = row.center().y;
                        let resp = hit(
                            u,
                            rect(row.left(), row.top(), width - 29., 42.),
                            ("sql", tab.id),
                        );
                        if active {
                            fill(u, row, BG);
                            fill(u, rect(row.left(), row.top(), width, 2.), ACC);
                            if last != Some(tab.id) {
                                u.scroll_to_rect(row, None);
                                last = Some(tab.id);
                            }
                        } else if resp.hovered() {
                            fill(u, row, SOFT);
                        }
                        icon(
                            u,
                            row.left() + 21.,
                            mid,
                            Icon::Code,
                            if active { ACC } else { DIM },
                        );
                        ellipsis(
                            u,
                            rect(row.left() + 40., mid - 14., width - 70., 28.),
                            &tab.title,
                            bold(13.5),
                            if active { FG } else { MUTED },
                        );
                        if resp.on_hover_text(&tab.title).clicked() {
                            self.active = idx;
                        }
                        if tool(
                            u,
                            rect(row.right() - 29., mid - 11., 22., 22.),
                            ("close", tab.id),
                            if tab.dirty { Icon::Dot } else { Icon::Close },
                            "",
                            if tab.dirty {
                                self.lang.text(
                                    "Unsaved SQL · Close tab",
                                    "Ungespeichertes SQL · Tab schließen",
                                )
                            } else {
                                self.lang
                                    .text("Close tab  ·  Ctrl+W", "Tab schließen  ·  Strg+W")
                            },
                        ) {
                            close = Some(idx);
                        }
                        line(u, row.right() - 0.5, row.top(), 0., 42.);
                    }
                    if let Some(last) = last {
                        let key = u.id().with("last");
                        u.data_mut(|d| d.insert_temp(key, last));
                    }
                    let (_, row) = u.allocate_space(vec2(45., 42.));
                    add = tool(
                        u,
                        row.shrink(5.),
                        "add",
                        Icon::Plus,
                        "",
                        self.lang
                            .text("New query  ·  Ctrl+T", "Neue Abfrage  ·  Strg+T"),
                    );
                });
            });
        if let Some(idx) = close {
            self.close_tab(idx);
        }
        if add {
            self.add_named("Query", "Abfrage", "");
        }
        let builder = rect(r.right() - 222., r.top() + 6., 130., 30.);
        ui.painter().rect_filled(builder, 6., SOFT);
        if tool(
            ui,
            builder,
            "query-builder",
            Icon::Plan,
            self.lang.text("Query builder", "SQL-Builder"),
            self.lang.text(
                "Build a SELECT query  ·  Ctrl+J",
                "SELECT zusammenstellen  ·  Strg+J",
            ),
        ) {
            self.open_builder();
        }
        if tool(
            ui,
            rect(r.right() - 83., r.top() + 6., 32., 30.),
            "load",
            Icon::Folder,
            "",
            self.lang
                .text("Open SQL  ·  Ctrl+O", "SQL öffnen  ·  Strg+O"),
        ) {
            self.load_sql();
        }
        if tool(
            ui,
            rect(r.right() - 44., r.top() + 6., 32., 30.),
            "save",
            Icon::Save,
            "",
            self.lang
                .text("Save SQL  ·  Ctrl+S", "SQL speichern  ·  Strg+S"),
        ) {
            self.save_sql();
        }
        line(ui, r.left(), r.bottom() - 0.5, r.width(), 0.);
    }
    pub fn editor(&mut self, ui: &mut Ui, r: Rect) {
        self.tab_bar(ui, rect(r.left(), r.top(), r.width(), 42.));
        let code = rect(r.left(), r.top() + 42., r.width(), r.height() - 99.);
        let gutter = 58.;
        let text_rect = rect(
            code.left() + gutter,
            code.top(),
            code.width() - gutter - 5.,
            code.height(),
        );
        let mut u = child(ui, text_rect, "editor");
        let tab = &mut self.tabs[self.active];
        let mut line_pos = (1, 1);
        let mut y0 = 0.;
        let mut row_centers = Vec::new();
        ScrollArea::both()
            .id_salt(("editor", tab.id))
            .auto_shrink(false)
            .show(&mut u, |u| {
                u.add_space(13.);
                let id = Id::new(("code", tab.id));
                tab.completion
                    .keys(u.ctx(), u.memory(|m| m.has_focus(id)) || self.focus);
                let out = TextEdit::multiline(&mut tab.text)
                    .id(id)
                    .font(mono(17.))
                    .frame(false)
                    .desired_width(text_rect.width() - 12.)
                    .desired_rows(((text_rect.height() - 18.) / 20.) as usize)
                    .margin(0.)
                    .layouter(&mut highlight::layout)
                    .hint_text(self.lang.text("Write SQL here …", "SQL eingeben …"))
                    .code_editor()
                    .show(u);
                if self.focus {
                    out.response.request_focus();
                    self.focus = false;
                }
                if out.response.changed() {
                    tab.dirty = true;
                }
                let cursor = out.cursor_range.or_else(|| out.state.cursor.char_range());
                tab.selection = cursor.and_then(|selection| {
                    let range = selection.as_sorted_char_range();
                    if range.is_empty() {
                        return None;
                    }
                    Some(
                        tab.text
                            .chars()
                            .skip(range.start)
                            .take(range.len())
                            .collect(),
                    )
                });
                if let Some(cur) = cursor {
                    let rc = out.galley.layout_from_cursor(cur.primary);
                    line_pos = (rc.row + 1, rc.column + 1);
                }
                if tab
                    .completion
                    .show(u.ctx(), &self.schema, &mut tab.text, &out, self.lang)
                {
                    tab.dirty = true;
                    tab.selection = None;
                }
                y0 = out.galley_pos.y;
                for (idx, row) in out.galley.rows.iter().enumerate() {
                    let mid = y0 + row.rect().center().y;
                    if mid > code.bottom() + 20. {
                        break;
                    }
                    if mid > code.top() - 20. {
                        row_centers.push((idx, mid));
                    }
                }
            });
        let g = child(
            ui,
            rect(code.left(), code.top(), gutter, code.height()),
            "numbers",
        );
        for (i, y) in row_centers {
            if i + 1 == line_pos.0 {
                g.painter()
                    .rect_filled(rect(code.left() + 9., y - 8., 3., 16.), 2., ACC);
            }
            end(
                &g,
                code.left() + 36.,
                y,
                i + 1,
                mono(14.),
                if i + 1 == line_pos.0 {
                    ACC
                } else {
                    c(0x69798a)
                },
            );
        }
        let y = r.bottom() - 29.;
        let x = r.left() + 17.;
        let run = rect(x, y - 17., 166., 34.);
        let resp = hit(ui, run, "run");
        let busy = self.pending.is_some();
        let empty = tab.runnable().is_empty();
        let col = if busy || empty {
            MUTED
        } else if resp.is_pointer_button_down_on() {
            c(0x35bb9d)
        } else if resp.hovered() {
            c(0x8bf6d9)
        } else {
            ACC
        };
        ui.painter().rect_filled(run, 6., col);
        let selected = tab.selection.is_some();
        icon(
            ui,
            x + 17.,
            y,
            if busy { Icon::Time } else { Icon::Play },
            DARK,
        );
        let action = if busy {
            self.lang.text("Running …", "Läuft …")
        } else if selected {
            self.lang.text("Run selected", "Auswahl")
        } else {
            self.lang.text("Run query", "Ausführen")
        };
        label(ui, x + 32., y, action, bold(13.5), DARK);
        end(
            ui,
            x + 155.,
            y,
            self.lang.text("Ctrl ↵", "Strg ↵"),
            mono(12.5),
            c(0x236457),
        );
        let go = resp
            .on_hover_text(self.lang.text(
                "Run SQL  ·  Ctrl+Enter or F5",
                "SQL ausführen  ·  Strg+Enter oder F5",
            ))
            .clicked();
        let preview = tool(
            ui,
            rect(x + 178., y - 16., 108., 32.),
            "preview",
            Icon::Check,
            self.lang.text("Preview", "Vorschau"),
            self.lang.text(
                "Test SQL and roll back all changes",
                "SQL testen und alle Änderungen verwerfen",
            ),
        );
        let plan = tool(
            ui,
            rect(
                x + 288.,
                y - 16.,
                if r.width() > 740. { 104. } else { 36. },
                32.,
            ),
            "explain",
            Icon::Plan,
            if r.width() > 740. {
                self.lang.text("Explain", "Erklären")
            } else {
                ""
            },
            self.lang.text(
                "Run EXPLAIN on one SELECT query",
                "EXPLAIN für eine SELECT-Abfrage ausführen",
            ),
        );
        if r.width() > 870.
            && tool(
                ui,
                rect(x + 393., y - 16., 120., 32.),
                "suggest",
                Icon::Code,
                self.lang.text("Suggest", "Vorschläge"),
                self.lang.text(
                    "Complete SQL  ·  Ctrl+Space",
                    "SQL vervollständigen  ·  Strg+Leertaste",
                ),
            )
        {
            self.focus = true;
            tab.completion.open = true;
            ui.ctx().request_repaint();
        }
        let copy_x = if r.width() > 870. {
            x + 515.
        } else if r.width() > 740. {
            x + 394.
        } else {
            x + 330.
        };
        let wide = r.width() > 930.;
        let copy = tool(
            ui,
            rect(copy_x, y - 16., if wide { 112. } else { 34. }, 32.),
            "copy-sql",
            Icon::Copy,
            if wide {
                self.lang.text("Copy SQL", "SQL kopieren")
            } else {
                ""
            },
            self.lang.text(
                "Copy selection or entire SQL tab",
                "Auswahl oder ganzen SQL-Tab kopieren",
            ),
        );
        let info_left = copy_x + if wide { 123. } else { 42. };
        if let Some(selection) = &tab.selection {
            let n = selection.chars().count();
            let text = format!("{n} {}", self.lang.text("selected", "markiert"));
            let w = (r.right() - 143. - info_left).clamp(0., 148.);
            let area = rect(r.right() - 143. - w, y - 12., w, 24.);
            if w > 50. {
                ui.painter().rect_filled(area, 6., TINT);
                ellipsis(ui, area.shrink2(vec2(10., 0.)), &text, bold(12.5), ACC);
            }
        } else if tab.result.is_some()
            && tab.text.trim() != tab.last_sql.trim()
            && r.right() - info_left > 275.
        {
            end(
                ui,
                r.right() - 148.,
                y,
                self.lang.text("Last run", "Letzte Ausführung"),
                font(12.5),
                GOLD,
            );
            ui.interact(
                rect(r.right() - 275., y - 14., 130., 28.),
                ui.id().with("last-sql"),
                Sense::hover(),
            )
            .on_hover_text(&tab.last_sql);
        }
        end(
            ui,
            r.right() - 22.,
            y,
            format!(
                "{} {}   {} {}",
                self.lang.text("Ln", "Z."),
                line_pos.0,
                self.lang.text("Col", "Sp."),
                line_pos.1
            ),
            mono(12.5),
            DIM,
        );
        if preview && !busy && !empty {
            let sql = tab.runnable().to_owned();
            self.run_sql(sql, true);
            return;
        }
        if copy {
            ui.ctx()
                .copy_text(tab.selection.as_ref().unwrap_or(&tab.text).clone());
            self.notify(self.lang.text("SQL copied", "SQL kopiert"));
        }
        if go && !busy {
            self.run();
        }
        if plan && !busy {
            let t = &self.tabs[self.active];
            let sql = t.runnable();
            let now = Instant::now();
            if let Ok(batch) = SqlBatch::parse(sql)
                && matches!(batch.statements(), [Statement::Select(_)])
            {
                let result = batch.explain(&self.db);
                let done = Finished {
                    preview: false,
                    sql: format!("EXPLAIN {sql}"),
                    elapsed: now.elapsed(),
                    result,
                    plan: None,
                };
                self.accept(done);
            } else {
                self.notify(self.lang.text(
                    "Select a single SELECT query.",
                    "Bitte genau eine SELECT-Abfrage wählen.",
                ));
            }
        }
    }
}
