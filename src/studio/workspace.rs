use super::*;

/// Keep blocking database and source I/O off egui's event thread.
pub(super) struct Job<T>(mpsc::Receiver<Result<T, String>>);

impl<T: Send + 'static> Job<T> {
    pub fn spawn(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Self {
        let (send, recv) = mpsc::channel();
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = send.send(work());
        });
        Self(recv)
    }

    pub fn poll(&self, ctx: &Context, lang: Lang) -> Option<Result<T, String>> {
        match self.0.try_recv() {
            Ok(done)=>Some(done),
            Err(mpsc::TryRecvError::Empty)=>{
                ctx.request_repaint_after(Duration::from_millis(32));
                None
            }
            Err(mpsc::TryRecvError::Disconnected)=> Some(Err(lang.text(
                "The operation stopped unexpectedly. Check the destination before trying again.",
                "Der Vorgang wurde unterbrochen. Prüfe vor dem nächsten Versuch das Ziel.",
            ).to_owned())),
        }
    }
}

pub(super) struct Opened {
    db: Database,
    schema: Schema,
    path: PathBuf,
    created: bool,
}

impl Opened {
    fn load(path: PathBuf, create: Option<Storage>) -> Result<Self, String> {
        let db = match create {
            Some(format) => format.create(&path)?,
            None => Database::open_existing(&path)?,
        };
        Ok(Self {
            schema: db.schema()?,
            db,
            path,
            created: create.is_some(),
        })
    }
}

impl Studio {
    pub(super) fn busy(&self) -> bool {
        self.opening.is_some()
            || self.guide.as_ref().is_some_and(|g| g.busy())
            || self.migration.as_ref().is_some_and(|m| m.busy())
    }
    pub(super) fn begin_open(&mut self, path: PathBuf, create: Option<Storage>) -> bool {
        if self.pending.is_some() || self.busy() || !self.resolve_all() {
            return false;
        }
        self.opening = Some(Job::spawn(move || Opened::load(path, create)));
        true
    }
    #[cfg(test)]
    pub(super) fn switch_to(
        &mut self,
        path: PathBuf,
        create: Option<Storage>,
    ) -> Result<(), String> {
        self.install(Opened::load(path, create)?);
        Ok(())
    }
    fn install(&mut self, opened: Opened) {
        // Only replace the workspace after the new file and schema are ready.
        self.schema = opened.schema;
        self.db = Arc::new(opened.db);
        self.sample = !opened.created && opened.path == sample_path();
        self.path = Some(opened.path);
        self.notice = None;
        self.start_tabs();
        if opened.created {
            self.notify(
                self.lang
                    .text("Empty database created", "Leere Datenbank erstellt"),
            );
        }
    }

    pub(super) fn opening_modal(&mut self, ctx: &Context) {
        let Some(job) = self.opening.as_ref() else {
            return;
        };
        if let Some(result) = job.poll(ctx, self.lang) {
            self.opening = None;
            match result {
                Ok(opened) => self.install(opened),
                Err(error) => show_err(&error),
            }
            ctx.request_repaint();
            return;
        }
        dialog("opening").show(ctx, |ui| {
            progress(
                ui,
                self.lang
                    .text("Opening database…", "Datenbank wird geöffnet…"),
            );
        });
    }
}

pub fn dialog(key: &str) -> Modal {
    let id = Id::new(key);
    Modal::new(id)
        .area(Modal::default_area(id).fade_in(false))
        .backdrop_color(Color32::from_black_alpha(148))
        .frame(
            Frame::new()
                .fill(TOP)
                .inner_margin(22)
                .corner_radius(12.)
                .stroke(Stroke::new(1_f32, BORDER)),
        )
}
pub fn title(ui: &mut Ui, shape: Icon, text: &str) {
    ui.horizontal(|ui| {
        let (_, r) = ui.allocate_space(vec2(24., 30.));
        icon(ui, r.center().x, r.center().y, shape, ACC);
        ui.label(RichText::new(text).font(bold(21.)));
    });
}
pub fn primary(ui: &mut Ui, enabled: bool, text: &str) -> bool {
    let color = if enabled { DARK } else { MUTED };
    let button = Button::new(RichText::new(text).color(color).font(bold(14.)))
        .fill(if enabled { ACC } else { LINE })
        .min_size(vec2(0., 32.));
    ui.add_enabled(enabled, button).clicked()
}
pub fn progress(ui: &mut Ui, message: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(message);
    });
}
pub fn error(ui: &mut Ui, message: &str) {
    ScrollArea::vertical()
        .id_salt("failure")
        .max_height(45.)
        .show(ui, |ui| {
            ui.colored_label(RED, message);
        });
}
