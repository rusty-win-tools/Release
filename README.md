![Rusty Release](docs/images/banner.svg)

# Release

Review a Windows app package before distributing it. Release reads the ZIP directory and XML manifests locally, including the declared packages in a bundle. It never installs, launches, edits, signs or uploads a package.

[Download the latest Windows build](https://github.com/rusty-win-tools/Release/releases/latest) for x64 or ARM64. Extract the archive and run `Release.exe`. No packaging tools or account are needed.

## Review a build

1. Drop a `.msix`, `.appx`, `.msixbundle` or `.appxbundle` onto the window, or select **Open current**. **Review** shows the identity, version, declared application architectures, errors and items to review. Search by package, check or action.
2. In **Inventory**, select a package from the bundle table or list. Check its publisher, application IDs, device families, capabilities and file references. Hover for full paths; click a file row to copy the evidence.
3. Choose **Baseline** and select an older build, or drop two inputs together (baseline first, current second). Verify the labels and use **Swap inputs** if necessary. **Compare** shows numeric version direction, identity changes and per-target differences, including added and removed capabilities. Loading another current build keeps the baseline until you clear it.
4. **Report** previews a UTF-8 text report. Copy or save the complete review, including both inventories and action items. Filters affect the screen, not the report. Choose a new file name; exports never replace existing files.

You can also open a single `.xml`, `.appxmanifest` or `.msixmanifest`. Only that document is read: sibling files, links and inner packages are **not** assumed available. For file checks choose **Open unpacked folder** explicitly and select the root containing `AppxManifest.xml` or `AppxMetadata\AppxBundleManifest.xml`. For an unpacked flat bundle, include the named child archives in that folder. Folder mode enumerates the selected tree, skipping reparse points; choose only a package staging directory.

| Shortcut | Action |
| --- | --- |
| Ctrl+O / Ctrl+Shift+O | Open current / choose baseline |
| Ctrl+R | Re-read the selected inputs after rebuilding |
| Ctrl+F / Esc | Focus / clear the visible filter |
| Ctrl+S | Export report |
| Ctrl+B | Toggle the sidebar; the theme control is at the bottom |

## Interpretation and limits

- This is a preflight review, **not** a certification result. It does not validate signatures, certificates, block maps, full schemas, binary architectures, image pixels or installation behavior. Architecture comes from declarations. Resource-qualified and resource-pack file names are candidate matches, not proof of runtime resource resolution. External and indirect references are not fetched.
- Package-relative paths ignore case and separator differences. Release checks common logo, image, executable and start-page declarations. Missing references may require the complete bundle or a packaging-specific review. Compare uses architecture and resource ID to align targets; inspect the inventories when multiple packages share the same target. A missing or unreadable inner package leaves comparison coverage incomplete.
- Supports ordinary stored/deflated ZIP and ZIP64 packages, UTF-8 and BOM-marked UTF-16 XML. No encrypted packages, DTDs or nested bundles. Stored inner packages are read by seeking; deflated inner packages are expanded in memory up to 128 MiB each and 256 MiB combined. Large releases should use standard stored bundle entries.
- Per input: up to 512 declared members, 100,000 directory entries, 32 MiB of directory metadata, 512 MiB of counted ZIP reads, 2 MiB XML per manifest and 16 MiB XML combined. Additional limits on XML nodes, field lengths, manifest records, findings and directory depth keep unusual inputs bounded. Failed opens leave the previous review visible.
- Inputs stay in memory for the session. Only the window lock and appearance preferences are kept under `%LOCALAPPDATA%\Release`. Reports contain file names, publisher information and declared paths; review them before sharing. Clipboard and file export are explicit actions.

## Build and test

Use stable Rust for Windows MSVC, Visual Studio C++ Build Tools and a Windows SDK with the resource compiler. Dependencies include the vendored `pulse_ui` (eframe/egui), `rfd` for Windows dialogs, `zip` and `roxmltree`.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

The tests generate isolated package, bundle, resource-split and loose-manifest fixtures, exercise comparisons and report output, then remove the fixtures.
