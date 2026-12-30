use crate::{
    inspect::Snapshot,
    manifest::{Evidence, Finding, Level, Manifest, version},
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::OpenOptions,
    io::Write as _,
    path::Path,
    sync::Arc,
};

pub struct ReviewSet {
    pub current: Arc<Snapshot>,
    pub baseline: Option<Arc<Snapshot>>,
    pub changes: Vec<Finding>,
    pub report: String,
}

impl ReviewSet {
    pub fn new(current: Arc<Snapshot>, baseline: Option<Arc<Snapshot>>) -> Self {
        let changes = baseline
            .as_ref()
            .map_or_else(Vec::new, |old| differences(old, &current));
        let mut report = String::from(
            "RELEASE  /  Offline package review\n\
             Manifest and file-name evidence only. No signature, binary, schema or certification verification.\n\
             Qualified and resource-pack matches are candidates, not proof of resource selection at runtime.\n\n",
        );
        summary(&mut report, "CURRENT", &current);
        if let Some(old) = &baseline {
            summary(&mut report, "BASELINE", old);
            details(&mut report, "CHANGES  /  baseline to current", &changes);
        }
        details(&mut report, "CURRENT CHECKS", &current.findings);
        inventory(&mut report, "CURRENT INVENTORY", &current);
        if let Some(old) = &baseline {
            details(&mut report, "BASELINE CHECKS", &old.findings);
            inventory(&mut report, "BASELINE INVENTORY", old);
        }
        Self {
            current,
            baseline,
            changes,
            report,
        }
    }

    pub fn export(&self, path: &Path) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .context("Choose a new report name; existing files are never replaced")?;
        file.write_all(self.report.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

fn change(
    level: Level,
    subject: impl Into<String>,
    problem: impl Into<String>,
    action: &'static str,
) -> Finding {
    Finding {
        level,
        location: subject.into(),
        problem: problem.into(),
        action,
    }
}

fn compare_version(out: &mut Vec<Finding>, label: &str, old: &str, new: &str) {
    let problem = format!("Version {old} → {new}");
    out.push(match (version(old), version(new)) {
        (Some(a), Some(b)) if a < b => change(
            Level::Note,
            label,
            problem,
            "Version increased. Confirm this is the intended release number.",
        ),
        (Some(a), Some(b)) if a == b => change(
            Level::Review,
            label,
            problem,
            "Version unchanged. Increment it if distributing an update.",
        ),
        (Some(_), Some(_)) => change(
            Level::Error,
            label,
            problem,
            "Version decreased. Correct the build number before distributing an update.",
        ),
        _ => change(
            Level::Error,
            label,
            problem,
            "Cannot order invalid versions. Fix Identity.Version and compare again.",
        ),
    });
}

fn compare_set(
    out: &mut Vec<Finding>,
    subject: &'static str,
    old: BTreeSet<String>,
    new: BTreeSet<String>,
    added: (Level, &'static str),
    removed: (Level, &'static str),
) {
    for key in new.difference(&old) {
        out.push(change(added.0, subject, format!("Added: {key}"), added.1));
    }
    for key in old.difference(&new) {
        out.push(change(
            removed.0,
            subject,
            format!("Removed: {key}"),
            removed.1,
        ));
    }
}

fn values(s: &Snapshot, items: fn(&Manifest) -> Vec<String>) -> BTreeSet<String> {
    s.manifests()
        .filter(|m| !m.bundle)
        .flat_map(|m| {
            let target = m.target();
            items(m)
                .into_iter()
                .map(move |item| format!("{target}  /  {item}"))
        })
        .collect()
}

fn member_versions(s: &Snapshot) -> BTreeMap<String, &str> {
    s.root
        .members
        .iter()
        .map(|m| {
            let mut key = format!("{} / {}", m.kind, m.architecture);
            if !m.resource_id.is_empty() {
                key.push_str(&format!(" / {}", m.resource_id));
            }
            (key, m.version.as_str())
        })
        .collect()
}

fn file_evidence(s: &Snapshot) -> BTreeMap<String, &Evidence> {
    s.manifests()
        .flat_map(|m| {
            let target = m.target();
            m.references
                .iter()
                .map(move |r| (format!("{target}  /  {}: {}", r.field, r.path), &r.evidence))
        })
        .collect()
}

pub fn differences(old: &Snapshot, new: &Snapshot) -> Vec<Finding> {
    let mut out = Vec::new();
    let (a, b) = (&old.root.id, &new.root.id);
    for (field, before, after) in [
        ("Name", &a.name, &b.name),
        ("Publisher", &a.publisher, &b.publisher),
        ("ResourceId", &a.resource_id, &b.resource_id),
    ] {
        if before != after {
            out.push(change(
                Level::Review,
                "Identity",
                format!("{field}: {before:?} → {after:?}"),
                "Identity changed. Verify that this is the intended app and update path.",
            ));
        }
    }
    compare_version(&mut out, "Identity", &a.version, &b.version);
    if old.root.bundle != new.root.bundle {
        out.push(change(
            Level::Review,
            "Scope",
            "Comparing a bundle with a single package",
            "Check component coverage before interpreting additions or removals.",
        ));
    }
    if old.children.len() < old.root.members.len() || new.children.len() < new.root.members.len() {
        out.push(change(Level::Review, "Scope", "Not all bundle members were inspected", "Only observed inner capabilities and files are compared. Resolve missing packages and compare again."));
    }
    let previous = member_versions(old);
    let current = member_versions(new);
    if old.root.bundle && new.root.bundle {
        let resources = |members: &BTreeMap<String, &str>| {
            members
                .keys()
                .filter(|key| key.starts_with("resource /"))
                .cloned()
                .collect()
        };
        compare_set(
            &mut out,
            "Resource package",
            resources(&previous),
            resources(&current),
            (
                Level::Note,
                "Verify the newly supplied resources on matching devices.",
            ),
            (
                Level::Review,
                "Check that the removed resources are no longer required.",
            ),
        );
    }
    for (key, value) in current {
        if let Some(before) = previous.get(&key)
            && value != *before
        {
            compare_version(&mut out, &format!("Declared {key}"), before, value);
        }
    }
    let archs = |s: &Snapshot| s.architectures().into_iter().map(str::to_owned).collect();
    compare_set(
        &mut out,
        "Application architecture",
        archs(old),
        archs(new),
        (
            Level::Note,
            "Test this build on the newly targeted processor.",
        ),
        (
            Level::Review,
            "Check whether dropping this processor is intentional.",
        ),
    );
    let caps = |m: &Manifest| m.capabilities.iter().cloned().collect();
    compare_set(
        &mut out,
        "Capability",
        values(old, caps),
        values(new, caps),
        (
            Level::Review,
            "Confirm least privilege and update disclosures for new access.",
        ),
        (
            Level::Review,
            "Test features that previously depended on this capability.",
        ),
    );
    let old_files = file_evidence(old);
    let new_files = file_evidence(new);
    for (key, after) in &new_files {
        if let Some(before) = old_files.get(key)
            && matches!(before, Evidence::Missing)
            && matches!(
                after,
                Evidence::Exact | Evidence::Variant(_) | Evidence::Resource(_)
            )
        {
            out.push(change(
                Level::Note,
                "File evidence",
                format!("Previously missing, now {}: {key}", after.label()),
                "Verify this file in the current build on the target device.",
            ));
        }
    }
    compare_set(
        &mut out,
        "File reference",
        old_files.into_keys().collect(),
        new_files.into_keys().collect(),
        (
            Level::Note,
            "Check the new reference in the current inventory.",
        ),
        (
            Level::Note,
            "Check that the old asset or executable is no longer required.",
        ),
    );
    for (label, items) in [
        (
            "Device family",
            (|m: &Manifest| m.targets.clone()) as fn(&Manifest) -> Vec<String>,
        ),
        ("Application ID", |m: &Manifest| m.applications.clone()),
    ] {
        compare_set(
            &mut out,
            label,
            values(old, items),
            values(new, items),
            (Level::Note, "Confirm the new target or application entry."),
            (
                Level::Review,
                "Verify compatibility with existing installations.",
            ),
        );
    }
    let previous: BTreeSet<_> = old.findings.iter().map(|f| &f.problem).collect();
    for f in new
        .findings
        .iter()
        .filter(|f| f.level != Level::Note && !previous.contains(&f.problem))
    {
        out.push(change(
            f.level,
            format!("New check  /  {}", f.location),
            &f.problem,
            f.action,
        ));
    }
    out.sort_by_key(|f| f.level);
    out
}

fn summary(text: &mut String, title: &str, s: &Snapshot) {
    let id = &s.root.id;
    let _ = writeln!(text, "{title}  /  {}  /  {}", s.name(), s.scope);
    let _ = writeln!(text, "{}  {}  |  {}", id.name, id.version, id.publisher);
    let _ = writeln!(
        text,
        "Declared application architectures: {}",
        s.architectures().into_iter().collect::<Vec<_>>().join(", ")
    );
    if let Some(bytes) = s.bytes {
        let _ = writeln!(text, "Input size: {bytes} bytes");
    }
    if s.root.bundle {
        let _ = writeln!(
            text,
            "Inspected packages: {} of {}",
            s.children.len(),
            s.root.members.len()
        );
    }
    let _ = writeln!(
        text,
        "{} errors; {} for review; {} notes\n",
        s.count(Level::Error),
        s.count(Level::Review),
        s.count(Level::Note)
    );
}

fn details(text: &mut String, title: &str, items: &[Finding]) {
    let _ = writeln!(text, "{title}");
    if items.is_empty() {
        text.push_str("No findings from these checks.\n");
    }
    for f in items {
        let _ = writeln!(
            text,
            "[{}] {}: {}\n  Next: {}",
            f.level.label(),
            f.location,
            f.problem,
            f.action
        );
    }
    text.push('\n');
}

pub fn evidence(e: &Evidence) -> &str {
    match e {
        Evidence::Variant(path) | Evidence::Resource(path) => path,
        Evidence::Exact => "Exact package-relative match, ignoring case and separators.",
        Evidence::Missing => "No matching file name in the inspected input.",
        Evidence::Invalid => "Not a valid package-relative path.",
        Evidence::Linked => {
            "Indirect, external or runtime-provided reference; no lookup performed."
        }
        Evidence::Unchecked => "Open a complete package or its unpacked folder to check this file.",
    }
}

fn inventory(text: &mut String, title: &str, s: &Snapshot) {
    let _ = writeln!(text, "{title}");
    for m in s.manifests() {
        let _ = writeln!(
            text,
            "\n{}  /  {}  /  {}",
            m.location,
            m.target(),
            m.id.version
        );
        let _ = writeln!(
            text,
            "  Name: {}\n  Publisher: {}",
            m.id.name, m.id.publisher
        );
        if !m.display_name.is_empty() {
            let _ = writeln!(text, "  Display name: {}", m.display_name);
        }
        for p in &m.members {
            let _ = writeln!(
                text,
                "  Member: {} | {} | {} | {} | {}",
                p.file, p.kind, p.architecture, p.version, p.resource_id
            );
        }
        for app in &m.applications {
            let _ = writeln!(text, "  Application: {app}");
        }
        for family in &m.targets {
            let _ = writeln!(text, "  Target: {family}");
        }
        for cap in &m.capabilities {
            let _ = writeln!(text, "  Capability: {cap}");
        }
        for r in &m.references {
            let _ = writeln!(
                text,
                "  [{}] {}: {}  |  {}",
                r.evidence.label(),
                r.field,
                r.path,
                evidence(&r.evidence)
            );
        }
    }
    text.push('\n');
}
