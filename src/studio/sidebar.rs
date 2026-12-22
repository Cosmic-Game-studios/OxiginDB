use super::*;

pub fn search_id(name: &str) -> Id {
    Id::new(("find", name))
}

pub fn search(
    ui: &mut Ui,
    r: Rect,
    name: &str,
    txt: &mut String,
    hint: &str,
    focus: bool,
    lang: Lang,
) -> bool {
    let mut u = child(ui, r, name);
    let id = search_id(name);
    let active = u.memory(|m| m.has_focus(id));
    u.painter().rect(
        r,
        6.,
        BG,
        Stroke::new(1_f32, if active { ACC } else { LINE }),
        StrokeKind::Inside,
    );
    icon(&u, r.left() + 17., r.center().y, Icon::Search, DIM);
    if name == "tables" && txt.is_empty() && !active {
        let key = rect(r.right() - 54., r.center().y - 10., 46., 20.);
        u.painter().rect_filled(key, 4., SOFT);
        middle(&u, key, lang.text("Ctrl K", "Strg K"), mono(11.), MUTED);
    }
    let edit = TextEdit::singleline(txt)
        .id(id)
        .hint_text(RichText::new(hint).color(DIM))
        .font(font(13.5))
        .desired_width(r.width() - 54.)
        .frame(false)
        .margin(0.);
    let resp = u.place(
        rect(
            r.left() + 34.,
            r.top() + 3.,
            r.width() - 55.,
            r.height() - 6.,
        ),
        edit,
    );
    if focus {
        resp.request_focus();
    }
    if !txt.is_empty()
        && tool(
            &u,
            rect(r.right() - 22., r.center().y - 10., 20., 20.),
            "clear",
            Icon::Close,
            "",
            lang.text("Clear", "Leeren"),
        )
    {
        txt.clear();
        return true;
    }
    resp.changed()
}

impl Studio {
    pub fn header(&mut self, ui: &Ui, w: f32) {
        fill(ui, rect(0., 0., w, 60.), TOP);
        logo(ui, 17., 14.);
        label(ui, 59., 29., "OxiginDB", bold(21.), FG);
        label(ui, 157., 30., "Studio", font(16.), MUTED);
        if tool(
            ui,
            rect(215., 14., 32., 32.),
            "side",
            Icon::Sidebar,
            "",
            self.lang
                .text("Toggle sidebar  ·  Ctrl+B", "Seitenleiste  ·  Strg+B"),
        ) {
            self.sidebar = !self.sidebar;
        }
        line(ui, 258., 15., 0., 30.);
        icon(ui, 288., 30., Icon::Database, ACC);
        let compact = w < 990.;
        let backup = if compact {
            rect(w - 339., 14., 34., 32.)
        } else {
            rect(w - 436., 14., 94., 32.)
        };
        let open = if compact {
            rect(w - 298., 14., 34., 32.)
        } else {
            rect(w - 337., 14., 79., 32.)
        };
        let langs = rect(backup.left() - 90., 15., 74., 30.);
        ui.painter().rect(
            langs,
            6.,
            BG,
            Stroke::new(1_f32, BORDER),
            StrokeKind::Inside,
        );
        for (i, (lang, code, tip)) in [(Lang::En, "EN", "English"), (Lang::De, "DE", "Deutsch")]
            .into_iter()
            .enumerate()
        {
            let item = rect(langs.left() + 2. + 35. * i as f32, 17., 35., 26.);
            let option = hit(ui, item, ("lang", code)).on_hover_text(tip);
            if option.clicked() && self.lang != lang {
                self.set_language(lang);
            }
            let active = self.lang == lang;
            if active || option.hovered() {
                ui.painter()
                    .rect_filled(item, 4., if active { TINT } else { LINE });
            }
            middle(ui, item, code, bold(12.), if active { ACC } else { MUTED });
        }
        let title = self
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or(self.lang.text("In memory", "Arbeitsspeicher"));
        let dw = (langs.left() - 318.).clamp(50., 350.);
        let name = if self.sample {
            format!("{title}   /   {}", self.lang.text("Sample", "Beispiel"))
        } else {
            title.to_owned()
        };
        ellipsis(ui, rect(306., 10., dw, 40.), &name, bold(14.5), FG);
        if let Some(p) = &self.path {
            ui.interact(
                rect(274., 12., dw + 34., 36.),
                ui.id().with("db-tip"),
                Sense::hover(),
            )
            .on_hover_text(p.display().to_string());
        }
        if tool(
            ui,
            backup,
            "snapshot",
            Icon::Copy,
            if compact {
                ""
            } else {
                self.lang.text("Backup", "Sicherung")
            },
            self.lang.text(
                "Save a compact copy of the current database",
                "Kompakte Kopie des aktuellen Datenbestands speichern",
            ),
        ) {
            self.save_copy();
        }
        if tool(
            ui,
            open,
            "open",
            Icon::Folder,
            if compact {
                ""
            } else {
                self.lang.text("Open", "Öffnen")
            },
            self.lang.text(
                "Open database  ·  Ctrl+Shift+O",
                "Datenbank öffnen  ·  Strg+Shift+O",
            ),
        ) {
            self.switch(false);
        }
        if tool(
            ui,
            rect(w - 254., 14., 34., 32.),
            "trash",
            Icon::Trash,
            "",
            self.lang.text(
                "Delete a closed database…",
                "Geschlossene Datenbank löschen…",
            ),
        ) {
            self.trash_dialog();
        }
        let new = rect(w - 210., 13., 155., 34.);
        ui.painter()
            .rect_stroke(new, 6., Stroke::new(1_f32, BORDER), StrokeKind::Inside);
        if tool(
            ui,
            new,
            "new",
            Icon::Plus,
            self.lang.text("New database", "Neue Datenbank"),
            self.lang
                .text("New database  ·  Ctrl+N", "Neue Datenbank  ·  Strg+N"),
        ) {
            self.switch(true);
        }
        if tool(
            ui,
            rect(w - 46., 14., 32., 32.),
            "help",
            Icon::Help,
            "",
            self.lang.text("Quick help  ·  F1", "Kurzhilfe  ·  F1"),
        ) {
            self.help = true;
        }
        line(ui, 0., 59.5, w, 0.);
    }
    pub fn explorer(&mut self, ui: &mut Ui, r: Rect) {
        fill(ui, r, PANEL);
        let w = r.width();
        let top = r.top();
        label(ui, 19., top + 28., "Explorer", bold(17.), FG);
        let migrate = rect(w - 135., top + 13., 96., 30.);
        ui.painter().rect_filled(migrate, 6., SOFT);
        if tool(
            ui,
            migrate,
            "migrate",
            Icon::Download,
            self.lang.text("Migrate", "Migration"),
            self.lang.text(
                "Migrate to a new file  ·  Ctrl+Shift+M",
                "In neue Datei migrieren  ·  Strg+Shift+M",
            ),
        ) {
            self.open_migration();
        }
        if tool(
            ui,
            rect(w - 45., top + 13., 30., 30.),
            "add-table",
            Icon::Plus,
            "",
            self.lang.text(
                "Create a table  ·  Ctrl+Shift+T",
                "Tabelle erstellen  ·  Strg+Shift+T",
            ),
        ) {
            self.open_guide();
        }
        search(
            ui,
            rect(14., top + 55., w - 28., 33.),
            "tables",
            &mut self.search,
            self.lang.text("Search tables", "Tabellen suchen"),
            false,
            self.lang,
        );
        let query = self.search.trim().to_lowercase();
        let total = self.schema.tables.len();
        let matches: Vec<_> = self
            .schema
            .tables
            .iter()
            .filter(|t| query.is_empty() || t.name.to_lowercase().contains(&query))
            .collect();
        let finding = ui.memory(|m| m.has_focus(search_id("tables")));
        label(
            ui,
            19.,
            top + 116.,
            if finding && !matches.is_empty() {
                self.lang.text("ENTER TO OPEN", "ENTER ZUM ÖFFNEN")
            } else {
                self.lang.text("TABLES", "TABELLEN")
            },
            bold(11.5),
            DIM,
        );
        end(
            ui,
            w - 20.,
            top + 116.,
            if query.is_empty() {
                total.to_string()
            } else {
                format!("{} / {total}", matches.len())
            },
            mono(13.),
            MUTED,
        );
        let mut u = child(ui, rect(0., top + 135., w - 1., r.height() - 139.), "tree");
        u.spacing_mut().item_spacing = Vec2::ZERO;
        let mut select = None;
        let mut template = None;
        let mut insert = None;
        ScrollArea::vertical().id_salt(("explorer",&query)).auto_shrink(false).show(&mut u,|u|{
            for (idx,table) in matches.iter().enumerate() {
                let name=&table.name;
                let (_,row)=u.allocate_space(vec2(w-2.,37.));
                let row=row.shrink2(vec2(10.,1.));
                let y=row.center().y;
                let expanded=self.expanded.as_ref()==Some(name);
                let selected=if finding {idx==0} else {expanded};
                let open=hit(u,row.with_max_x(39.),("open",name));
                let sel=hit(u,row.with_min_x(39.),("select",name));
                if selected||sel.hovered()||open.hovered(){
                    u.painter().rect_filled(row,6.,if selected{TINT}else{SOFT});
                }
                let col=if selected{ACC}else{MUTED};
                icon(u,25.,y,if expanded{Icon::Down}else{Icon::Right},col);
                icon(u,49.,y,Icon::Table,col);
                ellipsis(u,rect(66.,y-13.,w-136.,26.),name,bold(14.5),if selected{ACC}else{FG});
                end(u,w-22.,y,table.rows,mono(12.5),if selected{ACC}else{DIM});
                if open.on_hover_text(self.lang.text("Show or hide columns", "Spalten ein- oder ausblenden")).clicked(){
                    self.expanded=if expanded{None}else{Some(name.clone())};
                }
                if sel.on_hover_text(format!("{name}  ·  {}\n{}", self.lang.rows(table.rows), self.lang.text("Preview up to 250 rows", "Vorschau mit bis zu 250 Zeilen öffnen"))).clicked(){
                    self.expanded=Some(name.clone());
                    select=Some(name.clone());
                }
                if expanded{
                    u.add_space(4.);
                    for column in &table.columns {
                        let (_,row)=u.allocate_space(vec2(w-2.,30.));
                        let y=row.center().y;
                        let resp=hit(u,row.with_min_x(35.),("column",name,&column.name));
                        if resp.hovered(){u.painter().rect_filled(row.shrink2(vec2(10.,0.)),4.,SOFT);}
                        line(u,25.,y-15.,0.,30.);
                        let index=table.indexes.iter().find(|(_,col,_)|col==&column.name);
                        let (i,color)=if column.primary{(Icon::Key,GOLD)}else if matches!(column.name.as_str(),"datum"|"date"){(Icon::Calendar,DIM)}
                            else if matches!(column.ty,oxigindb::DataType::Real|oxigindb::DataType::Int){(Icon::Hash,DIM)}else{(Icon::Text,DIM)};
                        icon(u,49.,y,i,color);
                        ellipsis(u,rect(66.,y-12.,w-145.,24.),&column.name,font(14.),MUTED);
                        let ty=column.ty.to_string();
                        end(u,w-22.,y,if ty=="INTEGER"{"INT"}else{&ty},mono(11.5),if index.is_some(){BLUE}else{DIM});
                        let note=index.map_or(String::new(),|(n,_,_)|format!("\nIndex {n}"));
                        if resp.on_hover_text(format!("{}  ·  {}{}{}{}\n{}",column.name,ty,if column.primary{" PRIMARY KEY"}else{""},if column.nullable{""}else{" NOT NULL"},note, self.lang.text("Copy column name", "Spaltenname kopieren"))).clicked(){
                            insert=Some(column.name.clone());
                        }
                    }
                    u.add_space(7.);
                }
            }
            if matches.is_empty(){
                u.add_space(10.);
                u.horizontal(|u|{u.add_space(20.);u.label(RichText::new(if query.is_empty(){self.lang.text("No tables yet", "Noch keine Tabellen")}else{self.lang.text("No matches", "Keine Treffer")}).color(MUTED));});
            }
            u.add_space(20.);
            let y=u.cursor().top();
            line(u,16.,y,w-32.,0.);
            label(u,19.,y+27.,self.lang.text("SQL TEMPLATES", "SQL-VORLAGEN"),bold(11.5),DIM);
            u.add_space(48.);
            let mut templates=vec![("List tables","Tabellenübersicht","SHOW TABLES;")];
            if self.sample{
                templates.extend([("Top products","Top-Produkte","SELECT p.name, SUM(z.menge) AS anzahl\nFROM positionen AS z\nJOIN produkte AS p ON p.id = z.produkt_id\nGROUP BY p.name\nORDER BY anzahl DESC\nLIMIT 10;"),("Orders by status","Statusverteilung","SELECT status, COUNT(*) AS anzahl\nFROM bestellungen\nGROUP BY status\nORDER BY anzahl DESC;"),("Open orders","Offene Bestellungen","SELECT * FROM bestellungen\nWHERE status = 'Offen'\nORDER BY datum DESC;")]);
            }else{templates.push(("First table","Erste Tabelle",self.lang.text(TEMPLATE,TEMPLATE_DE)));}
            for (en,de,sql) in templates{
                let title=self.lang.text(en,de);
                let (_,row)=u.allocate_space(vec2(w-2.,34.));
                if tool(u,row.shrink2(vec2(11.,1.)),("script",title),Icon::File,title,self.lang.text("Open in editor", "Im Editor öffnen")){template=Some((en,de,sql));}
            }
        });
        if let Some(name) = select {
            self.select_table(&name);
        }
        if let Some((en, de, sql)) = template {
            self.add_named(en, de, sql);
        }
        if let Some(name) = insert {
            ui.ctx().copy_text(ident(&name));
            self.notify(self.lang.text("Column name copied", "Spaltenname kopiert"));
        }
        line(ui, w - 0.5, r.top(), 0., r.height());
    }
    pub fn status(&mut self, ui: &Ui, w: f32, h: f32) {
        fill(ui, rect(0., h - 29., w, 29.), TOP);
        line(ui, 0., h - 29., w, 0.);
        let y = h - 15.;
        let storage = self.storage();
        let disk = storage.is_some();
        icon(ui, 20., y, Icon::Dot, if disk { ACC } else { GOLD });
        label(
            ui,
            33.,
            y,
            match storage {
                Some(mode) => format!("{}  ·  {}", self.lang.text("Local", "Lokal"), mode.name()),
                None => self.lang.text("Temporary", "Temporär").to_owned(),
            },
            bold(12.5),
            if disk { ACC } else { GOLD },
        );
        if let Some(mode) = storage {
            ui.interact(
                rect(10., y - 12., 144., 24.),
                ui.id().with("storage-tip"),
                Sense::hover(),
            )
            .on_hover_ui(|ui| {
                ui.label(mode.description(self.lang, self.db.cache_bytes()));
            });
        }
        // Reserve the measured release label first, even during notifications.
        let release = ui.painter().text(
            pos2(w - 16., y),
            Align2::RIGHT_CENTER,
            format!("OxiginDB  {RELEASE}"),
            bold(12.5),
            MUTED,
        );
        let right = release.left() - 24.;
        let (message, face, color) = if let Some((msg, t)) = &self.notice
            && t.elapsed() < Duration::from_secs(3)
        {
            ui.ctx()
                .request_repaint_after(Duration::from_secs(3).saturating_sub(t.elapsed()));
            (msg.as_str(), bold(13.), ACC)
        } else {
            ("UTF-8     ·     SQL", mono(12.), DIM)
        };
        let width = ui
            .painter()
            .layout_no_wrap(message.to_string(), face.clone(), color)
            .size()
            .x
            .ceil();
        let left = (right - width).max(161.);
        ellipsis(
            ui,
            rect(left, y - 11., right - left, 22.),
            message,
            face,
            color,
        );
        let show_size = disk && left > 452.;
        let rows: usize = self.schema.tables.iter().map(|t| t.rows).sum();
        let tables = self.schema.tables.len();
        let noun = if tables == 1 {
            self.lang.text("table", "Tabelle")
        } else {
            self.lang.text("tables", "Tabellen")
        };
        let stats_right = if show_size { 327. } else { left - 12. };
        ellipsis(
            ui,
            rect(161., y - 11., stats_right - 161., 22.),
            &format!("{tables} {noun}   ·   {}", self.lang.rows(rows)),
            font(12.5),
            MUTED,
        );
        if show_size {
            let kb = self.schema.bytes as f64 / 1024.;
            let size = if kb > 1024. {
                self.lang.number(format!("{:.1} MiB", kb / 1024.))
            } else {
                self.lang.number(format!("{kb:.1} KiB"))
            };
            ellipsis(
                ui,
                rect(339., y - 11., left - 351., 22.),
                &size,
                mono(12.),
                DIM,
            );
        }
    }
    pub fn help_modal(&mut self, ctx: &Context) {
        let id = Id::new("help-box");
        let res = Modal::new(id)
            .area(Modal::default_area(id).fade_in(false))
            .frame(Frame::window(&ctx.style()).inner_margin(24))
            .show(ctx, |ui| {
                ui.set_width(492.);
                ui.label(RichText::new("OxiginDB Studio").font(bold(22.)));
                ui.label(RichText::new(format!("{}   /   {RELEASE}", self.lang.text("Local SQL database", "Lokale SQL-Datenbank"))).color(ACC));
                ui.add_space(8.);
                Grid::new("keys").min_col_width(150.).spacing([14.,8.]).show(ui, |ui| {
                    for (key, action) in [
                        (self.lang.text("Ctrl+Enter  /  F5", "Strg+Enter  /  F5"), self.lang.text("Run the selection or the whole tab", "Markierung oder ganzen Tab ausführen")),
                        (self.lang.text("Ctrl+Space", "Strg+Leertaste"), self.lang.text("Show SQL suggestions at the cursor", "SQL-Vorschläge am Cursor öffnen")),
                        (self.lang.text("Ctrl+T", "Strg+T"), self.lang.text("New query", "Neue Abfrage")),
                        (self.lang.text("Ctrl+J", "Strg+J"), self.lang.text("Open the visual query builder", "Visuellen SQL-Builder öffnen")),
                        (self.lang.text("Ctrl+K  /  Enter", "Strg+K  /  Enter"), self.lang.text("Find a table and open the first match", "Tabelle suchen und ersten Treffer öffnen")),
                        (self.lang.text("Ctrl+F  /  Esc", "Strg+F  /  Esc"), self.lang.text("Filter results or clear the active search", "Ergebnis filtern oder Suche löschen")),
                        (self.lang.text("Ctrl+E  /  F6", "Strg+E  /  F6"), self.lang.text("Focus editor or toggle full results", "Editor fokussieren oder Ergebnis vergrößern")),
                        (self.lang.text("Ctrl+W", "Strg+W"), self.lang.text("Close the current tab", "Aktuellen Tab schließen")),
                        (self.lang.text("Ctrl+O  /  Ctrl+S", "Strg+O  /  Strg+S"), self.lang.text("Open or save a SQL file", "SQL-Datei öffnen oder speichern")),
                        (self.lang.text("Ctrl+B", "Strg+B"), self.lang.text("Show or hide the explorer", "Explorer ein- oder ausblenden")),
                        (self.lang.text("Ctrl++  /  Ctrl+−", "Strg++  /  Strg+−"), self.lang.text("Zoom in or out", "Oberfläche vergrößern oder verkleinern")),
                    ] {
                        ui.label(RichText::new(key).font(mono(14.)).color(BLUE));
                        ui.label(action);
                        ui.end_row();
                    }
                });
                ui.add_space(8.);
                ui.separator();
                ui.add_space(8.);
                ui.label(self.lang.text("Click a table to preview its data or the arrow to show its columns. In the results, click a header to sort or a value to copy it.", "Ein Klick auf eine Tabelle öffnet ihre Daten. Der Pfeil zeigt ihre Spalten. Klicke im Ergebnis auf eine Überschrift zum Sortieren oder auf einen Wert zum Kopieren."));
                ui.label(self.lang.text("Each run is one transaction. If a statement fails, OxiginDB rolls back the entire run. Studio shows the last result.", "Ein Durchlauf bildet eine Transaktion. Bei einem Fehler verwirft OxiginDB alle Änderungen dieses Durchlaufs. Das Studio zeigt das letzte Ergebnis."));
                if let Some(p) = &self.path {
                    ui.label(RichText::new(p.display().to_string()).color(MUTED).font(mono(13.)));
                } else {
                    ui.colored_label(GOLD, self.lang.text("Temporary data disappears when you close Studio.", "Temporäre Daten gehen beim Schließen verloren."));
                }
                ui.add_space(8.);
                if ui.button(self.lang.text("Close", "Schließen")).clicked() { ui.close(); }
            });
        if res.should_close() {
            self.help = false;
        }
    }
}
