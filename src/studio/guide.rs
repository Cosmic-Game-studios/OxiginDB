use super::*;
use oxigindb::{Column, DataType};
use workspace::Job;

pub(super) struct Guide {
    name: String,
    columns: Vec<Column>,
    edited: bool,
    focus_added: bool,
    error: Option<String>,
    job: Option<Job<Schema>>,
}

enum Action {
    Create(String),
    Draft(String),
}

impl Guide {
    fn new(lang: Lang, schema: &Schema) -> Self {
        let base = lang.text("projects", "projekte");
        let mut name = base.to_owned();
        let mut suffix = 2;
        while schema.tables.iter().any(|t| t.name == name) {
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        Self {
            name,
            columns: vec![
                Column {
                    name: "id".into(),
                    ty: DataType::Int,
                    primary: true,
                    nullable: false,
                },
                Column {
                    name: "name".into(),
                    ty: DataType::Text,
                    primary: false,
                    nullable: false,
                },
            ],
            edited: false,
            focus_added: false,
            error: None,
            job: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn can_discard(&self, lang: Lang) -> bool {
        !self.edited
            || confirm(
                lang.text("Discard table design?", "Tabellenentwurf verwerfen?"),
                lang.text(
                    "Close the form without saving your column definitions?",
                    "Formular ohne Speichern der Spalten schließen?",
                ),
            )
    }

    fn sql(&self, lang: Lang, schema: &Schema) -> Result<String, String> {
        let invalid =
            |s: &str| s.trim().is_empty() || s.contains(['.', '*']) || s.contains(char::is_control);
        let name = self.name.trim();
        if invalid(&self.name) {
            return Err(lang
                .text(
                    "Enter a table name without periods, asterisks or control characters.",
                    "Tabellennamen ohne Punkte, Sternchen oder Steuerzeichen eingeben.",
                )
                .into());
        }
        if schema.tables.iter().any(|t| t.name == name) {
            return Err(lang
                .text(
                    "This table already exists. Choose another name.",
                    "Diese Tabelle existiert bereits. Wähle einen anderen Namen.",
                )
                .into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut fields = Vec::new();
        for (i, c) in self.columns.iter().enumerate() {
            let column = c.name.trim();
            if invalid(&c.name) || !seen.insert(column.to_lowercase()) {
                return Err(format!(
                    "{} {} · {}",
                    lang.text("Column", "Spalte"),
                    i + 1,
                    lang.text(
                        "Enter a unique name without periods, asterisks or control characters.",
                        "Eindeutigen Namen ohne Punkte, Sternchen oder Steuerzeichen eingeben."
                    )
                ));
            }
            let modifier = if c.primary {
                " PRIMARY KEY"
            } else if !c.nullable {
                " NOT NULL"
            } else {
                ""
            };
            fields.push(format!("{} {}{modifier}", ident(column), c.ty));
        }
        let sql = format!(
            "CREATE TABLE {} (\n    {}\n);",
            ident(name),
            fields.join(",\n    ")
        );
        let parsed = SqlBatch::parse(&sql)?;
        if !matches!(parsed.statements(), [Statement::CreateTable { .. }]) {
            return Err(lang
                .text("Check your table definition.", "Prüfe den Tabellenentwurf.")
                .into());
        }
        Ok(sql)
    }

    fn columns_ui(&mut self, ui: &mut Ui, lang: Lang) {
        let (_, head) = ui.allocate_space(vec2(ui.available_width(), 32.));
        ui.painter().rect_filled(head, 4., SOFT);
        for (x, name) in [
            (12., lang.text("Column name", "Spaltenname")),
            (238., lang.text("Data type", "Datentyp")),
            (405., lang.text("Primary key", "Primärschlüssel")),
            (519., lang.text("Required", "Pflichtfeld")),
        ] {
            label(ui, head.left() + x, head.center().y, name, bold(13.), MUTED);
        }
        let mut remove = None;
        let mut key = None;
        let count = self.columns.len();
        let mut changed = false;
        ScrollArea::vertical()
            .id_salt("fields")
            .max_height(139.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, c) in self.columns.iter_mut().enumerate() {
                    let (_, r) = ui.allocate_space(vec2(640., 39.));
                    let mut row = child(ui, r, ("column", i));
                    let area = |x, w| rect(r.left() + x, r.top() + 3., w, 32.);
                    let name = row.place(
                        area(4., 210.),
                        TextEdit::singleline(&mut c.name)
                            .margin(vec2(9., 6.))
                            .hint_text(lang.text("Column name", "Spaltenname")),
                    );
                    if self.focus_added && i + 1 == count {
                        name.request_focus();
                        name.scroll_to_me(Some(Align::Center));
                        self.focus_added = false;
                    }
                    changed |= name.changed();
                    let mut ty = child(&mut row, area(226., 171.), "type");
                    ty.spacing_mut().interact_size.y = 30.;
                    ty.spacing_mut().button_padding = vec2(8., 4.);
                    let desc = |t| match t {
                        DataType::Int => lang.text("Whole number", "Ganze Zahl"),
                        DataType::Text => "Text",
                        DataType::Real => lang.text("Real number", "Kommazahl"),
                        DataType::Bool => lang.text("Yes / No", "Ja / Nein"),
                    };
                    ComboBox::from_id_salt("type")
                        .width(166.)
                        .selected_text(desc(c.ty))
                        .show_ui(&mut ty, |ui| {
                            for t in [
                                DataType::Int,
                                DataType::Text,
                                DataType::Real,
                                DataType::Bool,
                            ] {
                                changed |= ui.selectable_value(&mut c.ty, t, desc(t)).changed();
                            }
                        });
                    let radio = hit(&row, area(422., 52.), "primary").on_hover_text(lang.text(
                        "Set or clear the primary key",
                        "Primärschlüssel setzen oder entfernen",
                    ));
                    radio.widget_info(|| {
                        WidgetInfo::selected(WidgetType::RadioButton, true, c.primary, &c.name)
                    });
                    let p = radio.rect.center();
                    let edge = if radio.hovered() || radio.has_focus() {
                        BLUE
                    } else if c.primary {
                        ACC
                    } else {
                        DIM
                    };
                    row.painter()
                        .circle_stroke(p, 8., Stroke::new(1.5_f32, edge));
                    if c.primary {
                        row.painter().circle_filled(p, 4.5, ACC);
                    }
                    if radio.clicked() {
                        key = Some((i, !c.primary));
                    }
                    let r = area(524., 52.);
                    let required = if c.primary {
                        row.interact(r, row.id().with("required"), Sense::hover())
                            .on_hover_text(lang.text(
                                "A primary key is always required.",
                                "Ein Primärschlüssel ist immer erforderlich.",
                            ))
                    } else {
                        hit(&row, r, "required")
                    };
                    required.widget_info(|| {
                        WidgetInfo::selected(WidgetType::Checkbox, !c.primary, !c.nullable, &c.name)
                    });
                    let color = if c.primary {
                        MUTED
                    } else if required.hovered() || required.has_focus() {
                        BLUE
                    } else if c.nullable {
                        DIM
                    } else {
                        ACC
                    };
                    row.painter().rect(
                        Rect::from_center_size(r.center(), vec2(17., 17.)),
                        4.,
                        if c.nullable { BG } else { color },
                        Stroke::new(1.5_f32, color),
                        StrokeKind::Inside,
                    );
                    if !c.nullable {
                        icon(&row, r.center().x, r.center().y, Icon::Check, DARK);
                    }
                    if required.clicked() && !c.primary {
                        c.nullable = !c.nullable;
                        changed = true;
                    }
                    if count > 1
                        && tool(
                            &row,
                            area(601., 32.),
                            "remove",
                            Icon::Close,
                            "",
                            lang.text("Remove column", "Spalte entfernen"),
                        )
                    {
                        remove = Some(i);
                    }
                }
            });
        if let Some((selected, enabled)) = key {
            for (i, c) in self.columns.iter_mut().enumerate() {
                c.primary = i == selected && enabled;
                if c.primary {
                    c.nullable = false;
                }
            }
            changed = true;
        }
        if let Some(i) = remove {
            self.columns.remove(i);
            changed = true;
        }
        if ui
            .button(lang.text("+   Add column", "+   Spalte hinzufügen"))
            .clicked()
        {
            self.columns.push(Column {
                name: String::new(),
                ty: DataType::Text,
                primary: false,
                nullable: true,
            });
            self.focus_added = true;
            changed = true;
        }
        if changed {
            self.error = None;
            self.edited = true;
        }
    }

    fn show(&mut self, ui: &mut Ui, lang: Lang, schema: &Schema) -> Option<Action> {
        ui.set_width(654.);
        ui.visuals_mut().extreme_bg_color = BG;
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1_f32, BORDER);
        workspace::title(ui, Icon::Table, lang.text("New table", "Neue Tabelle"));
        ui.colored_label(
            MUTED,
            lang.text(
                "Start with these two columns or change them to fit your data.",
                "Übernimm diese beiden Spalten oder passe sie an deine Daten an.",
            ),
        );
        ui.add_space(10.);
        ui.label(RichText::new(lang.text("Table name", "Tabellenname")).font(bold(14.)));
        if ui
            .add_sized(
                [ui.available_width(), 36.],
                TextEdit::singleline(&mut self.name).margin(vec2(10., 7.)),
            )
            .changed()
        {
            self.edited = true;
            self.error = None;
        }
        ui.add_space(10.);
        self.columns_ui(ui, lang);
        ui.add_space(7.);
        let sql = self.sql(lang, schema);
        if let Some(error) = self.error.as_ref().or(sql.as_ref().err()) {
            workspace::error(ui, error);
        } else {
            let (_, note) = ui.allocate_space(vec2(ui.available_width(), 38.));
            ui.painter().rect_filled(note, 5., SOFT);
            icon(ui, note.left() + 18., note.center().y, Icon::Key, GOLD);
            label(ui,note.left()+36.,note.center().y,lang.text(
                "A primary key needs a unique value for each row. You supply it when adding data.",
                "Gib beim Einfügen einer Zeile einen eindeutigen Wert für den Primärschlüssel an."),font(14.),MUTED);
        }
        ui.add_space(4.);
        ui.separator();
        ui.add_space(4.);
        let mut action = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    sql.is_ok(),
                    Button::new(lang.text("Open as SQL", "Als SQL öffnen")),
                )
                .clicked()
            {
                action = sql.clone().ok().map(Action::Draft);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if workspace::primary(
                    ui,
                    sql.is_ok(),
                    lang.text("Create table", "Tabelle erstellen"),
                ) {
                    action = sql.ok().map(Action::Create);
                }
                if ui.button(lang.text("Cancel", "Abbrechen")).clicked() {
                    ui.close();
                }
            });
        });
        action
    }
}

impl Studio {
    pub(super) fn open_guide(&mut self) {
        if self.pending.is_some() {
            self.notify(self.lang.text(
                "Wait for the query to finish.",
                "Bitte das Ende der Abfrage abwarten.",
            ));
            return;
        }
        self.guide = Some(Guide::new(self.lang, &self.schema));
    }

    pub(super) fn guide_modal(&mut self, ctx: &Context) {
        let Some(mut form) = self.guide.take() else {
            return;
        };
        let lang = self.lang;
        if let Some(job) = &form.job {
            match job.poll(ctx, lang) {
                Some(Ok(schema)) => {
                    self.schema = schema;
                    self.search.clear();
                    self.expanded = Some(form.name.trim().to_owned());
                    let remove_sample = self.tabs.len() == 1
                        && !self.tabs[0].dirty
                        && self.tabs[0].translated_title == Some(("First table", "Erste Tabelle"))
                        && matches!(self.tabs[0].text.as_str(), TEMPLATE | TEMPLATE_DE)
                        && self.tabs[0].result.is_none();
                    self.select_table(form.name.trim());
                    if remove_sample && self.tabs.len() == 2 {
                        self.tabs.remove(0);
                        self.active = 0;
                    }
                    self.notify(lang.text("Table created", "Tabelle erstellt"));
                    return;
                }
                Some(Err(error)) => {
                    form.error = Some(error);
                    form.job = None;
                }
                None => {
                    workspace::dialog("creating").show(ctx, |ui| {
                        workspace::progress(
                            ui,
                            lang.text("Creating table…", "Tabelle wird erstellt…"),
                        )
                    });
                    self.guide = Some(form);
                    return;
                }
            }
        }
        let modal = workspace::dialog("guide").show(ctx, |ui| form.show(ui, lang, &self.schema));
        if modal.should_close() && form.can_discard(lang) {
            return;
        }
        match modal.inner {
            Some(Action::Draft(sql)) => {
                self.add_named("New table", "Neue Tabelle", &sql);
                self.tabs[self.active].dirty = true;
                self.focus = true;
                return;
            }
            Some(Action::Create(sql)) => {
                let db = self.db.clone();
                form.job = Some(Job::spawn(move || {
                    db.execute(&sql)?;
                    db.schema()
                }));
                ctx.request_repaint();
            }
            None => (),
        }
        self.guide = Some(form);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_names_are_validated_and_quoted() {
        let db = Database::memory();
        db.execute("CREATE TABLE projects(id INT)").unwrap();
        let schema = db.schema().unwrap();
        let mut g = Guide::new(Lang::En, &schema);
        assert_eq!(g.name, "projects_2");
        for invalid in ["", "  ", "a.b", "*", "projects", "line\nbreak"] {
            g.name = invalid.to_owned();
            assert!(g.sql(Lang::De, &schema).is_err());
        }
        g.name = "x\"; DROP TABLE projects; --".to_owned();
        g.columns[1].name = "ID".to_owned();
        assert!(g.sql(Lang::De, &schema).is_err());
        g.columns[1].name = "a\"b".to_owned();
        db.execute(&g.sql(Lang::En, &schema).unwrap()).unwrap();
        assert_eq!(db.schema().unwrap().tables.len(), 2);
    }
}
