use anyhow::{Context, Result, bail, ensure};
use rusty_release_engine::{
    inspect::{Snapshot, inspect},
    manifest::{Finding, Level, Manifest, path_key},
    report::{ReviewSet, evidence},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
    System::WindowsProgramming::DRIVE_REMOTE,
};

const PAGE: usize = 24;

#[derive(Default)]
pub struct Engine {
    review: Option<ReviewSet>,
}

#[derive(serde::Deserialize)]
struct Input {
    path: PathBuf,
    #[serde(default)]
    folder: bool,
    older: Option<PathBuf>,
    #[serde(default, rename = "olderFolder")]
    older_folder: bool,
}

fn check_path(path: &Path) -> Result<()> {
    ensure!(
        crate::store::local(path)
            && path.file_name().is_some()
            && !path.components().any(|c| c == Component::ParentDir),
        "Choose a local file or a package staging folder"
    );
    let root = [u16::from(path.as_os_str().as_encoded_bytes()[0]), 58, 92, 0];
    ensure!(
        unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_REMOTE,
        "Choose an input on a local drive"
    );
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        ensure!(
            part.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Choose an original local file or folder, not a link or junction"
        );
    }
    Ok(())
}

fn staging_manifest(root: &Path) -> Result<()> {
    let regular = |path: &Path| -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                Ok(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    };
    let metadata = root.join("AppxMetadata");
    ensure!(
        regular(&root.join("AppxManifest.xml"))?
            || metadata.symlink_metadata().is_ok_and(
                |m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            ) && regular(&metadata.join("AppxBundleManifest.xml"))?,
        "Choose the staging folder containing AppxManifest.xml or AppxMetadata\\AppxBundleManifest.xml"
    );
    Ok(())
}

fn input_kind(path: &Path) -> Result<bool> {
    check_path(path)?;
    let meta = path.symlink_metadata()?;
    if meta.is_dir() {
        staging_manifest(path)?;
    } else {
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        ensure!(
            meta.is_file()
                && matches!(
                    ext.as_str(),
                    "msix"
                        | "appx"
                        | "msixbundle"
                        | "appxbundle"
                        | "xml"
                        | "appxmanifest"
                        | "msixmanifest"
                ),
            "Choose an MSIX, APPX, bundle or manifest"
        );
        if matches!(ext.as_str(), "xml" | "appxmanifest" | "msixmanifest") {
            ensure!(meta.len() <= 2 << 20, "Choose a manifest up to 2 MiB");
        }
    }
    Ok(meta.is_dir())
}

fn read(path: &Path, folder: bool) -> Result<Arc<Snapshot>> {
    ensure!(
        input_kind(path)? == folder,
        "Input type changed. Review folders explicitly before opening them."
    );
    inspect(path)
        .map(Arc::new)
        .with_context(|| format!("Could not review {}", path.display()))
}

fn summary(snapshot: &Snapshot) -> Value {
    let id = &snapshot.root.id;
    let manifests: Vec<_> = snapshot
        .manifests()
        .map(|m| format!("{}  ·  {}", m.target(), m.location))
        .collect();
    json!({
        "file":snapshot.name(), "path":snapshot.path, "bytes":snapshot.bytes, "scope":snapshot.scope,
        "name":id.name, "publisher":id.publisher, "version":id.version,
        "architectures":snapshot.architectures(), "errors":snapshot.count(Level::Error),
        "reviews":snapshot.count(Level::Review), "notes":snapshot.count(Level::Note),
        "bundle":snapshot.root.bundle, "inspected":snapshot.children.len(),
        "declared":snapshot.root.members.len(), "manifests":manifests
    })
}

fn findings(rows: &[Finding], source: Option<&Snapshot>, request: &Value) -> Value {
    let query = request["query"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let level = request["level"].as_str().unwrap_or_default();
    let matches: Vec<_> = rows
        .iter()
        .filter(|f| {
            (level.is_empty() || f.level.label() == level)
                && (query.is_empty()
                    || [&f.location, &f.problem, f.action]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query)))
        })
        .collect();
    let page = (request["page"].as_u64().unwrap_or_default() as usize)
        .min(matches.len().saturating_sub(1) / PAGE);
    let items: Vec<_> = matches
        .iter()
        .skip(page * PAGE)
        .take(PAGE)
        .map(|f| {
            let index = source.and_then(|s| s.manifests().position(|m| m.location == f.location));
            json!({
                "level":f.level.label(), "location":f.location, "problem":f.problem,
                "action":f.action, "manifest":index
            })
        })
        .collect();
    let count = |level| rows.iter().filter(|item| item.level == level).count();
    json!({"items":items, "count":matches.len(), "page":page, "pages":matches.len().div_ceil(PAGE),
        "errors":count(Level::Error),"reviews":count(Level::Review),"notes":count(Level::Note)})
}

fn inventory(source: &Snapshot, m: &Manifest) -> Value {
    let children: BTreeMap<_, _> = source
        .manifests()
        .enumerate()
        .skip(1)
        .filter_map(|(index, member)| path_key(&member.location).map(|key| (key, index)))
        .collect();
    let members: Vec<_> = m
        .members
        .iter()
        .map(|p| {
            let index = path_key(&p.file).and_then(|key| children.get(&key).copied());
            json!({
                "file":p.file, "kind":p.kind, "architecture":p.architecture, "version":p.version,
                "resource":p.resource_id, "index":index,"size":p.size,"offset":p.offset
            })
        })
        .collect();
    let references: Vec<_> = m.references.iter().map(|r| json!({
        "path":r.path, "field":r.field, "status":r.evidence.label(), "evidence":evidence(&r.evidence)
    })).collect();
    json!({
        "location":m.location, "name":m.id.name, "publisher":m.id.publisher, "version":m.id.version,
        "target":m.target(), "display":m.display_name, "applications":m.applications,
        "architecture":m.id.architecture, "resource":m.id.resource_id,
        "devices":m.targets, "capabilities":m.capabilities, "bundle":m.bundle,
        "members":members, "references":references
    })
}

impl Engine {
    fn current(&self) -> Result<&ReviewSet> {
        self.review.as_ref().context("Open a current package first")
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().unwrap_or_default();
        let baseline = || {
            self.current()?
                .baseline
                .as_ref()
                .context("Choose a baseline first")
        };
        let (current, older) = match op {
            "selection" => {
                let paths: Vec<PathBuf> = serde_json::from_value(request["paths"].clone())?;
                ensure!(
                    (1..=2).contains(&paths.len()),
                    "Choose one current package or two inputs, baseline first."
                );
                let folders = paths
                    .iter()
                    .map(|path| input_kind(path))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(json!(folders));
            }
            "open" | "baseline" => {
                let input: Input = serde_json::from_value(request.clone())?;
                if op == "baseline" {
                    (
                        self.current()?.current.clone(),
                        Some(read(&input.path, input.folder)?),
                    )
                } else {
                    let older = match input.older {
                        Some(path) => Some(read(&path, input.older_folder)?),
                        None => self.review.as_ref().and_then(|old| old.baseline.clone()),
                    };
                    (read(&input.path, input.folder)?, older)
                }
            }
            "swap" => (baseline()?.clone(), Some(self.current()?.current.clone())),
            "clear" => (self.current()?.current.clone(), None),
            "refresh" => {
                let previous = self.current()?;
                let reread = |s: &Arc<Snapshot>| read(&s.path, s.bytes.is_none());
                (
                    reread(&previous.current)?,
                    previous.baseline.as_ref().map(reread).transpose()?,
                )
            }
            "findings" => {
                let review = self.current()?;
                let source = if request["baseline"] == true {
                    Some(baseline()?.as_ref())
                } else if request["compare"] == true {
                    None
                } else {
                    Some(review.current.as_ref())
                };
                let rows = source.map_or(&review.changes, |s| &s.findings);
                return Ok(findings(rows, source, request));
            }
            "inventory" => {
                let source = if request["baseline"] == true {
                    baseline()?
                } else {
                    &self.current()?.current
                };
                let index = request["index"].as_u64().unwrap_or_default() as usize;
                let m = source
                    .manifests()
                    .nth(index)
                    .context("Choose an inspected package")?;
                return Ok(inventory(source, m));
            }
            "report" => {
                let report = &self.current()?.report;
                let full = request["full"] == true;
                let pages = report.len().div_ceil(32 * 1024).max(1);
                let page = (request["page"].as_u64().unwrap_or_default() as usize).min(pages - 1);
                let start = if full {
                    0
                } else {
                    report.floor_char_boundary(page * 32 * 1024)
                };
                let end = if full {
                    report.len()
                } else {
                    report.floor_char_boundary((page + 1) * 32 * 1024)
                };
                return Ok(
                    json!({"text":&report[start..end], "truncated":end < report.len(),
                    "page":page, "pages":pages, "bytes":report.len()}),
                );
            }
            "save" => {
                let dir = Path::new(request["path"].as_str().context("Choose a report folder")?);
                check_path(dir)?;
                let name = request["name"].as_str().unwrap_or_default().trim();
                let stem = name
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_uppercase();
                ensure!(
                    dir.is_dir()
                        && name.len() > 4
                        && name.len() <= 180
                        && name.to_ascii_lowercase().ends_with(".txt")
                        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
                        && !name.chars().any(char::is_control)
                        && !matches!(
                            stem.as_str(),
                            "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
                        )
                        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                            && stem.chars().count() == 4
                            && stem.ends_with(|c: char| c.is_numeric())),
                    "Choose a folder and a new .txt file name without a path"
                );
                let path = dir.join(name);
                self.current()?.export(&path)?;
                return Ok(json!(path));
            }
            _ => bail!("Unknown review command"),
        };
        // Both inputs must finish successfully before replacing a working review.
        let next = ReviewSet::new(current, older);
        let value = json!({
            "current":summary(&next.current),
            "baseline":next.baseline.as_deref().map(summary),
            "changes":next.changes.len()
        });
        self.review = Some(next);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn manifest(version: &str) -> String {
        format!(
            r#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"><Identity Name="Fixture.App" Publisher="CN=Example" Version="{version}" ProcessorArchitecture="x64"/></Package>"#
        )
    }

    #[test]
    fn failed_refresh_keeps_both_versions_and_swapping_reverses_direction() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let old = dir.path().join("before.xml");
        let new = dir.path().join("after.xml");
        fs::write(&old, manifest("1.9.0.0"))?;
        fs::write(&new, manifest("1.10.0.0"))?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"open", "path":new, "older":old}))?;
        fs::write(new, "broken")?;
        assert!(engine.handle(&json!({"op":"refresh"})).is_err());
        let changes =
            json!({"op":"findings", "compare":true, "level":"Error", "query":"decreased"});
        assert_eq!(engine.handle(&changes)?["count"], 0);
        let pair = engine.handle(&json!({"op":"swap"}))?;
        assert_eq!(pair["current"]["version"], "1.9.0.0");
        assert_eq!(engine.handle(&changes)?["count"], 1);
        assert!(engine.handle(&changes)?["items"][0]["manifest"].is_null());
        Ok(())
    }

    #[test]
    fn incomplete_bundles_link_checks_and_members_to_the_inspected_child() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        fs::create_dir(dir.path().join("AppxMetadata"))?;
        fs::write(
            dir.path().join(r"AppxMetadata\AppxBundleManifest.xml"),
            r#"
            <Bundle xmlns="http://schemas.microsoft.com/appx/2013/bundle" SchemaVersion="5.0">
              <Identity Name="Fixture.App" Publisher="CN=Example" Version="2.0.0.0"/>
              <Packages>
                <Package Architecture="arm64" FileName="missing.msix" Version="2.0.0.0"/>
                <Package Architecture="x64" FileName="PRESENT.msix" Version="2.0.0.0"/>
              </Packages>
            </Bundle>"#,
        )?;
        let mut zip = ZipWriter::new(fs::File::create(dir.path().join("present.msix"))?);
        zip.start_file("AppxManifest.xml", SimpleFileOptions::default())?;
        zip.write_all(manifest("1.0.0.0").as_bytes())?;
        zip.finish()?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"open","path":dir.path(),"folder":true}))?;
        let root = engine.handle(&json!({"op":"inventory"}))?;
        assert!(root["members"][0]["index"].is_null());
        assert_eq!(root["members"][1]["index"], 1);
        let findings = engine.handle(&json!({"op":"findings","query":"differs from inner"}))?;
        assert_eq!(findings["items"][0]["manifest"], 1);
        let member =
            engine.handle(&json!({"op":"inventory","index":findings["items"][0]["manifest"]}))?;
        assert_eq!(member["version"], "1.0.0.0");
        Ok(())
    }

    #[test]
    fn folder_scope_is_explicit_and_exports_stay_in_the_selected_folder() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        fs::write(dir.path().join("AppxManifest.xml"), manifest("1.0.0.0"))?;
        let mut engine = Engine::default();
        assert!(
            engine
                .handle(&json!({"op":"open","path":dir.path()}))
                .is_err()
        );
        engine.handle(&json!({"op":"open","path":dir.path(),"folder":true}))?;
        let save = |name: &str| json!({"op":"save","path":dir.path(),"name":name});
        assert!(engine.handle(&save(r"..\outside.txt")).is_err());
        assert!(engine.handle(&save("nul.review.txt")).is_err());
        assert!(engine.handle(&save("COM3.txt")).is_err());
        engine.handle(&save("report.txt"))?;
        assert!(engine.handle(&save("report.txt")).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("report.txt"))?,
            engine.current()?.report
        );
        Ok(())
    }

    #[test]
    fn reviewed_mixed_inputs_are_atomic_and_keep_baseline_findings() -> Result<()> {
        let root = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let baseline = root.path().join("staging");
        fs::create_dir(&baseline)?;
        let current = root.path().join("app.msixmanifest");
        let too_big = root.path().join("large.xml");
        fs::write(baseline.join("AppxManifest.xml"), manifest("1.0.0.0"))?;
        fs::write(&current, manifest("2.0.0.0"))?;
        fs::File::create(&too_big)?.set_len((2 << 20) + 1)?;
        let mut engine = Engine::default();
        let selection = |paths: Value| json!({"op":"selection","paths":paths});
        assert_eq!(
            engine.handle(&selection(json!([baseline, current])))?,
            json!([true, false])
        );
        for rejected in [
            json!([]),
            json!([baseline, current, current]),
            json!([current, too_big]),
            json!([root.path()]),
        ] {
            assert!(engine.handle(&selection(rejected)).is_err());
        }
        let open = json!({"op":"open","path":current,"older":baseline,"olderFolder":true});
        engine.handle(&open)?;
        let find = json!({"op":"findings","query":"Manifest only"});
        assert_eq!(engine.handle(&find)?["count"], 1);
        assert_eq!(
            engine.handle(&json!({"op":"findings","baseline":true,"query":"Manifest only"}))?["count"],
            0
        );
        let report = engine.current()?.report.clone();
        fs::write(&current, "not XML")?;
        assert!(engine.handle(&open).is_err());
        assert_eq!(engine.current()?.report, report);
        Ok(())
    }

    #[test]
    fn report_pages_preserve_multibyte_text_at_boundaries() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let file = dir.path().join("app.xml");
        fs::write(&file, manifest("1.0.0.0"))?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"open","path":file}))?;
        let report = "→".repeat(30_000);
        engine.review.as_mut().unwrap().report = report.clone();
        let mut combined = String::new();
        for page in 0..3 {
            let chunk = engine.handle(&json!({"op":"report","page":page}))?;
            combined.push_str(chunk["text"].as_str().unwrap());
        }
        assert_eq!(combined, report);
        Ok(())
    }
}
