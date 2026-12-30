use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Level {
    Error,
    Review,
    Note,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Review => "Review",
            Self::Note => "Note",
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Finding {
    pub level: Level,
    pub location: String,
    pub problem: String,
    pub action: &'static str,
}

#[derive(Default)]
pub struct Identity {
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub architecture: String,
    pub resource_id: String,
}

#[derive(Clone)]
pub struct Member {
    pub file: String,
    pub kind: String,
    pub architecture: String,
    pub version: String,
    pub resource_id: String,
    pub size: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Unchecked,
    Linked,
    Exact,
    Variant(String),
    Resource(String),
    Missing,
    Invalid,
}

impl Evidence {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unchecked => "Unchecked",
            Self::Linked => "Indirect",
            Self::Exact => "Present",
            Self::Variant(_) => "Qualified",
            Self::Resource(_) => "Resource pack",
            Self::Missing => "Missing",
            Self::Invalid => "Invalid",
        }
    }
}

#[derive(Debug)]
pub struct Reference {
    pub field: String,
    pub path: String,
    pub image: bool,
    pub evidence: Evidence,
}

#[derive(Default)]
pub struct Manifest {
    pub location: String,
    pub bundle: bool,
    pub id: Identity,
    pub display_name: String,
    pub applications: Vec<String>,
    pub targets: Vec<String>,
    pub capabilities: BTreeSet<String>,
    pub references: Vec<Reference>,
    pub members: Vec<Member>,
    pub findings: Vec<Finding>,
}

impl Manifest {
    pub fn flag(&mut self, level: Level, problem: impl Into<String>, action: &'static str) {
        if self.findings.len() >= 1024 {
            if self.findings.len() == 1024 {
                self.findings.push(Finding {
                    level: Level::Error,
                    location: self.location.clone(),
                    problem: "More than 1024 findings; additional checks omitted".into(),
                    action: "Correct the reported issues and recheck this input.",
                });
            }
            return;
        }
        self.findings.push(Finding {
            level,
            location: self.location.clone(),
            problem: problem.into(),
            action,
        });
    }

    pub fn target(&self) -> String {
        if self.bundle {
            "Bundle".to_owned()
        } else if self.id.resource_id.is_empty() {
            self.id.architecture.clone()
        } else {
            format!("{} / {}", self.id.architecture, self.id.resource_id)
        }
    }
}

pub fn version(s: &str) -> Option<[u16; 4]> {
    let mut parts = s.split('.');
    let mut values = [0; 4];
    for value in &mut values {
        let p = parts.next()?;
        if !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *value = p.parse().ok()?;
    }
    parts.next().is_none().then_some(values)
}

pub fn path_key(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    if path.contains(':')
        || path.chars().any(char::is_control)
        || path.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return None;
    }
    Some(path.to_lowercase())
}

fn decode(data: &[u8]) -> Result<String> {
    if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
        ensure!(data.len().is_multiple_of(2), "Incomplete UTF-16 manifest");
        let decode = if data[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let words: Vec<_> = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(decode)
            .collect();
        return String::from_utf16(&words).context("Invalid UTF-16 manifest");
    }
    Ok(std::str::from_utf8(data)
        .context("Manifest must be UTF-8 or BOM-marked UTF-16")?
        .trim_start_matches('\u{feff}')
        .to_owned())
}

type Element<'a> = Node<'a, 'a>;

fn named<'a>(parent: Element<'a>, name: &'static str) -> impl Iterator<Item = Element<'a>> {
    parent.children().filter(move |n| {
        n.is_element()
            && n.tag_name().name() == name
            && n.tag_name().namespace() == parent.tag_name().namespace()
    })
}

fn attr<'a>(node: Element<'a>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or_default().trim()
}

fn architecture_ok(value: &str) -> bool {
    matches!(
        value,
        "x64" | "x86" | "arm64" | "arm" | "neutral" | "x86onarm64"
    )
}

fn identity(root: Element<'_>, m: &mut Manifest) {
    let mut ids = named(root, "Identity");
    let Some(node) = ids.next() else {
        m.flag(
            Level::Error,
            "Missing Identity",
            "Add a direct Identity element with Name, Publisher and Version.",
        );
        return;
    };
    if ids.next().is_some() {
        m.flag(
            Level::Error,
            "Multiple Identity elements",
            "Keep exactly one package identity.",
        );
    }
    let name = attr(node, "Name");
    let publisher = attr(node, "Publisher");
    let value = attr(node, "Version");
    let arch = node.attribute("ProcessorArchitecture").unwrap_or("neutral");
    if !(3..=50).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        m.flag(
            Level::Error,
            format!("Invalid Identity.Name: {name:?}"),
            "Use 3–50 ASCII letters, digits, periods or hyphens; match your assigned identity.",
        );
    }
    if publisher.is_empty() {
        m.flag(
            Level::Error,
            "Missing Identity.Publisher",
            "Set Publisher to the expected publisher distinguished name.",
        );
    } else if !publisher.to_ascii_uppercase().starts_with("CN=") || publisher.len() == 3 {
        m.flag(
            Level::Review,
            format!("Unusual Publisher: {publisher}"),
            "Check the complete X.500 distinguished name, including CN.",
        );
    }
    if version(value).is_none_or(|v| v[0] == 0) {
        m.flag(
            Level::Error,
            format!("Invalid Identity.Version: {value:?}"),
            "Use four decimal numbers from 0 to 65535, with a nonzero major version.",
        );
    }
    if !m.bundle && !architecture_ok(arch) {
        m.flag(
            Level::Error,
            format!("Unknown ProcessorArchitecture: {arch:?}"),
            "Set the processor architecture to match the built payload.",
        );
    }
    m.id = Identity {
        name: name.into(),
        publisher: publisher.into(),
        version: value.into(),
        architecture: if m.bundle { String::new() } else { arch.into() },
        resource_id: attr(node, "ResourceId").into(),
    };
}

fn bundle(root: Element<'_>, m: &mut Manifest) -> Result<()> {
    let mut seen = BTreeSet::new();
    for node in named(root, "Packages").flat_map(|p| named(p, "Package")) {
        ensure!(m.members.len() < 512, "Bundle exceeds the 512-member limit");
        let file = attr(node, "FileName");
        let arch = node.attribute("Architecture").unwrap_or("neutral");
        let ver = attr(node, "Version");
        let kind = node.attribute("Type").unwrap_or("application");
        if let Some(key) = path_key(file) {
            if !seen.insert(key) {
                m.flag(
                    Level::Error,
                    format!("Duplicate bundle member: {file}"),
                    "Declare each package once.",
                );
                continue;
            }
        } else {
            m.flag(
                Level::Error,
                format!("Invalid bundle FileName: {file:?}"),
                "Use a relative file name inside the bundle.",
            );
            continue;
        }
        if !architecture_ok(arch) || !matches!(kind, "resource" | "application") {
            m.flag(
                Level::Review,
                format!("{file}: unexpected Type or Architecture ({kind}, {arch})"),
                "Check the bundle declaration against the inner package.",
            );
        }
        if version(ver).is_none() {
            m.flag(
                Level::Error,
                format!("{file}: invalid package Version {ver:?}"),
                "Declare the four-component version of the inner package.",
            );
        }
        let mut number = |field| {
            let raw = node.attribute(field)?;
            let result = raw.parse::<u64>().ok();
            if result.is_none() {
                m.flag(
                    Level::Error,
                    format!("{file}: invalid {field}"),
                    "Regenerate the bundle with the packaging tool.",
                );
            }
            result
        };
        let size = number("Size");
        let offset = number("Offset");
        m.members.push(Member {
            file: file.into(),
            kind: kind.into(),
            architecture: arch.into(),
            version: ver.into(),
            resource_id: attr(node, "ResourceId").into(),
            size,
            offset,
        });
    }
    if !m.members.iter().any(|p| p.kind == "application") {
        m.flag(
            Level::Error,
            "No application package declared",
            "Add a built application under Packages, not just resource packs.",
        );
    }
    Ok(())
}

fn capability(node: Element<'_>, root: Element<'_>, m: &mut Manifest) -> Result<()> {
    let name = attr(node, "Name");
    let tag = node.tag_name();
    let ns = tag.namespace().unwrap_or_default();
    let prefix = if tag.namespace() == root.tag_name().namespace() {
        String::new()
    } else if ns.contains("/restrictedcapabilities") {
        "restricted:".into()
    } else {
        format!(
            "{}:",
            ns.strip_prefix("http://schemas.microsoft.com/appx/manifest/")
                .unwrap_or(ns)
        )
    };
    if name.is_empty() {
        m.flag(
            Level::Error,
            format!("{} without Name", tag.name()),
            "Provide the supported capability name or remove the empty declaration.",
        );
        return Ok(());
    }
    let label = format!("{prefix}{} / {name}", tag.name());
    if !m.capabilities.insert(label.clone()) {
        m.flag(
            Level::Review,
            format!("Duplicate {label}"),
            "Consolidate repeated declarations and check device scopes.",
        );
    }
    if prefix == "restricted:" {
        m.flag(
            Level::Review,
            label.clone(),
            "Confirm that the app needs this restricted capability and document its purpose.",
        );
    }
    for device in node.children().filter(|child| child.is_element()) {
        ensure!(
            m.capabilities.len() < 4096,
            "Too many capability or device declarations"
        );
        let scope = format!(
            "{label} / {} {}",
            device.tag_name().name(),
            attr(device, "Id")
        );
        m.capabilities.insert(scope.clone());
        for function in device.children().filter(|child| child.is_element()) {
            ensure!(m.capabilities.len() < 4096, "Too many device functions");
            m.capabilities.insert(format!(
                "{scope} / {} {}",
                function.tag_name().name(),
                attr(function, "Type")
            ));
        }
    }
    Ok(())
}

fn reference(m: &mut Manifest, field: String, path: &str, image: bool) {
    let path = path.trim();
    let lower = path.to_ascii_lowercase();
    let evidence = if lower.starts_with("ms-resource:")
        || lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ms-appdata:")
        || path.starts_with('$')
        || path.starts_with('[')
    {
        Evidence::Linked
    } else if path_key(local_path(path)).is_none() {
        m.flag(
            Level::Error,
            format!("{field}: invalid path {path:?}"),
            "Use a nonempty package-relative path without drive names or parent segments.",
        );
        Evidence::Invalid
    } else {
        Evidence::Unchecked
    };
    m.references.push(Reference {
        field,
        path: path.into(),
        image,
        evidence,
    });
}

pub fn local_path(path: &str) -> &str {
    path.strip_prefix("ms-appx:///").unwrap_or(path)
}

fn package(root: Element<'_>, m: &mut Manifest) -> Result<()> {
    if let Some(props) = named(root, "Properties").next() {
        for name in ["DisplayName", "PublisherDisplayName", "Logo"] {
            let value = named(props, name)
                .next()
                .and_then(|n| n.text())
                .unwrap_or_default()
                .trim();
            if value.is_empty() {
                m.flag(
                    Level::Review,
                    format!("Missing Properties.{name}"),
                    "Check required package properties for this manifest schema.",
                );
            } else if name == "Logo" {
                reference(m, "Properties.Logo".to_owned(), value, true);
            } else if name == "DisplayName" {
                m.display_name = value.into();
            }
        }
    } else {
        m.flag(
            Level::Error,
            "Missing Properties",
            "Define display name, publisher display name and package logo.",
        );
    }
    let mut ids = BTreeSet::new();
    for app in named(root, "Applications").flat_map(|p| named(p, "Application")) {
        ensure!(
            m.applications.len() < 512,
            "More than 512 applications in one manifest"
        );
        let id = attr(app, "Id");
        if id.is_empty() || !ids.insert(id.to_lowercase()) {
            m.flag(
                Level::Error,
                format!("Missing or repeated Application.Id: {id:?}"),
                "Use one distinct Id per Application.",
            );
        }
        if attr(app, "Executable").is_empty() && attr(app, "StartPage").is_empty() {
            m.flag(
                Level::Review,
                format!("Application {id} has no Executable or StartPage"),
                "Verify how this application is activated, including any runtime extensions.",
            );
        }
        m.applications.push(id.into());
    }
    for node in named(root, "Capabilities").flat_map(|p| p.children().filter(Node::is_element)) {
        ensure!(m.capabilities.len() < 4096, "Too many capabilities");
        capability(node, root, m)?;
    }
    for node in named(root, "Dependencies").flat_map(|p| named(p, "TargetDeviceFamily")) {
        ensure!(m.targets.len() < 512, "Too many device families");
        let (name, min, max) = (
            attr(node, "Name"),
            attr(node, "MinVersion"),
            attr(node, "MaxVersionTested"),
        );
        if name.is_empty()
            || version(min).is_none()
            || version(max).is_none()
            || version(min) > version(max)
        {
            m.flag(
                Level::Error,
                format!("Invalid TargetDeviceFamily: {name} {min} / {max}"),
                "Set Name and valid versions with MinVersion no greater than MaxVersionTested.",
            );
        }
        m.targets
            .push(format!("{name}  •  minimum {min}  •  tested {max}"));
    }
    if m.targets.is_empty()
        && root
            .tag_name()
            .namespace()
            .is_some_and(|ns| ns.contains("windows10"))
    {
        m.flag(
            Level::Review,
            "No TargetDeviceFamily",
            "Check Dependencies for the appropriate supported device family and OS floor.",
        );
    }
    for node in root.descendants().filter(Node::is_element) {
        let tag = node.tag_name().name();
        for a in node.attributes() {
            let field = a.name();
            let image = field.ends_with("Logo") || matches!(field, "Image" | "BadgeLogo" | "Icon");
            if image || matches!(field, "Executable" | "StartPage") {
                reference(m, format!("{tag}.{field}"), a.value(), image);
            }
        }
        if tag == "Logo"
            && let Some(parent) = node.parent_element()
            && parent.tag_name().name() != "Properties"
        {
            reference(
                m,
                format!("{}.Logo", parent.tag_name().name()),
                node.text().unwrap_or_default(),
                true,
            );
        }
        ensure!(
            m.references.len() <= 4096,
            "Manifest has more than 4096 file references"
        );
    }
    Ok(())
}

pub fn parse(bytes: &[u8], location: &str) -> Result<Manifest> {
    let xml = decode(bytes)?;
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50_000,
        ..Default::default()
    };
    let doc = Document::parse_with_options(&xml, opts).context("Invalid manifest XML")?;
    for node in doc.descendants() {
        ensure!(
            node.attributes()
                .all(|a| a.value().len() <= 2048 && a.name().len() <= 128)
                && node.tag_name().name().len() <= 128
                && node.tag_name().namespace().is_none_or(|s| s.len() <= 512)
                && (!node.is_text() || node.text().is_none_or(|s| s.trim().len() <= 4096)),
            "Manifest field exceeds the supported size"
        );
    }
    let root = doc.root_element();
    let tag = root.tag_name();
    ensure!(
        matches!(tag.name(), "Package" | "Bundle"),
        "Expected Package or Bundle, found {}",
        tag.name()
    );
    let mut m = Manifest {
        location: location.to_owned(),
        bundle: tag.name() == "Bundle",
        ..Default::default()
    };
    if !tag.namespace().is_some_and(|ns| {
        ns.starts_with("http://schemas.microsoft.com/appx/")
            && if m.bundle {
                ns.contains("/bundle")
            } else {
                ns.contains("/manifest")
            }
    }) {
        m.flag(
            Level::Review,
            "Missing or unexpected manifest namespace",
            "Check the default Appx package or bundle namespace.",
        );
    }
    identity(root, &mut m);
    if m.bundle {
        bundle(root, &mut m)?;
    } else {
        package(root, &mut m)?;
    }
    Ok(m)
}
