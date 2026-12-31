using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using System.Text.Json;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed class CheckList(bool comparison)
    {
        public bool Comparison { get; } = comparison;
        public StackPanel Summary { get; } = new() { Spacing = 12 };
        public StackPanel Rows { get; } = new() { Spacing = 9 };
        public StackPanel Filters { get; } = new() { Spacing = 10, Visibility = Visibility.Collapsed };
        public TextBox Query { get; } = new() { PlaceholderText = "Find a check, package or action" };
        public ComboBox Level { get; } = new() { Items = { "All levels", "Error", "Review", "Note" }, SelectedIndex = 0 };
        public ComboBox Scope { get; } = new() { Items = { "Changes", "Baseline checks" }, SelectedIndex = 0 };
        public TextBlock Counts { get; } = Caption("");
        public int Revision { get; set; }
    }

    private readonly CheckList current = new(false), comparison = new(true);
    private readonly ComboBox source = new(), manifest = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly Grid selectors = new() { ColumnSpacing = 10 };
    private readonly StackPanel inventory = new() { Spacing = 10 };
    private readonly StackPanel references = new() { Spacing = 8 };
    private readonly TextBox assetFilter = new() { PlaceholderText = "Filter paths, fields or file status" };
    private readonly ComboBox fileStatus = new() { Items = { "All statuses", "Present", "Qualified", "Resource pack", "Missing", "Invalid", "Unchecked", "Indirect" }, SelectedIndex = 0 };
    private readonly TextBox memberFilter = new() { PlaceholderText = "Find a bundle member, target or version" };
    private readonly CheckBox missingOnly = new() { Content = "Not inspected only" };
    private readonly StackPanel members = new() { Spacing = 8 };
    private readonly StackPanel memberFilters = new(), fileFilters = new();
    private readonly TextBox fileName = new() { Text = "release-review.txt", MaxLength = 180 };
    private readonly StackPanel reportActions = new();
    private readonly StackPanel report = new() { Spacing = 10 };
    private readonly List<ProgressBar> progress = [];
    private JsonElement review, package;
    private bool updating, busy;
    private int inventoryRevision, reportRevision;
    private int view;
    private bool HasCurrent => review.ValueKind == JsonValueKind.Object;
    private bool HasBaseline => HasCurrent && review.GetProperty("baseline").ValueKind == JsonValueKind.Object;

    private static TextBlock Note(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    private static StackPanel Line(params UIElement[] items)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private FrameworkElement PageContent(params UIElement[] items)
    {
        var bar = new ProgressBar { Visibility = Visibility.Collapsed };
        progress.Add(bar);
        var panel = new StackPanel { Spacing = 12, Children = { bar } };
        foreach (var item in items) panel.Children.Add(item);
        return new ScrollViewer { Content = panel };
    }

    private void BuildPages()
    {
        ReceivePathsAsync = paths => ReviewPackagesAsync(paths);
        CanClosePreviewAsync = () =>
        {
            if (busy) Notify("Wait for the current package operation to finish.");
            return Task.FromResult(!busy);
        };
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(() => PickAsync(false, false)));
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, async () => await GuardAsync(() => PickAsync(true, false)));
        AddAccelerator(VirtualKey.R, VirtualKeyModifiers.Control, async () =>
        {
            if (HasCurrent) await GuardAsync(() => UpdateAsync(new { op = "refresh" }, view == 2 && HasBaseline));
        });
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, async () =>
        {
            if (HasCurrent) await GuardAsync(SaveAsync);
        });
        TextBox? VisibleFilter() => view switch
        {
            0 when HasCurrent => current.Query,
            1 when package.ValueKind == JsonValueKind.Object => package.GetProperty("bundle").GetBoolean() ? memberFilter : assetFilter,
            2 when HasBaseline => comparison.Query,
            _ => null
        };
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            var field = VisibleFilter();
            field?.Focus(FocusState.Keyboard);
            field?.SelectAll();
        });
        AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, () =>
        {
            if (VisibleFilter() is TextBox field) field.Text = "";
        });
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!busy && args.DataView.Contains(StandardDataFormats.StorageItems))
                args.AcceptedOperation = DataPackageOperation.Copy;
        };
        Root.Drop += async (_, args) =>
        {
            if (busy || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var deferral = args.GetDeferral();
            try
            {
                await GuardAsync(async () =>
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    if (items.Count is < 1 or > 2) throw new InvalidOperationException("Drop one current package or two inputs, baseline first.");
                    await ReviewPackagesAsync(items.Select(item => item.Path).ToArray());
                });
            }
            finally { deferral.Complete(); }
        };
        AddPage("Review", "\uE9D5", ChecksPage(current), () => { view = 0; return Task.CompletedTask; }, Line(
            ActionButton("Open current", () => PickAsync(false, false), true),
            ActionButton("Open folder", () => PickAsync(false, true))));
        AutomationProperties.SetName(source, "Inventory input");
        AutomationProperties.SetName(manifest, "Inspected manifest");
        AutomationProperties.SetName(assetFilter, "Filter file references");
        AutomationProperties.SetName(fileStatus, "File evidence");
        AutomationProperties.SetName(memberFilter, "Filter declared packages");
        selectors.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        selectors.ColumnDefinitions.Add(new());
        selectors.Children.Add(source);
        Grid.SetColumn(manifest, 1);
        selectors.Children.Add(manifest);
        source.SelectionChanged += async (_, _) => { if (!updating) await GuardAsync(() => InventoryAsync(true)); };
        manifest.SelectionChanged += async (_, _) => { if (!updating) await GuardAsync(() => InventoryAsync(false)); };
        assetFilter.TextChanged += (_, _) => { if (!updating) RenderReferences(0); };
        fileStatus.SelectionChanged += (_, _) => { if (!updating) RenderReferences(0); };
        memberFilter.TextChanged += (_, _) => { if (!updating) RenderMembers(0); };
        missingOnly.Checked += (_, _) => { if (!updating) RenderMembers(0); };
        missingOnly.Unchecked += (_, _) => { if (!updating) RenderMembers(0); };
        memberFilters.Children.Add(Row(new Grid(), memberFilter, missingOnly));
        fileFilters.Children.Add(Row(fileStatus, assetFilter, ActionButton("Reset", () =>
        {
            assetFilter.Text = "";
            fileStatus.SelectedIndex = 0;
            return Task.CompletedTask;
        })));
        AddPage("Inventory", "\uE8B7", PageContent(inventory), () =>
        {
            view = 1;
            return package.ValueKind == JsonValueKind.Object ? Task.CompletedTask : InventoryAsync(true);
        });
        AddPage("Compare", "\uE8AB", ChecksPage(comparison), () => { view = 2; return Task.CompletedTask; }, Line(
            ActionButton("Baseline file", () => PickAsync(true, false), true),
            ActionButton("Baseline folder", () => PickAsync(true, true))));
        AutomationProperties.SetName(fileName, "New text report file name");
        reportActions.Children.Add(Row(ActionButton("Copy all", async () =>
        {
            var all = await CallAsync(new { op = "report", full = true });
            await CopyAsync(all.GetProperty("text").ToString());
        }), fileName, ActionButton("Save in folder", SaveAsync, true)));
        AddPage("Report", "\uE9F9", PageContent(report), () => { view = 3; return ReportAsync(0); });
        Intro(current);
        Intro(comparison);
    }

    private FrameworkElement ChecksPage(CheckList page)
    {
        AutomationProperties.SetName(page.Query, "Search findings");
        AutomationProperties.SetName(page.Level, "Severity");
        if (page.Comparison)
        {
            AutomationProperties.SetName(page.Scope, "Review changes or baseline checks");
            page.Scope.SelectionChanged += async (_, _) =>
            {
                if (!updating) await GuardAsync(() => FindingsAsync(page, 0));
            };
            page.Filters.Children.Add(Line(page.Scope, page.Counts));
        }
        else page.Filters.Children.Add(page.Counts);
        page.Query.TextChanged += async (_, _) =>
        {
            if (updating) return;
            int revision = ++page.Revision;
            await Task.Delay(160);
            if (revision == page.Revision) await GuardAsync(() => FindingsAsync(page, 0));
        };
        page.Level.SelectionChanged += async (_, _) =>
        {
            if (!updating) await GuardAsync(() => FindingsAsync(page, 0));
        };
        page.Filters.Children.Add(Row(page.Level, page.Query, ActionButton("Reset", async () =>
        {
            Reset(page);
            await FindingsAsync(page, 0);
        })));
        return PageContent(page.Summary, page.Filters, page.Rows);
    }

    private void Intro(CheckList page)
    {
        page.Summary.Children.Clear();
        page.Summary.Children.Add(Card(new StackPanel { Spacing = 12, Children =
        {
            new FontIcon { Glyph = "\uE7B8", FontSize = 34, HorizontalAlignment = HorizontalAlignment.Left },
            Heading(page.Comparison ? "Compare two builds" : "Review a Windows package"),
            Note(page.Comparison ? "Open the current build first, then choose an older file or folder to compare versions, identity, capabilities and targets."
                : "Inspect MSIX, APPX, bundles and manifests locally. Loose XML checks declarations only. To check file references, explicitly open a package staging folder."),
            Note("Drop one package to review it or two to compare them (baseline first). Folder inspection requires confirmation."),
            ActionButton("Choose current file", () => PickAsync(false, false), true),
            Note("Nothing is installed, signed or uploaded. These checks do not verify certificates or replace certification.")
        }}));
    }

    private async Task PickAsync(bool baseline, bool folder)
    {
        if (busy) return;
        if (baseline && !HasCurrent) { Notify("Choose the current package on Review first."); return; }
        var path = folder ? await OpenFolderAsync() :
            await OpenFileAsync(".msix", ".appx", ".msixbundle", ".appxbundle", ".xml", ".appxmanifest", ".msixmanifest");
        if (path == null) return;
        await ReviewPackagesAsync([path], baseline, folder);
    }

    private async Task ReviewPackagesAsync(string[] paths, bool baseline = false, bool? expectedFolder = null)
    {
        if (busy) throw new InvalidOperationException("Wait for the package operation to finish, then try again.");
        bool[] folders;
        Working(true);
        try
        {
            var validated = await CallAsync(new { op = "selection", paths });
            folders = validated.EnumerateArray().Select(value => value.GetBoolean()).ToArray();
            if (expectedFolder.HasValue && folders[0] != expectedFolder.Value)
                throw new InvalidOperationException("The selected input changed. Choose it again.");
            if (folders.Any(f => f))
            {
                var detail = string.Join("\n", paths.Select((path, i) =>
                    $"{(baseline || paths.Length == 2 && i == 0 ? "Baseline" : "Current")}   ·   {(folders[i] ? "Folder" : "File")}\n{path}"));
                if (!await ConfirmAsync("Inspect unpacked packages?",
                    detail + "\n\nRelease will enumerate the indicated staging folders to check file references and inner packages. Links and junctions are skipped. Loose manifests are read alone.",
                    "Inspect")) return;
            }
        }
        finally { Working(false); }
        var paired = paths.Length == 2;
        await UpdateAsync(new
        {
            op = baseline ? "baseline" : "open", path = paths[^1], folder = folders[^1],
            older = paired ? paths[0] : null, olderFolder = paired && folders[0]
        }, baseline || paired);
    }

    private void Working(bool value)
    {
        busy = value;
        foreach (var bar in progress)
        {
            bar.IsIndeterminate = value;
            bar.Visibility = ShowIf(value);
        }
    }

    private void Reset(CheckList page)
    {
        updating = true;
        page.Revision++;
        page.Query.Text = "";
        page.Level.SelectedIndex = 0;
        page.Rows.Children.Clear();
        updating = false;
    }

    private async Task UpdateAsync(object request, bool compare)
    {
        if (busy) { Notify("A package operation is in progress."); return; }
        Working(true);
        try
        {
            review = await CallAsync(request);
            inventoryRevision++;
            reportRevision++;
            package = default;
            Reset(current);
            Reset(comparison);
            updating = true;
            comparison.Scope.SelectedIndex = 0;
            updating = false;
            current.Summary.Children.Clear();
            current.Summary.Children.Add(Summary("Current", review.GetProperty("current")));
            current.Summary.Children.Add(Line(
                ActionButton("Inventory", () => OpenInventoryAsync(false)),
                ActionButton("Compare", () => { GoTo(2); return Task.CompletedTask; }),
                ActionButton("Re-read inputs", () => UpdateAsync(new { op = "refresh" }, false))));
            current.Filters.Visibility = Visibility.Visible;
            comparison.Filters.Visibility = ShowIf(HasBaseline);
            comparison.Summary.Children.Clear();
            if (HasBaseline)
            {
                var pair = new Grid { ColumnSpacing = 10 };
                pair.ColumnDefinitions.Add(new());
                pair.ColumnDefinitions.Add(new());
                pair.Children.Add(Summary("Baseline", review.GetProperty("baseline")));
                var now = Summary("Current", review.GetProperty("current"));
                Grid.SetColumn(now, 1);
                pair.Children.Add(now);
                comparison.Summary.Children.Add(pair);
                comparison.Summary.Children.Add(Line(
                    ActionButton("Swap inputs", () => UpdateAsync(new { op = "swap" }, true)),
                    ActionButton("Clear baseline", () => UpdateAsync(new { op = "clear" }, false)),
                    ActionButton("Baseline inventory", () => OpenInventoryAsync(true))));
            }
            else
            {
                comparison.Summary.Children.Add(Summary("Current", review.GetProperty("current")));
                comparison.Summary.Children.Add(Card(Note("Choose an older baseline file or staging folder above. Comparisons use numeric version ordering and align architectures and resource IDs.")));
            }
            updating = true;
            source.Items.Clear();
            source.Items.Add("Current");
            if (HasBaseline) source.Items.Add("Baseline");
            source.SelectedIndex = 0;
            updating = false;
            GoTo(compare ? 2 : 0);
            await FindingsAsync(current, 0);
            if (HasBaseline) await FindingsAsync(comparison, 0);
        }
        finally { Working(false); }
    }

    private static Border Summary(string caption, JsonElement input)
    {
        string Get(string name) => input.GetProperty(name).ToString();
        var title = Heading($"{caption}  ·  {Get("version")}");
        title.TextWrapping = TextWrapping.Wrap;
        var architectures = Joined(input, "architectures");
        var summary = new StackPanel { Spacing = 7, Children =
        {
            title, Note($"{Get("name")}  ·  {Get("publisher")}"),
            Note($"{Get("scope")}  ·  {architectures}"), Note(Get("path")),
            Note($"{Get("errors")} errors   ·   {Get("reviews")} for review   ·   {Get("notes")} notes")
        }};
        if (input.GetProperty("bytes").ValueKind == JsonValueKind.Number)
            summary.Children.Add(Caption($"{input.GetProperty("bytes").GetInt64():N0} bytes"));
        if (input.GetProperty("bundle").GetBoolean())
        {
            summary.Children.Add(Note($"Inspected {Get("inspected")} of {Get("declared")} declared packages"));
            if (input.GetProperty("inspected").GetInt32() < input.GetProperty("declared").GetInt32())
                summary.Children.Add(Note("Incomplete coverage. Check missing or unreadable members in Inventory."));
        }
        return Card(summary);
    }

    private static string Joined(JsonElement input, string key) =>
        string.Join("  ·  ", input.GetProperty(key).EnumerateArray().Select(x => x.ToString()));

    private Grid Pager(int count, int page, int pages, Func<int, Task> select, string? description = null)
    {
        var back = ActionButton("Previous", () => select(page - 1));
        var next = ActionButton("Next", () => select(page + 1));
        back.Visibility = ShowIf(page > 0);
        next.Visibility = ShowIf(page + 1 < pages);
        var status = Caption((description ?? $"{count} results") + (pages > 1 ? $"  ·  Page {page + 1} of {pages}" : ""));
        status.VerticalAlignment = VerticalAlignment.Center;
        return Row(back, status, next);
    }

    private async Task FindingsAsync(CheckList page, int index)
    {
        if (!HasCurrent || (page.Comparison && !HasBaseline)) return;
        int revision = ++page.Revision;
        var data = await CallAsync(new
        {
            op = "findings", compare = page.Comparison, baseline = page.Comparison && page.Scope.SelectedIndex == 1,
            query = page.Query.Text, page = index,
            level = page.Level.SelectedIndex > 0 ? page.Level.SelectedItem.ToString() : ""
        });
        if (revision != page.Revision) return;
        var rows = page.Rows.Children;
        rows.Clear();
        page.Counts.Text = $"{data.GetProperty("errors")} errors  ·  {data.GetProperty("reviews")} for review  ·  {data.GetProperty("notes")} notes";
        var count = data.GetProperty("count").GetInt32();
        if (count == 0)
        {
            rows.Add(Card(Note(page.Query.Text.Length > 0 || page.Level.SelectedIndex != 0
                ? "No matches. Reset the filter to see all findings."
                : page.Comparison && page.Scope.SelectedIndex == 0 ? "No changes found by these checks. Check both inventories for coverage."
                : "No findings from these checks. This does not replace installation testing or certification.")));
            return;
        }
        rows.Add(Pager(count, data.GetProperty("page").GetInt32(), data.GetProperty("pages").GetInt32(),
            i => FindingsAsync(page, i)));
        foreach (var item in data.GetProperty("items").EnumerateArray())
        {
            var level = item.GetProperty("level").ToString();
            var location = item.GetProperty("location").ToString();
            var problem = item.GetProperty("problem").ToString();
            var action = item.GetProperty("action").ToString();
            var glyph = new FontIcon { Glyph = level switch { "Error" => "\uEA39", "Review" => "\uE7BA", _ => "\uE946" } };
            var buttons = Line(ActionButton("Copy check", () => CopyAsync($"{level}   ·   {location}\n{problem}\nNext: {action}")));
            if (item.GetProperty("manifest").ValueKind == JsonValueKind.Number)
            {
                int manifestIndex = item.GetProperty("manifest").GetInt32();
                buttons.Children.Add(ActionButton("Inspect package", () => OpenInventoryAsync(page.Comparison, manifestIndex)));
            }
            rows.Add(Card(new StackPanel { Spacing = 6, Children =
            {
                Row(glyph, Label(level), buttons),
                Note(location), Note(problem), Note($"Next: {action}")
            }}));
        }
    }

    private async Task OpenInventoryAsync(bool baseline, int index = 0)
    {
        if (busy) return;
        updating = true;
        source.SelectedIndex = baseline ? 1 : 0;
        updating = false;
        await InventoryAsync(true, index);
        if (package.ValueKind != JsonValueKind.Object) return;
        GoTo(1);
    }

    private async Task InventoryAsync(bool reset, int index = 0)
    {
        if (!HasCurrent)
        {
            inventory.Children.Clear();
            inventory.Children.Add(Card(ActionButton("Choose current file", () => PickAsync(false, false), true)));
            return;
        }
        bool baseline = source.SelectedIndex == 1;
        if (reset)
        {
            updating = true;
            manifest.Items.Clear();
            foreach (var item in review.GetProperty(baseline ? "baseline" : "current").GetProperty("manifests").EnumerateArray())
                manifest.Items.Add(item.ToString());
            manifest.SelectedIndex = index;
            updating = false;
        }
        if (manifest.SelectedIndex < 0) return;
        int revision = ++inventoryRevision;
        var data = await CallAsync(new { op = "inventory", baseline, index = manifest.SelectedIndex });
        if (revision != inventoryRevision) return;
        package = data;
        inventory.Children.Clear();
        inventory.Children.Add(selectors);
        string Field(string key) => package.GetProperty(key).ToString();
        var identity = new StackPanel { Spacing = 7, Children =
        {
            Heading("Package identity"), Note(Field("location")), Note($"{Field("name")}  ·  {Field("version")}  ·  {Field("target")}"),
            Note($"Publisher: {Field("publisher")}")
        }};
        foreach (var (key, label) in new[] { ("display", "Display name"), ("architecture", "Architecture"), ("resource", "Resource ID") })
            if (Field(key).Length > 0) identity.Children.Add(Note($"{label}: {Field(key)}"));
        foreach (var (key, label) in new[] { ("applications", "Applications"), ("devices", "Device families") })
        {
            var value = Joined(package, key);
            if (value.Length > 0) identity.Children.Add(Note($"{label}: {value}"));
        }
        inventory.Children.Add(Card(identity));
        if (package.GetProperty("bundle").GetBoolean())
        {
            inventory.Children.Add(Heading($"Declared packages   ·   {package.GetProperty("members").GetArrayLength()}"));
            updating = true;
            memberFilter.Text = "";
            missingOnly.IsChecked = false;
            updating = false;
            inventory.Children.Add(memberFilters);
            inventory.Children.Add(members);
            RenderMembers(0);
        }
        else
        {
            var capabilities = package.GetProperty("capabilities").EnumerateArray().Select(c => c.ToString()).ToArray();
            if (capabilities.Length > 0)
            {
                var list = new ListView { MaxHeight = 180, ItemsSource = capabilities };
                AutomationProperties.SetName(list, "Declared capabilities and scopes");
                inventory.Children.Add(new Expander { Header = $"Capabilities and device scopes   ·   {capabilities.Length}",
                    Content = list, HorizontalAlignment = HorizontalAlignment.Stretch, IsExpanded = true });
            }
            else inventory.Children.Add(Caption("No capabilities declared."));
            inventory.Children.Add(Heading("Referenced files"));
            inventory.Children.Add(fileFilters);
            inventory.Children.Add(references);
            updating = true;
            assetFilter.Text = "";
            fileStatus.SelectedIndex = 0;
            updating = false;
            RenderReferences(0);
        }
    }

    private void RenderMembers(int page)
    {
        if (package.ValueKind != JsonValueKind.Object || !package.GetProperty("bundle").GetBoolean()) return;
        const int size = 24;
        var matches = package.GetProperty("members").EnumerateArray().Where(entry =>
            (missingOnly.IsChecked != true || entry.GetProperty("index").ValueKind == JsonValueKind.Null) &&
            new[] { "file", "kind", "architecture", "version", "resource" }.Any(key => entry.GetProperty(key).ToString()
                .Contains(memberFilter.Text.Trim(), StringComparison.OrdinalIgnoreCase))).ToArray();
        members.Children.Clear();
        if (matches.Length == 0) { members.Children.Add(Caption("No matching declared packages.")); return; }
        members.Children.Add(Pager(matches.Length, page, (matches.Length + size - 1) / size, i =>
        {
            RenderMembers(i);
            return Task.CompletedTask;
        }));
        foreach (var entry in matches.Skip(page * size).Take(size))
        {
            string Get(string key) => entry.GetProperty(key).ToString();
            var details = $"{Get("file")}\n{Get("architecture")}  ·  {Get("kind")}  ·  {Get("version")}  {Get("resource")}";
            if (Get("size").Length != 0) details += $"\n{Get("size")} bytes";
            if (Get("offset").Length != 0) details += $"   ·   Offset {Get("offset")}";
            var index = entry.GetProperty("index");
            FrameworkElement inspect = index.ValueKind == JsonValueKind.Number
                ? ActionButton("Inspect", () => { manifest.SelectedIndex = index.GetInt32(); return Task.CompletedTask; })
                : Caption("Not inspected");
            members.Children.Add(Card(Row(new FontIcon { Glyph = "\uE7B8" }, Note(details), inspect)));
        }
    }

    private void RenderReferences(int page)
    {
        if (package.ValueKind != JsonValueKind.Object) return;
        const int size = 24;
        var items = package.GetProperty("references").EnumerateArray()
            .Where(r => fileStatus.SelectedIndex <= 0 || r.GetProperty("status").ToString() == fileStatus.SelectedItem.ToString()).Select(r =>
            $"[{r.GetProperty("status")}] {r.GetProperty("field")}: {r.GetProperty("path")}\n{r.GetProperty("evidence")}")
            .Where(t => t.Contains(assetFilter.Text.Trim(), StringComparison.OrdinalIgnoreCase)).ToArray();
        references.Children.Clear();
        if (items.Length == 0) { references.Children.Add(Note("No matching file references.")); return; }
        references.Children.Add(Pager(items.Length, page, (items.Length + size - 1) / size, i =>
        {
            RenderReferences(i);
            return Task.CompletedTask;
        }));
        foreach (var text in items.Skip(page * size).Take(size))
            references.Children.Add(Card(Row(new Grid(), Note(text), ActionButton("Copy evidence", () => CopyAsync(text)))));
    }

    private Task CopyAsync(string text)
    {
        var data = new DataPackage();
        data.SetText(text);
        if (!Clipboard.SetContentWithOptions(data, new ClipboardContentOptions { IsAllowedInHistory = false, IsRoamable = false }))
            throw new InvalidOperationException("Could not set the clipboard. Try again.");
        Notify("Copied to the clipboard.", InfoBarSeverity.Success);
        return Task.CompletedTask;
    }

    private async Task ReportAsync(int page)
    {
        int revision = ++reportRevision;
        report.Children.Clear();
        if (!HasCurrent)
        {
            report.Children.Add(Card(ActionButton("Choose current file", () => PickAsync(false, false), true)));
            return;
        }
        var data = await CallAsync(new { op = "report", page });
        if (revision != reportRevision) return;
        report.Children.Add(Note("The full report includes both inventories when comparing, regardless of filters. Check publisher and file names before sharing."));
        report.Children.Add(reportActions);
        report.Children.Add(Pager(0, data.GetProperty("page").GetInt32(), data.GetProperty("pages").GetInt32(),
            ReportAsync, $"{data.GetProperty("bytes").GetInt64():N0} bytes   ·   UTF-8"));
        var preview = Note(data.GetProperty("text").ToString());
        preview.FontFamily = new FontFamily("Consolas");
        report.Children.Add(Card(preview));
    }

    private async Task SaveAsync()
    {
        if (busy) return;
        Working(true);
        try
        {
            var path = await OpenFolderAsync();
            if (path == null) return;
            var saved = await CallAsync(new { op = "save", path, name = fileName.Text });
            Notify($"Saved {saved}", InfoBarSeverity.Success);
        }
        finally { Working(false); }
    }
}
