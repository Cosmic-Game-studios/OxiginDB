use super::*;

const MIB: usize = 1024 * 1024;
const DEFAULT_CACHE: usize = 16 * MIB;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Storage {
    #[default]
    Paged,
    Classic,
}

impl Storage {
    pub(super) fn create(self, path: &Path) -> Result<Database, String> {
        match self {
            Self::Paged => Database::create_paged(path, DEFAULT_CACHE),
            Self::Classic => Database::create(path),
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Paged => "Paged",
            Self::Classic => "Classic v1",
        }
    }

    pub(super) fn description(self, lang: Lang, cache_bytes: Option<usize>) -> String {
        match self {
            Self::Paged => {
                let bytes = cache_bytes.unwrap_or(DEFAULT_CACHE);
                let size = if bytes.is_multiple_of(MIB) {
                    format!("{} MiB", bytes / MIB)
                } else {
                    format!("{bytes} B")
                };
                match lang {
                    Lang::En => format!("Reads pages from disk as needed to reduce memory use. The page cache is set to {size}."),
                    Lang::De => format!("Lädt Seiten bei Bedarf vom Datenträger und spart so Arbeitsspeicher. Der Seitencache ist auf {size} eingestellt."),
                }
            }
            Self::Classic => lang.text(
                "Loads all rows into memory when you open the file. Uses the original OxiginDB file format.",
                "Lädt beim Öffnen alle Zeilen in den Arbeitsspeicher. Verwendet das ursprüngliche OxiginDB-Dateiformat.",
            ).to_owned(),
        }
    }

    fn option(self, ui: &mut Ui, current: &mut Self, lang: Lang) {
        let detail = self.description(lang, None);
        let width = ui.available_width();
        let body = ui.painter().layout(detail, font(14.), MUTED, width - 63.);
        let (r, action) = ui.allocate_exact_size(vec2(width, body.size().y + 53.), Sense::click());
        let action = action.on_hover_cursor(CursorIcon::PointingHand);
        if action.clicked() {
            *current = self;
        }
        let selected = *current == self;
        action.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, true, selected, self.name())
        });
        let active = action.hovered() || action.has_focus();
        let edge = if selected {
            ACC
        } else if active {
            BLUE
        } else {
            BORDER
        };
        let fill = if selected {
            TINT
        } else if active {
            SOFT
        } else {
            PANEL
        };
        ui.painter().rect(
            r,
            8.,
            fill,
            Stroke::new(if action.has_focus() { 2_f32 } else { 1_f32 }, edge),
            StrokeKind::Inside,
        );
        let center = r.min + vec2(23., 23.);
        ui.painter().circle_stroke(
            center,
            8.,
            Stroke::new(1.5_f32, if selected { ACC } else { DIM }),
        );
        if selected {
            ui.painter().circle_filled(center, 4.5, ACC);
        }
        let x = r.left() + 43.;
        label(ui, x, center.y, self.name(), bold(16.), FG);
        if self == Self::Paged {
            end(
                ui,
                r.right() - 17.,
                center.y,
                lang.text("Recommended", "Empfohlen"),
                bold(13.),
                ACC,
            );
        }
        ui.painter().galley(pos2(x, r.top() + 39.), body, MUTED);
    }
}

impl Studio {
    pub(super) fn storage(&self) -> Option<Storage> {
        self.path.as_ref().map(|_| {
            if self.db.is_paged() {
                Storage::Paged
            } else {
                Storage::Classic
            }
        })
    }

    pub(super) fn storage_modal(&mut self, ctx: &Context) {
        let Some(mut choice) = self.new_storage.take() else {
            return;
        };
        let lang = self.lang;
        let modal = workspace::dialog("new-database").show(ctx, |ui| picker(ui, &mut choice, lang));
        if modal.should_close() {
            return;
        }
        let switched = match modal.inner {
            Next::File => self.pick_database(Some(choice)),
            Next::Open => self.pick_database(None),
            Next::Migrate => {
                self.open_migration();
                true
            }
            Next::None => false,
        };
        if !switched {
            self.new_storage = Some(choice);
        }
    }
}

enum Next {
    None,
    File,
    Open,
    Migrate,
}

fn picker(ui: &mut Ui, choice: &mut Storage, lang: Lang) -> Next {
    ui.set_width(510.);
    ui.horizontal(|ui| {
        let (_, r) = ui.allocate_space(vec2(24., 30.));
        icon(ui, r.center().x, r.center().y, Icon::Database, ACC);
        let title = lang.text("New database", "Neue Datenbank");
        ui.label(RichText::new(title).font(bold(22.)));
    });
    ui.colored_label(
        MUTED,
        lang.text(
            "Choose a format, then a name and location for your .oxdb file.",
            "Wähle zuerst das Format, dann Namen und Speicherort der .oxdb-Datei.",
        ),
    );
    ui.add_space(10.);
    Storage::Paged.option(ui, choice, lang);
    ui.add_space(3.);
    Storage::Classic.option(ui, choice, lang);
    ui.add_space(6.);
    ui.colored_label(MUTED, lang.text(
        "Queries and results use additional memory. Use LIMIT to restrict the number of rows returned.",
        "Abfragen und Ergebnisse brauchen zusätzlichen Arbeitsspeicher. Mit LIMIT begrenzt du die Anzahl der Ergebniszeilen.",
    ));
    ui.add_space(10.);
    ui.separator();
    ui.add_space(6.);
    let mut next = Next::None;
    ui.horizontal(|ui| {
        if ui.button(lang.text("Open…", "Öffnen…")).clicked() {
            next = Next::Open
        }
        if ui.button(lang.text("Migrate…", "Migrieren…")).clicked() {
            next = Next::Migrate
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if workspace::primary(ui, true, lang.text("Choose file…", "Datei wählen…")) {
                next = Next::File;
            }
            if ui.button(lang.text("Cancel", "Abbrechen")).clicked() {
                ui.close();
            }
        });
    });
    next
}
