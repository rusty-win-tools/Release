<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Release: Inspect and compare Windows application packages"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Release</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Release/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Release/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Release/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Release/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#review-a-build">Review a build</a> &middot; <a href="#build-and-test">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Release/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Review a Windows app package before distributing it. Release reads the ZIP directory and XML manifests locally, including the declared packages in a bundle. It never installs, launches, edits, signs or uploads a package.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Release/releases/latest/download/Release-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Release/releases/latest/download/Release-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Release/releases/latest/download/Release-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Release/releases/latest/download/Release-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Release** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Release.exe`. Keep `rusty-release-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Release.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Release-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Release/releases/latest/download/SHA256SUMS.txt) from the same release.

No packaging tools or account are needed.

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
- Inputs stay in memory for the session. The window lock, optional update settings and appearance preferences are kept under `%LOCALAPPDATA%\Rusty\Release.WinUI`. Reports contain file names, publisher information and declared paths; review them before sharing. Clipboard and file export are explicit actions.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Release.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyRelease.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Release.exe` in the build output. Keep `rusty-release-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build and test

Use stable Rust for Windows MSVC, Visual Studio C++ Build Tools and a Windows SDK with the resource compiler. Dependencies include the vendored `pulse_ui` (eframe/egui), `rfd` for Windows dialogs, `zip` and `roxmltree`.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

The tests generate isolated package, bundle, resource-split and loose-manifest fixtures, exercise comparisons and report output, then remove the fixtures.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
