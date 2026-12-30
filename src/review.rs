use crate::{
    inspect::{Snapshot, inspect},
    manifest::{Finding, Level, Manifest},
    report::{ReviewSet, evidence},
};
use anyhow::{Context as _, Result};
use pulse_ui::{Latest, Palette, Shell, TextFilter, eframe, egui::*, *};
use rfd::FileDialog;
use std::{path::PathBuf, sync::Arc};

const NAV: &[(&str, &str)] = &[
    ("\u{e9d5}", "Review"),
    ("\u{e8b7}", "Inventory"),
    ("\u{e8ab}", "Compare"),
    ("\u{e9f9}", "Report"),
];
const FORMATS: &[&str] = &[
    "msix",
    "appx",
    "msixbundle",
    "appxbundle",
    "xml",
    "appxmanifest",
    "msixmanifest",
];
const PER_PAGE: usize = 24;

enum Job {
    Open(PathBuf, Option<PathBuf>),
    Baseline(PathBuf),
    Refresh,
    Swap,
    Clear,
    Write(PathBuf),
}

enum Outcome {
    Updated(Arc<ReviewSet>, usize),
    Saved(PathBuf),
}

fn read(path: PathBuf) -> Result<Arc<Snapshot>> {
    inspect(&path)
        .map(Arc::new)
        .with_context(|| format!("Could not inspect {}", path.display()))
}

fn work(job: Job, previous: Option<Arc<ReviewSet>>) -> Result<Outcome> {
    let data = || previous.as_deref().context("Open a current package first");
    let (current, baseline, page) = match job {
        Job::Open(path, older) => {
            let page = if older.is_some() { 2 } else { 0 };
            let baseline = match older {
                Some(old) => Some(read(old)?),
                None => previous.as_ref().and_then(|set| set.baseline.clone()),
            };
            (read(path)?, baseline, page)
        }
        Job::Baseline(path) => (data()?.current.clone(), Some(read(path)?), 2),
        Job::Clear => (data()?.current.clone(), None, 0),
        Job::Swap => (
            data()?.baseline.clone().context("Select a baseline")?,
            Some(data()?.current.clone()),
            2,
        ),
        Job::Refresh => {
            let old = data()?;
            let baseline = old
                .baseline
                .as_ref()
                .map(|s| read(s.path.clone()))
                .transpose()?;
            (read(old.current.path.clone())?, baseline, 0)
        }
        Job::Write(path) => {
            data()?.export(&path)?;
            return Ok(Outcome::Saved(path));
        }
    };
    Ok(Outcome::Updated(
        Arc::new(ReviewSet::new(current, baseline)),
        page,
    ))
}

pub struct Review {
    shell: Shell,
    page: usize,
    data: Option<Arc<ReviewSet>>,
    incoming: Arc<Latest<Result<Outcome>>>,
    busy: Option<&'static str>,
    error: String,
    query: String,
    severity: Option<Level>,
    offset: usize,
    older: bool,
    index: usize,
    asset_query: String,
}

impl Review {
    pub fn new(cc: &eframe::CreationContext<'_>, shell: Shell) -> Self {
        Self {
            shell,
            page: 0,
            data: None,
            incoming: Latest::new(&cc.egui_ctx),
            busy: None,
            error: String::new(),
            query: String::new(),
            severity: None,
            offset: 0,
            older: false,
            index: 0,
            asset_query: String::new(),
        }
    }

    fn start(&mut self, job: Job) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(if matches!(job, Job::Write(_)) {
            "Writing report…"
        } else {
            "Reading package directories and checking manifests…"
        });
        self.error.clear();
        let data = self.data.clone();
        let post = self.incoming.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("review".into())
            .spawn(move || post.post(work(job, data)))
        {
            self.busy = None;
            self.error = e.to_string();
        }
    }

    fn receive(&mut self) {
        if let Some(result) = self.incoming.take() {
            self.busy = None;
            match result {
                Ok(Outcome::Updated(data, page)) => {
                    self.data = Some(data);
                    self.page = page;
                    self.reset_filters();
                    self.older = false;
                    self.index = 0;
                    self.asset_query.clear();
                }
                Ok(Outcome::Saved(path)) => self.shell.notice(format!("Saved {}", path.display())),
                Err(e) => self.error = format!("{e:#}"),
            }
        }
    }

    fn reset_filters(&mut self) {
        self.query.clear();
        self.severity = None;
        self.offset = 0;
    }

    fn choose(&mut self, baseline: bool, folder: bool) {
        let title = if baseline {
            "Choose the older baseline"
        } else {
            "Choose the current package"
        };
        let picker = FileDialog::new().set_title(title);
        let path = if folder {
            picker.pick_folder()
        } else {
            picker
                .add_filter("Windows packages and manifests", FORMATS)
                .pick_file()
        };
        if let Some(path) = path {
            self.start(if baseline {
                Job::Baseline(path)
            } else {
                Job::Open(path, None)
            });
        }
    }

    fn export(&mut self) {
        if let Some(path) = FileDialog::new()
            .add_filter("Text report", &["txt"])
            .set_file_name("release-review.txt")
            .save_file()
        {
            self.start(Job::Write(path));
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        if self.busy.is_some() {
            return;
        }
        let ctrl = |key| ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, key));
        match dropped(ctx).as_slice() {
            [one] => self.start(Job::Open(one.clone(), None)),
            [older, current] => self.start(Job::Open(current.clone(), Some(older.clone()))),
            [] => {
                if self.data.is_some()
                    && ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::O))
                {
                    self.choose(true, false);
                } else if ctrl(Key::O) {
                    self.choose(false, false);
                } else if self.data.is_some() && ctrl(Key::R) {
                    self.start(Job::Refresh);
                } else if self.data.is_some() && ctrl(Key::S) {
                    self.export();
                }
            }
            _ => self.error = "Drop a single current input, or two inputs (baseline first).".into(),
        }
    }

    fn welcome(&mut self, ui: &mut Ui, t: Palette) {
        panel(ui, t, |ui| {
            ui.add_space(8.);
            badge(ui, t, "OFFLINE  /  READ ONLY");
            ui.heading("Review the package you built");
            ui.label("Drop an MSIX, APPX, bundle or manifest here. Drop two together to compare them: baseline first, current second.");
            ui.horizontal_wrapped(|ui| {
                if primary(ui, t, "Choose file…").clicked() {
                    self.choose(false, false);
                }
                if ui.button("Open unpacked folder…").clicked() {
                    self.choose(false, true);
                }
            });
            ui.add_space(8.);
        });
        panel(ui, t, |ui| {
            ui.label(section("What gets checked"));
            ui.label("Package  •  identity, versions, capabilities, target devices and referenced files.");
            ui.label("Bundle  •  declarations, inner package identities and processor coverage.");
            ui.label("Loose XML  •  declarations only. Choose a package folder explicitly to check its files.");
        });
    }

    fn overview(&mut self, ui: &mut Ui, t: Palette, set: &ReviewSet) {
        let current = &set.current;
        panel(ui, t, |ui| {
            summary(ui, t, "CURRENT", current);
            ui.horizontal_wrapped(|ui| {
                if ui.button("View inventory").clicked() {
                    self.page = 1;
                    self.older = false;
                    self.index = 0;
                }
                if ui.button("Open unpacked folder…").clicked() {
                    self.choose(false, true);
                }
                if set.baseline.is_some() && ui.button("See comparison").clicked() {
                    self.page = 2;
                    self.reset_filters();
                }
            });
        });
        self.findings(ui, t, &current.findings, "No issues found by these checks.");
    }

    fn comparison(&mut self, ui: &mut Ui, t: Palette, set: &ReviewSet) {
        if let Some(old) = &set.baseline {
            ui.columns(2, |cols| {
                panel(&mut cols[0], t, |ui| summary(ui, t, "BASELINE", old));
                panel(&mut cols[1], t, |ui| {
                    summary(ui, t, "CURRENT", &set.current)
                });
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Swap inputs").clicked() {
                    self.start(Job::Swap);
                }
                if ui.button("Baseline folder…").clicked() {
                    self.choose(true, true);
                }
                if ui.button("Clear baseline").clicked() {
                    self.start(Job::Clear);
                }
            });
            self.findings(ui, t, &set.changes, "No changes found by these checks.");
        } else {
            panel(ui, t, |ui| {
                summary(ui, t, "CURRENT", &set.current);
                ui.separator();
                ui.label(section("Compare with an older build"));
                ui.label("Check version direction and spot changes to capabilities, app targets, file references and manifest checks.");
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, t, "Choose baseline…").clicked() {
                        self.choose(true, false);
                    }
                    if ui.button("Baseline folder…").clicked() {
                        self.choose(true, true);
                    }
                });
            });
        }
    }

    fn findings(&mut self, ui: &mut Ui, t: Palette, all: &[Finding], empty_text: &str) {
        if all.is_empty() {
            empty(
                ui,
                t,
                "\u{e73e}",
                empty_text,
                "These checks do not replace installation testing or certification.",
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_value(&mut self.severity, None, format!("All  {}", all.len()))
                .changed()
            {
                self.offset = 0;
            }
            for level in [Level::Error, Level::Review, Level::Note] {
                let count = all.iter().filter(|f| f.level == level).count();
                if ui
                    .selectable_value(
                        &mut self.severity,
                        Some(level),
                        format!("{}  {count}", level.label()),
                    )
                    .changed()
                {
                    self.offset = 0;
                }
            }
        });
        let mut filter = TextFilter::new(&self.query);
        let list: Vec<_> = all
            .iter()
            .filter(|f| {
                self.severity.is_none_or(|s| s == f.level)
                    && (filter.matches(&f.location)
                        || filter.matches(&f.problem)
                        || filter.matches(f.action))
            })
            .collect();
        if filter_bar(
            ui,
            t,
            &mut self.query,
            "Find a check, package or action",
            &format!("{} items", list.len()),
        )
        .changed()
        {
            self.offset = 0;
        }
        if list.is_empty() {
            ui.label(small(
                t,
                "No matching items. Change the level or clear the filter.",
            ));
            return;
        }
        self.offset = self.offset.min((list.len() - 1) / PER_PAGE);
        if list.len() > PER_PAGE {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.offset > 0, Button::new("Previous"))
                    .clicked()
                {
                    self.offset -= 1;
                }
                ui.label(format!(
                    "Page {} of {}",
                    self.offset + 1,
                    list.len().div_ceil(PER_PAGE)
                ));
                if ui
                    .add_enabled(
                        (self.offset + 1) * PER_PAGE < list.len(),
                        Button::new("Next"),
                    )
                    .clicked()
                {
                    self.offset += 1;
                }
            });
        }
        for f in list.into_iter().skip(self.offset * PER_PAGE).take(PER_PAGE) {
            panel(ui, t, |ui| {
                let color = match f.level {
                    Level::Error => t.danger,
                    Level::Review => t.warning,
                    Level::Note => t.accent,
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(f.level.label())
                            .color(color)
                            .font(bold(CAPTION)),
                    );
                    truncated(ui, small(t, &f.location), &f.location);
                });
                ui.add(Label::new(RichText::new(&f.problem).font(bold(BODY))).wrap());
                ui.add(Label::new(f.action).wrap());
            });
        }
    }

    fn inventory(&mut self, ui: &mut Ui, t: Palette, set: &ReviewSet) {
        if set.baseline.is_some() {
            ui.horizontal(|ui| {
                let previous = self.older;
                ui.selectable_value(&mut self.older, false, "Current");
                ui.selectable_value(&mut self.older, true, "Baseline");
                if self.older != previous {
                    self.index = 0;
                    self.asset_query.clear();
                }
            });
        }
        let source = if self.older {
            set.baseline.as_ref().unwrap_or(&set.current)
        } else {
            &set.current
        };
        let manifests: Vec<_> = source.manifests().collect();
        self.index = self.index.min(manifests.len() - 1);
        if manifests.len() > 1 {
            ComboBox::from_id_salt("member")
                .width(ui.available_width())
                .truncate()
                .selected_text(&manifests[self.index].location)
                .show_ui(ui, |ui| {
                    for (i, m) in manifests.iter().enumerate() {
                        if ui
                            .selectable_value(
                                &mut self.index,
                                i,
                                format!("{}   /   {}", m.target(), m.location),
                            )
                            .clicked()
                        {
                            self.asset_query.clear();
                        }
                    }
                });
        }
        let m = manifests[self.index];
        panel(ui, t, |ui| {
            truncated(ui, section(&m.location), &m.location);
            for (key, value) in [
                ("Name", &m.id.name),
                ("Publisher", &m.id.publisher),
                ("Version", &m.id.version),
                ("Architecture", &m.id.architecture),
                ("Resource ID", &m.id.resource_id),
                ("Display name", &m.display_name),
            ] {
                if !value.is_empty() {
                    property(ui, t, key, value);
                }
            }
            for app in &m.applications {
                property(ui, t, "Application", app);
            }
            for target in &m.targets {
                property(ui, t, "Device family", target);
            }
        });
        if m.bundle {
            ui.label(section(format!(
                "Declared packages   /   {} inspected of {}",
                source.children.len(),
                m.members.len()
            )));
            table_header(ui, t, ["Member", "Target", "Version"]);
            ScrollArea::vertical()
                .id_salt("members")
                .max_height(360.)
                .show_rows(ui, ROW, m.members.len(), |ui, range| {
                    for i in range {
                        let p = &m.members[i];
                        let inner = manifests.iter().position(|m| {
                            m.location
                                .replace('\\', "/")
                                .eq_ignore_ascii_case(&p.file.replace('\\', "/"))
                        });
                        let target = format!("{}  ·  {}", p.architecture, p.kind);
                        let hint = if inner.is_some() {
                            "Open inner manifest"
                        } else {
                            "Not inspected"
                        };
                        if row(
                            ui,
                            t,
                            &[
                                (&p.file, 0.5, Align::Min),
                                (&target, 0.28, Align::Min),
                                (&p.version, 0.22, Align::Min),
                            ],
                            false,
                            false,
                        )
                        .on_hover_text(format!("{}  /  {hint}", p.file))
                        .clicked()
                            && let Some(index) = inner
                        {
                            self.index = index;
                            self.asset_query.clear();
                        }
                    }
                });
        } else {
            self.contents(ui, t, m);
        }
    }

    fn contents(&mut self, ui: &mut Ui, t: Palette, m: &Manifest) {
        panel(ui, t, |ui| {
            ui.label(section("Capabilities & device scopes"));
            if m.capabilities.is_empty() {
                ui.label(small(t, "No capabilities declared."));
            }
            let caps: Vec<_> = m.capabilities.iter().collect();
            ScrollArea::vertical()
                .id_salt("caps")
                .max_height(180.)
                .show_rows(ui, 22., caps.len(), |ui, range| {
                    for i in range {
                        truncated(ui, RichText::new(caps[i]), caps[i]);
                    }
                });
        });
        ui.label(section("Referenced files"));
        if m.references.is_empty() {
            ui.label(small(t, "No supported file references."));
            return;
        }
        let mut filter = TextFilter::new(&self.asset_query);
        let refs: Vec<_> = m
            .references
            .iter()
            .filter(|r| {
                filter.matches(&r.path)
                    || filter.matches(&r.field)
                    || filter.matches(r.evidence.label())
            })
            .collect();
        filter_bar(
            ui,
            t,
            &mut self.asset_query,
            "Find a path, attribute or status",
            &format!("{} files", refs.len()),
        );
        table_header(ui, t, ["Declared path", "Field", "Evidence"]);
        ScrollArea::vertical()
            .id_salt("references")
            .max_height(360.)
            .show_rows(ui, ROW, refs.len(), |ui, range| {
                for i in range {
                    let r = refs[i];
                    let detail = format!("{}\n{}\n{}", r.field, r.path, evidence(&r.evidence));
                    if row(
                        ui,
                        t,
                        &[
                            (&r.path, 0.5, Align::Min),
                            (&r.field, 0.28, Align::Min),
                            (r.evidence.label(), 0.22, Align::Min),
                        ],
                        false,
                        false,
                    )
                    .on_hover_text(format!("{detail}\nClick to copy evidence."))
                    .clicked()
                    {
                        ui.ctx().copy_text(detail);
                        self.shell.notice("File evidence copied.");
                    }
                }
            });
    }

    fn report(&mut self, ui: &mut Ui, t: Palette, set: &ReviewSet) {
        panel(ui, t, |ui| {
            ui.label(section("Share the evidence"));
            ui.label("The UTF-8 report includes source names, package identities, checks, actions and all inventories, plus changes when a baseline is loaded. Filters do not affect the report.");
            ui.horizontal_wrapped(|ui| {
                if primary(ui, t, "Export text…").clicked() {
                    self.export();
                }
                if ui.button("Copy full report").clicked() {
                    ui.ctx().copy_text(set.report.clone());
                    self.shell.notice("Copied the full report.");
                }
                badge(ui, t, &bytes(set.report.len() as u64));
            });
        });
        ui.label(section("Preview"));
        let preview = &set.report[..set.report.floor_char_boundary(12_000)];
        ui.add(
            Label::new(RichText::new(preview).monospace())
                .wrap()
                .selectable(true),
        );
        if preview.len() < set.report.len() {
            ui.label(small(t, "Preview shortened. Export includes all rows."));
        }
    }
}

fn table_header(ui: &mut Ui, t: Palette, columns: [&str; 3]) {
    row(
        ui,
        t,
        &[
            (columns[0], 0.5, Align::Min),
            (columns[1], 0.28, Align::Min),
            (columns[2], 0.22, Align::Min),
        ],
        true,
        false,
    );
}

fn truncated(ui: &mut Ui, label: RichText, full: &str) {
    ui.add(Label::new(label).truncate()).on_hover_text(full);
}

fn summary(ui: &mut Ui, t: Palette, label: &str, s: &Snapshot) {
    let id = &s.root.id;
    ui.horizontal_wrapped(|ui| {
        badge(ui, t, label);
        ui.label(small(t, s.scope));
        if let Some(size) = s.bytes {
            ui.label(small(t, bytes(size)));
        }
    });
    truncated(ui, section(&id.name), &id.name);
    truncated(ui, small(t, s.name()), &s.path.display().to_string());
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(&id.version)
                .font(bold(SECTION))
                .color(t.accent),
        );
        for arch in s.architectures() {
            badge(ui, t, arch);
        }
    });
    truncated(ui, RichText::new(&id.publisher), &id.publisher);
    if s.root.bundle {
        ui.label(small(
            t,
            format!(
                "{} of {} inner packages inspected",
                s.children.len(),
                s.root.members.len()
            ),
        ));
    }
    ui.label(small(
        t,
        format!(
            "{} errors   /   {} for review   /   {} notes",
            s.count(Level::Error),
            s.count(Level::Review),
            s.count(Level::Note)
        ),
    ));
}

impl eframe::App for Review {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.receive();
        self.shortcuts(ctx);
        let previous = self.page;
        self.shell.nav(
            ctx,
            &mut self.page,
            NAV,
            "Ctrl+O   Open\nCtrl+R   Recheck\nCtrl+S   Export",
        );
        if previous != self.page {
            self.reset_filters();
        }
        let t = self.shell.t;
        body(t).show(ctx, |ui| {
            header(ui, NAV[self.page].1, |ui| {
                ui.add_enabled_ui(self.busy.is_none(), |ui| {
                    if primary(ui, t, "Open current…").on_hover_text("Ctrl+O").clicked() { self.choose(false, false); }
                    if self.data.is_some() {
                        if ui.button("Baseline…").on_hover_text("Ctrl+Shift+O").clicked() { self.choose(true, false); }
                        if glyph_button(ui, "\u{e72c}", "Recheck both inputs  (Ctrl+R)").clicked() { self.start(Job::Refresh); }
                        if glyph_button(ui, "\u{e74e}", "Export text report  (Ctrl+S)").clicked() { self.export(); }
                    }
                });
            });
            if let Some(progress) = self.busy {
                ui.horizontal(|ui| { ui.spinner(); ui.label(progress); });
            }
            ScrollArea::vertical().id_salt(("page", self.page)).auto_shrink([false, false]).show(ui, |ui| {
                if !self.error.is_empty() {
                    panel(ui, t, |ui| {
                        ui.colored_label(t.danger, &self.error);
                        if self.data.is_some() { ui.label("The last successful review is still shown."); }
                        if ui.button("Dismiss").clicked() { self.error.clear(); }
                    });
                }
                ui.add_enabled_ui(self.busy.is_none(), |ui| {
                    if let Some(set) = self.data.clone() {
                        match self.page {
                            1 => self.inventory(ui, t, &set),
                            2 => self.comparison(ui, t, &set),
                            3 => self.report(ui, t, &set),
                            _ => self.overview(ui, t, &set),
                        }
                    } else { self.welcome(ui, t); }
                });
                ui.label(small(t, "Local checks only. No installs, signing, signature verification or certification guarantees."));
            });
        });
        self.shell.finish(ctx);
    }
}
