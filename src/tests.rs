use crate::{
    inspect::inspect,
    manifest::{self, Evidence, Level},
    report::ReviewSet,
};
use std::{
    fs,
    io::{Cursor, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from("target").join(format!(
            "release-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all("target").unwrap();
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let file = self.0.join(name);
        fs::write(&file, bytes).unwrap();
        file
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn archive(entries: &[(&str, &[u8])], method: CompressionMethod) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        writer
            .start_file(
                *name,
                SimpleFileOptions::default().compression_method(method),
            )
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn package(version: &str, arch: &str, cap: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
    <Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
      xmlns:visual="http://schemas.microsoft.com/appx/manifest/uap/windows10"
      xmlns:restricted="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" IgnorableNamespaces="visual restricted">
      <Identity Name="Example.Editor" Publisher="CN=Example &amp; Co" Version="{version}" ProcessorArchitecture="{arch}"/>
      <Properties><DisplayName>Editor</DisplayName><PublisherDisplayName>Example</PublisherDisplayName><Logo>Assets\Logo.png</Logo></Properties>
      <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0"/></Dependencies>
      <Applications>
        <Application Id="Editor" Executable="bin\Editor.exe" EntryPoint="Windows.FullTrustApplication">
          <visual:VisualElements DisplayName="Editor" Square44x44Logo="Assets\Small.png" Square150x150Logo="Assets\Large.png" BackgroundColor="transparent"/>
        </Application>
      </Applications>
      <Capabilities><Capability Name="{cap}"/><restricted:Capability Name="runFullTrust"/></Capabilities>
    </Package>"#
    )
}

fn msix(xml: &str) -> Vec<u8> {
    archive(
        &[
            ("AppxManifest.xml", xml.as_bytes()),
            ("bin/editor.exe", b"fixture"),
            ("Assets/LOGO.scale-200.png", b"image"),
            ("Assets/Small.targetsize-48_altform-unplated.png", b"image"),
        ],
        CompressionMethod::Deflated,
    )
}

fn bundle() -> &'static str {
    r#"<Bundle xmlns="http://schemas.microsoft.com/appx/2013/bundle" SchemaVersion="5.0">
      <Identity Name="Example.Editor" Publisher="CN=Example &amp; Co" Version="2026.11.0.0"/>
      <Packages>
        <Package Type="application" Version="1.1.0.0" Architecture="x64" FileName="Editor.x64.msix"/>
        <Package Type="application" Version="1.1.0.0" Architecture="arm64" FileName="Editor.arm64.appx"/>
        <Package Type="resource" Version="1.1.0.0" Architecture="neutral" FileName="resources.msix" ResourceId="scale-200"/>
      </Packages>
    </Bundle>"#
}

#[test]
fn real_zip_recognizes_qualified_images_and_reports_missing_files() {
    let dir = Fixture::new();
    let path = dir.write(
        "Editor.msix",
        msix(&package("1.10.0.0", "x64", "internetClient")),
    );
    let s = inspect(&path).unwrap();
    assert_eq!(s.root.id.publisher, "CN=Example & Co");
    assert!(
        s.root
            .capabilities
            .contains("restricted:Capability / runFullTrust")
    );
    assert_eq!(
        s.root
            .references
            .iter()
            .filter(|r| matches!(r.evidence, Evidence::Variant(_)))
            .count(),
        2
    );
    assert_eq!(s.count(Level::Error), 1);
    assert!(s.findings[0].problem.contains("Large.png"));
    assert_eq!(s.root.references[1].evidence, Evidence::Exact);
}

#[test]
fn bundle_walks_stored_and_deflated_children_and_resolves_resource_split() {
    let dir = Fixture::new();
    let x64 = msix(&package("1.1.0.0", "x64", "internetClient"));
    let arm = msix(&package("1.1.0.0", "arm64", "privateNetworkClientServer"));
    let resource = r#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">
        <Identity Name="Example.Editor" Publisher="CN=Example &amp; Co" Version="1.1.0.0" ResourceId="scale-200"/>
        <Properties><DisplayName>Editor</DisplayName><PublisherDisplayName>Example</PublisherDisplayName>
        <ResourcePackage>true</ResourcePackage><Logo>Assets\Large.png</Logo></Properties>
        <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0"/></Dependencies>
        </Package>"#;
    let resources = archive(
        &[
            ("AppxManifest.xml", resource.as_bytes()),
            ("Assets/Large.scale-200.png", b"image"),
        ],
        CompressionMethod::Stored,
    );
    for method in [CompressionMethod::Stored, CompressionMethod::Deflated] {
        let bytes = archive(
            &[
                ("AppxMetadata/AppxBundleManifest.xml", bundle().as_bytes()),
                ("Editor.x64.msix", &x64),
                ("Editor.arm64.appx", &arm),
                ("resources.msix", &resources),
            ],
            method,
        );
        let s = inspect(&dir.write("Editor.msixbundle", bytes)).unwrap();
        assert_eq!(s.children.len(), 3, "{:?}", s.findings);
        assert_eq!(s.count(Level::Error), 0, "{:?}", s.findings);
        assert_eq!(
            s.architectures().into_iter().collect::<Vec<_>>(),
            ["arm64", "x64"]
        );
        assert!(
            s.children[1]
                .capabilities
                .contains("Capability / privateNetworkClientServer")
        );
        assert!(matches!(
            s.children[0].references[3].evidence,
            Evidence::Resource(_)
        ));
    }
}

#[test]
fn broken_bundle_members_are_isolated_and_identity_mismatch_is_visible() {
    let dir = Fixture::new();
    let wrong =
        package("2.0.0.0", "x86", "internetClient").replace("Example.Editor", "Example.Viewer");
    let bytes = archive(
        &[
            ("AppxMetadata/AppxBundleManifest.xml", bundle().as_bytes()),
            ("Editor.x64.msix", &msix(&wrong)),
            ("Editor.arm64.appx", b"not a package"),
        ],
        CompressionMethod::Stored,
    );
    let s = inspect(&dir.write("Editor.appxbundle", bytes)).unwrap();
    assert_eq!(s.children.len(), 1);
    for problem in [
        "Bundle Name",
        "Bundle Version",
        "Bundle Architecture",
        "Missing inner package",
        "Cannot inspect Editor.arm64.appx",
    ] {
        assert!(
            s.findings.iter().any(|f| f.problem.contains(problem)),
            "{problem}: {:?}",
            s.findings
        );
    }
}

#[test]
fn loose_manifest_is_scoped_and_folder_opt_in_checks_siblings() {
    let dir = Fixture::new();
    let text = package("1.0.0.0", "arm64", "internetClient").replace("utf-8", "utf-16");
    let utf16: Vec<u8> = std::iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let file = dir.write("AppxManifest.xml", utf16);
    fs::create_dir(dir.0.join("bin")).unwrap();
    dir.write("bin\\Editor.exe", b"fixture");
    let xml = inspect(&file).unwrap();
    assert!(
        xml.root
            .references
            .iter()
            .all(|r| r.evidence == Evidence::Unchecked)
    );
    let folder = inspect(&dir.0).unwrap();
    assert_eq!(folder.root.references[1].evidence, Evidence::Exact);
    assert_eq!(folder.count(Level::Error), 3);
}

#[test]
fn numeric_comparison_reports_access_changes_and_protects_existing_reports() {
    let dir = Fixture::new();
    let old = Arc::new(
        inspect(&dir.write(
            "before.appx",
            msix(&package("1.9.0.0", "x64", "internetClient")),
        ))
        .unwrap(),
    );
    let new = Arc::new(
        inspect(&dir.write(
            "after.msix",
            msix(&package("1.10.0.0", "x64", "privateNetworkClientServer")),
        ))
        .unwrap(),
    );
    let review = ReviewSet::new(new.clone(), Some(old.clone()));
    assert!(review.report.contains("Version increased"));
    assert!(
        review
            .report
            .contains("Removed: x64  /  Capability / internetClient")
    );
    assert!(
        review
            .report
            .contains("Added: x64  /  Capability / privateNetworkClientServer")
    );
    let file = dir.0.join("review.txt");
    review.export(&file).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), review.report);
    let downgrade = ReviewSet::new(old, Some(new));
    assert!(downgrade.report.contains("Version decreased"));
    assert!(downgrade.export(&file).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), review.report);
}

#[test]
fn standalone_bundle_comparison_tracks_declared_targets_and_package_versions() {
    let dir = Fixture::new();
    let before = inspect(&dir.write("before.xml", bundle())).unwrap();
    let after = bundle()
        .replace("1.1.0.0", "1.0.9.0")
        .replace("arm64", "x86")
        .replace("scale-200", "scale-400");
    let after = inspect(&dir.write("after.xml", after)).unwrap();
    let report = ReviewSet::new(Arc::new(after), Some(Arc::new(before))).report;
    assert!(report.contains("Declared application / x64: Version 1.1.0.0 → 1.0.9.0"));
    assert!(report.contains("Application architecture: Removed: arm64"));
    assert!(report.contains("Resource package: Added: resource / neutral / scale-400"));
    assert!(report.contains("Not all bundle members were inspected"));
}

#[test]
fn fixing_a_missing_asset_is_visible_even_when_the_manifest_path_stays_the_same() {
    let dir = Fixture::new();
    let xml = package("1.0.0.0", "x64", "internetClient");
    let before = inspect(&dir.write("previous.msix", msix(&xml))).unwrap();
    let data = archive(
        &[
            ("AppxManifest.xml", xml.as_bytes()),
            ("Assets/Large.png", b"image"),
        ],
        CompressionMethod::Deflated,
    );
    let after = inspect(&dir.write("current.msix", data)).unwrap();
    let review = ReviewSet::new(Arc::new(after), Some(Arc::new(before)));
    assert!(
        review
            .changes
            .iter()
            .any(|finding| finding.problem.contains("Previously missing")
                && finding.problem.contains("Large.png"))
    );
    assert!(
        review
            .changes
            .iter()
            .any(|finding| finding.level == Level::Error && finding.problem.contains("Editor.exe"))
    );
}

#[test]
fn malformed_obvious_errors_and_unbounded_inputs_are_not_accepted_as_valid() {
    let dir = Fixture::new();
    let bad = package("1.2.65536.4", "other", "").replace("bin\\Editor.exe", "..\\remote.exe");
    let m = manifest::parse(bad.as_bytes(), "bad.xml").unwrap();
    for message in [
        "Identity.Version",
        "ProcessorArchitecture",
        "without Name",
        "invalid path",
    ] {
        assert!(m.findings.iter().any(|f| f.problem.contains(message)));
    }
    assert!(manifest::parse(b"<Package><Identity></Package>", "bad.xml").is_err());
    assert!(
        manifest::parse(
            br#"<!DOCTYPE Package [<!ENTITY v "1.0.0.0">]><Package/>"#,
            "bad.xml"
        )
        .is_err()
    );
    let huge = vec![b'x'; 2 * 1024 * 1024 + 1];
    assert!(inspect(&dir.write("huge.xml", &huge)).is_err());
    let zip = archive(&[("AppxManifest.xml", &huge)], CompressionMethod::Deflated);
    assert!(inspect(&dir.write("huge.appx", zip)).is_err());
    let zip = archive(
        &[("readme.txt", b"not a package")],
        CompressionMethod::Stored,
    );
    assert!(inspect(&dir.write("missing.msix", zip)).is_err());
}
