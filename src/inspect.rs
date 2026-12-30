use crate::manifest::{
    self, Evidence, Finding, Level, Manifest, Member, local_path, path_key, version,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipArchive};

const PACKAGE: &str = "appxmanifest.xml";
const BUNDLE: &str = "appxmetadata/appxbundlemanifest.xml";
const MIB: u64 = 1024 * 1024;
const XML_LIMIT: u64 = 2 * MIB;
const NESTED_LIMIT: u64 = 128 * MIB;

pub struct Snapshot {
    pub path: PathBuf,
    pub scope: &'static str,
    pub bytes: Option<u64>,
    pub root: Manifest,
    pub children: Vec<Manifest>,
    pub findings: Vec<Finding>,
}

impl Snapshot {
    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        std::iter::once(&self.root).chain(&self.children)
    }

    pub fn architectures(&self) -> BTreeSet<&str> {
        if self.root.bundle {
            self.root
                .members
                .iter()
                .filter(|p| p.kind == "application")
                .map(|p| p.architecture.as_str())
                .collect()
        } else {
            BTreeSet::from([self.root.id.architecture.as_str()])
        }
    }

    pub fn count(&self, level: Level) -> usize {
        self.findings.iter().filter(|f| f.level == level).count()
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

struct Budget {
    reads: Cell<u64>,
    entries: Cell<u64>,
    directory: Cell<u64>,
    xml: Cell<u64>,
    observations: Cell<u64>,
    nested: Cell<u64>,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            reads: Cell::new(512 * MIB),
            entries: Cell::new(100_000),
            directory: Cell::new(32 * MIB),
            xml: Cell::new(16 * MIB),
            observations: Cell::new(50_000),
            nested: Cell::new(256 * MIB),
        }
    }
}

fn debit(budget: &Cell<u64>, amount: u64, item: &str) -> Result<()> {
    budget.set(
        budget
            .get()
            .checked_sub(amount)
            .with_context(|| format!("Input exceeds the cumulative {item} limit"))?,
    );
    Ok(())
}

fn read_bounded(reader: impl Read, limit: u64, item: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{item} exceeds {} MiB",
        limit / MIB
    );
    Ok(bytes)
}

fn read_xml(reader: impl Read, label: &str, budget: &Budget) -> Result<Manifest> {
    let bytes = read_bounded(reader, XML_LIMIT, "Manifest XML")?;
    debit(&budget.xml, bytes.len() as u64, "manifest XML")?;
    let m = manifest::parse(&bytes, label)?;
    let observations = m.findings.len()
        + m.targets.len()
        + m.applications.len()
        + m.capabilities.len()
        + m.references.len()
        + m.members.len();
    debit(
        &budget.observations,
        observations as u64,
        "manifest record count",
    )?;
    Ok(m)
}

struct Counted<'a, R> {
    inner: R,
    remaining: &'a Cell<u64>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.remaining.get();
        if remaining == 0 {
            return Err(io::Error::other("ZIP read budget exhausted"));
        }
        let n = buffer.len().min(remaining as usize);
        let used = self.inner.read(&mut buffer[..n])?;
        self.remaining.set(remaining - used as u64);
        Ok(used)
    }
}

impl<R: Seek> Seek for Counted<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

// Bound allocations before zip builds its in-memory directory, including ZIP64.
fn check_directory(file: &mut (impl Read + Seek), budget: &Budget) -> Result<usize> {
    let len = file.seek(SeekFrom::End(0))?;
    let tail_len = len.min(22 + u16::MAX as u64 + 20);
    file.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0; tail_len as usize];
    file.read_exact(&mut tail)?;
    let pos = tail
        .windows(22)
        .enumerate()
        .rev()
        .find_map(|(pos, record)| {
            (record.starts_with(b"PK\x05\x06")
                && pos + 22 + u16::from_le_bytes([record[20], record[21]]) as usize == tail.len())
            .then_some(pos)
        })
        .context("Not a complete ZIP package (end of directory not found)")?;
    let (count, bytes) = if pos >= 20 && &tail[pos - 20..pos - 16] == b"PK\x06\x07" {
        let offset = u64::from_le_bytes(tail[pos - 12..pos - 4].try_into()?);
        ensure!(
            offset <= len.saturating_sub(56),
            "Invalid ZIP64 directory offset"
        );
        file.seek(SeekFrom::Start(offset))?;
        let mut record = [0; 56];
        file.read_exact(&mut record)?;
        ensure!(&record[..4] == b"PK\x06\x06", "Invalid ZIP64 directory");
        ensure!(
            u64::from_le_bytes(record[4..12].try_into()?) <= MIB,
            "ZIP64 metadata exceeds 1 MiB"
        );
        (
            u64::from_le_bytes(record[32..40].try_into()?),
            u64::from_le_bytes(record[40..48].try_into()?),
        )
    } else {
        (
            u16::from_le_bytes(tail[pos + 10..pos + 12].try_into()?) as u64,
            u32::from_le_bytes(tail[pos + 12..pos + 16].try_into()?) as u64,
        )
    };
    ensure!(
        bytes <= len && count <= bytes / 46,
        "Inconsistent ZIP directory size"
    );
    debit(&budget.entries, count, "file count")?;
    debit(&budget.directory, bytes, "directory size")?;
    Ok(count as usize)
}

fn qualifier(part: &str) -> bool {
    [
        "scale-",
        "targetsize-",
        "contrast-",
        "theme-",
        "altform-",
        "language-",
        "layoutdirection-",
        "homeregion-",
        "dxfl-",
        "devicefamily-",
        "config-",
        "custom-",
    ]
    .iter()
    .any(|prefix| part.starts_with(prefix))
}

fn unqualified(key: &str) -> Option<String> {
    let (stem, ext) = key.rsplit_once('.')?;
    let mut segments: Vec<&str> = stem.split('/').filter(|p| !qualifier(p)).collect();
    let file = segments.last_mut()?;
    if let Some((base, qualifiers)) = file.rsplit_once('.')
        && qualifiers.split('_').all(qualifier)
    {
        *file = base;
    }
    let name = format!("{}.{ext}", segments.join("/"));
    (name != key).then_some(name)
}

#[derive(Default)]
struct Catalog {
    names: BTreeMap<String, String>,
    variants: BTreeMap<String, String>,
}

impl Catalog {
    fn add(&mut self, name: &str) -> Result<()> {
        ensure!(name.len() <= 1024, "Package path exceeds 1024 bytes");
        if name.ends_with(['/', '\\']) {
            return Ok(());
        }
        let key =
            path_key(name).with_context(|| format!("Invalid package-relative path: {name:?}"))?;
        if let Some(base) = unqualified(&key) {
            self.variants.entry(base).or_insert_with(|| name.into());
        }
        ensure!(
            self.names.insert(key, name.into()).is_none(),
            "Ambiguous case or separator in package path: {name}"
        );
        Ok(())
    }

    fn manifest(&self) -> Result<&str> {
        match (self.names.get(PACKAGE), self.names.get(BUNDLE)) {
            (Some(file), None) | (None, Some(file)) => Ok(file),
            (Some(_), Some(_)) => bail!("Found both bundle and package manifests at the root"),
            _ => bail!(
                "Missing AppxManifest.xml or AppxMetadata\\AppxBundleManifest.xml at the root"
            ),
        }
    }

    fn resolve(&self, m: &mut Manifest) {
        for r in &mut m.references {
            if r.evidence != Evidence::Unchecked {
                continue;
            }
            if let Some(key) = path_key(local_path(&r.path)) {
                r.evidence = if self.names.contains_key(&key) {
                    Evidence::Exact
                } else if r.image
                    && let Some(actual) = self.variants.get(&key)
                {
                    Evidence::Variant(actual.clone())
                } else {
                    Evidence::Missing
                };
            }
        }
    }

    fn folder(path: &Path, budget: &Budget) -> Result<Self> {
        let mut catalog = Self::default();
        let mut stack = vec![(path.to_owned(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            ensure!(depth < 48, "Package directory nesting exceeds 48 levels");
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                debit(&budget.entries, 1, "file count")?;
                let metadata = entry.metadata()?;
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if metadata.file_attributes() & 0x400 != 0 {
                        continue;
                    } // Reparse point
                }
                if metadata.is_symlink() {
                    continue;
                }
                let relative = entry.path();
                let name = relative
                    .strip_prefix(path)?
                    .to_str()
                    .context("Unreadable file name")?;
                debit(&budget.directory, name.len() as u64, "directory size")?;
                if metadata.is_dir() {
                    stack.push((relative, depth + 1));
                } else if metadata.is_file() {
                    catalog.add(name)?;
                }
            }
        }
        Ok(catalog)
    }
}

fn open_zip<R: Read + Seek>(
    reader: R,
    budget: &Budget,
) -> Result<(ZipArchive<Counted<'_, R>>, Catalog)> {
    let mut reader = Counted {
        inner: reader,
        remaining: &budget.reads,
    };
    let count = check_directory(&mut reader, budget)?;
    let zip = ZipArchive::new(reader).context("Cannot read ZIP directory")?;
    ensure!(
        zip.len() == count,
        "Duplicate ZIP entries or inconsistent file count"
    );
    let mut catalog = Catalog::default();
    for name in zip.file_names() {
        catalog.add(name)?;
    }
    Ok((zip, catalog))
}

fn zip_manifest<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    catalog: &Catalog,
    label: Option<&str>,
    budget: &Budget,
) -> Result<Manifest> {
    let name = catalog.manifest()?;
    let file = zip.by_name(name)?;
    ensure!(
        file.size() <= XML_LIMIT && file.compressed_size() <= XML_LIMIT + 65_536,
        "Manifest exceeds the 2 MiB limit"
    );
    let mut m = read_xml(file, label.unwrap_or(name), budget)?;
    ensure!(
        m.bundle == (path_key(name).as_deref() == Some(BUNDLE)),
        "Manifest root does not match {name}"
    );
    catalog.resolve(&mut m);
    Ok(m)
}

fn leaf(reader: impl Read + Seek, label: &str, budget: &Budget) -> Result<(Manifest, Catalog)> {
    let (mut zip, catalog) = open_zip(reader, budget)?;
    let m = zip_manifest(&mut zip, &catalog, Some(label), budget)?;
    ensure!(!m.bundle, "Expected a package, not a nested bundle");
    Ok((m, catalog))
}

fn from_archive<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    member: &Member,
    budget: &Budget,
) -> Result<(Manifest, Catalog)> {
    let directory_start = zip.central_directory_start();
    let file = zip.by_name(name)?;
    let size = file.size();
    let offset = file.data_start();
    ensure!(
        offset
            .and_then(|start| start.checked_add(file.compressed_size()))
            .is_some_and(|end| end <= directory_start),
        "Inner package lies outside the bundle payload"
    );
    let (mut m, catalog) = if file.compression() == CompressionMethod::Stored {
        ensure!(
            size == file.compressed_size(),
            "Invalid stored package size"
        );
        drop(file);
        // MSIX bundles normally store their inner packages. Seek directly to their directories.
        leaf(zip.by_name_seek(name)?, name, budget)?
    } else {
        ensure!(
            size <= NESTED_LIMIT,
            "Compressed inner package exceeds the 128 MiB expansion limit"
        );
        debit(&budget.nested, size, "expanded inner package")?;
        let bytes = read_bounded(file, size, "Inner package")?;
        ensure!(bytes.len() as u64 == size, "Truncated inner package");
        leaf(Cursor::new(bytes), name, budget)?
    };
    if member.size.is_some_and(|v| v != size)
        || member
            .offset
            .zip(offset)
            .is_some_and(|(listed, actual)| listed != actual)
    {
        m.flag(
            Level::Error,
            "Bundle Size or Offset differs from the ZIP entry",
            "Rebuild the bundle instead of repacking it as a generic ZIP.",
        );
    }
    Ok((m, catalog))
}

fn compare_member(root: &Manifest, entry: &Member, m: &mut Manifest) {
    for (field, expected, actual) in [
        ("Name", &root.id.name, m.id.name.clone()),
        ("Publisher", &root.id.publisher, m.id.publisher.clone()),
        (
            "Architecture",
            &entry.architecture,
            m.id.architecture.clone(),
        ),
        ("ResourceId", &entry.resource_id, m.id.resource_id.clone()),
        ("Version", &entry.version, m.id.version.clone()),
    ] {
        if expected != &actual && !(field == "Version" && version(expected) == version(&actual)) {
            m.flag(
                Level::Error,
                format!("Bundle {field} {expected:?} differs from inner {actual:?}"),
                "Rebuild the bundle with matching declarations and payload identities.",
            );
        }
    }
}

fn load_members(
    root: &mut Manifest,
    catalog: &Catalog,
    mut load: impl FnMut(&str, &Member) -> Result<(Manifest, Catalog)>,
) -> Vec<Manifest> {
    let mut children = Vec::new();
    let mut resource_files = BTreeMap::new();
    let mut listed = BTreeSet::new();
    for entry in root.members.clone() {
        let Some(key) = path_key(&entry.file) else {
            continue;
        };
        listed.insert(key.clone());
        let Some(name) = catalog.names.get(&key) else {
            root.flag(Level::Error, format!("Missing inner package: {}", entry.file), "Include the declared file. For a flat bundle, open its unpacked folder with the separate packages.");
            continue;
        };
        match load(name, &entry) {
            Ok((mut m, files)) => {
                compare_member(root, &entry, &mut m);
                if entry.kind == "resource" && root.id.name == m.id.name && root.id.publisher == m.id.publisher {
                    for (key, path) in files.names.into_iter().chain(files.variants) {
                        resource_files.entry(key).or_insert_with(|| format!("{name}  /  {path}"));
                    }
                }
                children.push(m);
            }
            Err(e) => root.flag(Level::Error, format!("Cannot inspect {name}: {e:#}"), "Check the package and size limits, or open that package directly. Coverage is incomplete."),
        }
    }
    for (key, name) in &catalog.names {
        if (key.ends_with(".msix") || key.ends_with(".appx")) && !listed.contains(key) {
            root.flag(Level::Review, format!("Unlisted package: {name}"), "Remove stray payloads or declare this member. Unlisted packages are not inspected.");
        }
    }
    for child in &mut children {
        for r in &mut child.references {
            if r.image
                && r.evidence == Evidence::Missing
                && let Some(key) = path_key(local_path(&r.path))
                && let Some(path) = resource_files.get(&key)
            {
                r.evidence = Evidence::Resource(path.clone());
            }
        }
    }
    children
}

fn finish_checks(m: &mut Manifest) {
    for index in 0..m.references.len() {
        let r = &m.references[index];
        if r.evidence == Evidence::Missing {
            m.flag(Level::Error, format!("{} not found: {}", r.field, r.path),
                "Check the manifest path and build item inclusion. For resource splits, inspect the complete bundle.");
        }
    }
}

pub fn inspect(path: &Path) -> Result<Snapshot> {
    let budget = Budget::default();
    let metadata = fs::metadata(path)?;
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let (scope, mut root, mut children) = if metadata.is_dir() {
        let files = Catalog::folder(path, &budget)?;
        let name = files.manifest()?;
        let mut root = read_xml(File::open(path.join(name))?, name, &budget)?;
        ensure!(
            root.bundle == (path_key(name).as_deref() == Some(BUNDLE)),
            "Manifest root does not match {name}"
        );
        files.resolve(&mut root);
        let children = if root.bundle {
            load_members(&mut root, &files, |file, _| {
                leaf(BufReader::new(File::open(path.join(file))?), file, &budget)
            })
        } else {
            Vec::new()
        };
        ("Unpacked folder", root, children)
    } else if matches!(extension.as_str(), "xml" | "appxmanifest" | "msixmanifest") {
        let label = path.file_name().unwrap_or_default().to_string_lossy();
        let mut root = read_xml(File::open(path)?, &label, &budget)?;
        root.flag(Level::Note, "Manifest only; files were not checked", "Open the complete package or its unpacked folder to verify assets and inspect bundle members.");
        ("Manifest only", root, Vec::new())
    } else {
        ensure!(
            metadata.is_file(),
            "Choose a package, manifest or unpacked folder"
        );
        let (mut zip, files) = open_zip(BufReader::new(File::open(path)?), &budget)?;
        let mut root = zip_manifest(&mut zip, &files, None, &budget)?;
        let children = if root.bundle {
            load_members(&mut root, &files, |file, member| {
                from_archive(&mut zip, file, member, &budget)
            })
        } else {
            Vec::new()
        };
        ("Package archive", root, children)
    };
    let mut findings = Vec::new();
    for m in std::iter::once(&mut root).chain(&mut children) {
        finish_checks(m);
        findings.append(&mut m.findings);
    }
    findings.sort();
    findings.dedup();
    Ok(Snapshot {
        path: path.to_owned(),
        scope,
        bytes: metadata.is_file().then_some(metadata.len()),
        root,
        children,
        findings,
    })
}
