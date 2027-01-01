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
        public StackPanel Rows { get; } = new() { Spacing = 8 };
        public StackPanel Filters { get; } = new() { Spacing = 8, Visibility = Visibility.Collapsed };
        public TextBox Query { get; } = new() { PlaceholderText = "Find a check, package or action" };
        public ComboBox Level { get; } = new() { Items = { "All levels", "Error", "Review", "Note" }, SelectedIndex = 0 };
        public ComboBox Scope { get; } = new() { Items = { "Changes", "Baseline checks" }, SelectedIndex = 0 };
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
    private readonly StackPanel report = new() { Spacing = 8 };
    private readonly ScrollViewer reportReader = new();
    private readonly List<ProgressBar> progress = [];
    private JsonElement review, package;
    private bool updating, busy;
    private int inventoryRevision, reportRevision;
    private int view;
    private bool HasCurrent => review.ValueKind == JsonValueKind.Object;
    private bool HasBaseline => HasCurrent && review.GetProperty("baseline").ValueKind == JsonValueKind.Object;

    private static TextBlock Note(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    private static TextBlock Hint(string text)
    {
        var hint = Caption(text);
        hint.TextWrapping = TextWrapping.Wrap;
        hint.TextTrimming = TextTrimming.None;
        hint.VerticalAlignment = VerticalAlignment.Center;
        return hint;
    }

    private static StackPanel Stack(params UIElement[] items)
    {
        var panel = new StackPanel { Spacing = 8 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private static Grid Above(FrameworkElement top, FrameworkElement body)
    {
        var grid = new Grid();
        grid.RowDefinitions.Add(new() { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new());
        Grid.SetRow(body, 1);
        grid.Children.Add(top);
        grid.Children.Add(body);
        return grid;
    }

    private FrameworkElement WithProgress(FrameworkElement body)
    {
        var bar = new ProgressBar { Visibility = Visibility.Collapsed };
        progress.Add(bar);
        return Above(bar, body);
    }

    private FrameworkElement PageContent(params UIElement[] items) =>
        WithProgress(new ScrollViewer { Content = Stack(items), Padding = new(0, 0, 6, 4) });

    private Button CopyButton(string label, string value)
    {
        var button = IconButton("\uE8C8", label);
        button.Click += async (_, _) => await GuardAsync(() => CopyAsync(value));
        return button;
    }

    private sealed class ReviewTable
    {
        private readonly double[] weights;
        public StackPanel Rows { get; } = new() { Spacing = 6 };

        public ReviewTable(params (string Label, double Weight, bool Numeric)[] columns)
        {
            weights = columns.Select(c => c.Weight).ToArray();
            var head = RustyUi.Inset(Cells(columns.Select(c => RustyUi.Cell(c.Label, c.Numeric, muted: true))));
            head.Padding = new(10, 6, 10, 6);
            Rows.Children.Add(head);
        }

        private Grid Cells(IEnumerable<FrameworkElement> cells) =>
            RustyUi.Cells(cells.Select((cell, index) => (cell, weights[index])).ToArray());

        public void Add(params FrameworkElement[] cells)
        {
            var row = Cells(cells);
            row.Margin = new(10, 3, 10, 3);
            Rows.Children.Add(row);
        }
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
        AddPage("Review", "\uE9D5", ChecksPage(current), () => { view = 0; return Task.CompletedTask; }, RustyUi.Toolbar(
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
        memberFilters.Children.Add(Row(missingOnly, memberFilter, ActionButton("Reset", () =>
        {
            updating = true;
            memberFilter.Text = "";
            missingOnly.IsChecked = false;
            updating = false;
            RenderMembers(0);
            return Task.CompletedTask;
        })));
        fileFilters.Children.Add(Row(fileStatus, assetFilter, ActionButton("Reset", () =>
        {
            updating = true;
            assetFilter.Text = "";
            fileStatus.SelectedIndex = 0;
            updating = false;
            RenderReferences(0);
            return Task.CompletedTask;
        })));
        AddPage("Inventory", "\uE8B7", PageContent(inventory), () =>
        {
            view = 1;
            return package.ValueKind == JsonValueKind.Object ? Task.CompletedTask : InventoryAsync(true);
        });
        AddPage("Compare", "\uE8AB", ChecksPage(comparison), () => { view = 2; return Task.CompletedTask; }, RustyUi.Toolbar(
            ActionButton("Baseline file", () => PickAsync(true, false), true),
            ActionButton("Baseline folder", () => PickAsync(true, true))));
        AutomationProperties.SetName(fileName, "New text report file name");
        AutomationProperties.SetName(reportReader, "Report text");
        fileName.PlaceholderText = "New .txt file name";
        reportActions.Children.Add(Row(ActionButton("Copy full report", async () =>
        {
            var all = await CallAsync(new { op = "report", full = true });
            await CopyAsync(all.GetProperty("text").ToString());
        }), fileName, ActionButton("Save in folder", SaveAsync, true)));
        report.Margin = new(0, 0, 0, 10);
        AddPage("Report", "\uE9F9", WithProgress(Above(report, reportReader)), () => { view = 3; return ReportAsync(0); });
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
        }
        ToolTipService.SetToolTip(page.Query, "Search findings (Ctrl+F). Press Esc to clear.");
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
        var level = page.Comparison ? RustyUi.Toolbar(page.Scope, page.Level) : RustyUi.Toolbar(page.Level);
        page.Filters.Children.Add(Row(level, page.Query, ActionButton("Reset", async () =>
        {
            Reset(page);
            await FindingsAsync(page, 0);
        })));
        return PageContent(page.Summary, page.Filters, page.Rows);
    }

    private void Intro(CheckList page)
    {
        page.Summary.Children.Clear();
        if (page.Comparison)
        {
            page.Summary.Children.Add(RustyUi.Empty("\uE8AB", "Start with the current build",
                "Choose the current package first, then an older baseline to compare versions, identity, capabilities and targets. Or drop two inputs here, baseline first."));
            page.Summary.Children.Add(ChooseCurrent());
        }
        else
        {
            page.Summary.Children.Add(RustyUi.Empty("\uE7B8", "Drop a Windows package here",
                "Open one file to review it or drop two inputs to compare them, baseline first."));
            page.Summary.Children.Add(RustyUi.Pair(
                Card(Stack(Heading("Package or manifest"), Hint("Open an MSIX, APPX or bundle with Ctrl+O. A loose XML manifest checks declarations only, without reading sibling files."))),
                Card(Stack(Heading("Unpacked staging folder"), Hint("Choose the root containing AppxManifest.xml or AppxMetadata\\AppxBundleManifest.xml. Confirm folder inspection to check file references and inner packages."))),
                620));
        }
        page.Summary.Children.Add(Hint("Nothing is installed, signed or uploaded. These local checks do not verify certificates or replace certification."));
    }

    private Panel ChooseCurrent() => RustyUi.Toolbar(
        ActionButton("Choose current file", () => PickAsync(false, false), true),
        ActionButton("Choose current folder", () => PickAsync(false, true)));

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
            var input = review.GetProperty("current");
            current.Summary.Children.Add(Summary(input));
            current.Summary.Children.Add(RustyUi.Toolbar(
                ActionButton("Inventory", () => OpenInventoryAsync(false)),
                ActionButton("Compare", () => { GoTo(2); return Task.CompletedTask; }),
                ActionButton("Re-read inputs", () => UpdateAsync(new { op = "refresh" }, false))));
            current.Filters.Visibility = Visibility.Visible;
            comparison.Filters.Visibility = ShowIf(HasBaseline);
            comparison.Summary.Children.Clear();
            if (HasBaseline)
            {
                comparison.Summary.Children.Add(CompareInputs(review.GetProperty("baseline"), input));
                comparison.Summary.Children.Add(RustyUi.Toolbar(
                    ActionButton("Swap inputs", () => UpdateAsync(new { op = "swap" }, true)),
                    ActionButton("Clear baseline", () => UpdateAsync(new { op = "clear" }, false)),
                    ActionButton("Baseline inventory", () => OpenInventoryAsync(true))));
            }
            else
            {
                comparison.Summary.Children.Add(RustyUi.Pair(Summary(input),
                    RustyUi.Empty("\uE8AB", "Choose an older baseline",
                        "Open a baseline file (Ctrl+Shift+O) or staging folder above. Release compares numeric versions and aligns architectures and resource IDs."), 760));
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

    private static string Counts(JsonElement input) =>
        $"{input.GetProperty("errors")} errors  ·  {input.GetProperty("reviews")} for review  ·  {input.GetProperty("notes")} notes";

    private static string Coverage(JsonElement input)
    {
        if (!input.GetProperty("bundle").GetBoolean()) return "";
        var inspected = input.GetProperty("inspected").GetInt32();
        var declared = input.GetProperty("declared").GetInt32();
        return $"{inspected:N0} of {declared:N0} declared packages inspected." + (inspected < declared
            ? " Incomplete coverage. Check missing or unreadable members in Inventory." : "");
    }

    private static string Scope(JsonElement input)
    {
        var targets = Joined(input, "architectures");
        return input.GetProperty("scope") + (targets.Length == 0 ? "" : $"  ·  {targets}");
    }

    private static string Bytes(JsonElement input) =>
        input.GetProperty("bytes").ValueKind == JsonValueKind.Number ? $"{input.GetProperty("bytes").GetInt64():N0}" : "";

    private static Border Summary(JsonElement input)
    {
        string Get(string key) => input.GetProperty(key).ToString();
        var name = Heading(Get("name"));
        name.IsTextSelectionEnabled = true;
        name.TextWrapping = TextWrapping.Wrap;
        var metadata = Stack(name, Hint(Scope(input)));
        var version = RustyUi.Cell(Get("version"), numeric: true);
        version.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
        var size = Bytes(input);
        var details = Stack(version);
        if (size.Length != 0) details.Children.Add(RustyUi.Cell($"{size} bytes", numeric: true, muted: true));
        var summary = Stack(RustyUi.Cells((metadata, 2.4), (details, 1)), Note(Get("publisher")), Note(Get("path")));
        summary.Spacing = metadata.Spacing = details.Spacing = 4;
        var coverage = Coverage(input);
        if (coverage.Length > 0) summary.Children.Add(Note(coverage));
        return Card(summary);
    }

    private static Border CompareInputs(JsonElement baseline, JsonElement input)
    {
        var table = new ReviewTable(("Field", 1, false), ("Baseline", 2.7, false), ("Current", 2.7, false));
        void Compare(string label, Func<JsonElement, string> extract, bool numeric = false)
        {
            var previous = extract(baseline);
            var next = extract(input);
            if (previous.Length + next.Length == 0) return;
            TextBlock Value(string value)
            {
                var text = value.Length > 0 ? value : "—";
                var cell = numeric ? RustyUi.Cell(text, numeric: true) : Note(text);
                cell.IsTextSelectionEnabled = true;
                return cell;
            }
            table.Add(Hint(label), Value(previous), Value(next));
        }
        Compare("Version", x => x.GetProperty("version").ToString(), true);
        Compare("Package", x => x.GetProperty("name").ToString());
        Compare("Targets", Scope);
        Compare("Publisher", x => x.GetProperty("publisher").ToString());
        Compare("Path", x => x.GetProperty("path").ToString());
        Compare("Bytes", Bytes, true);
        Compare("Coverage", Coverage);
        Compare("Checks", Counts);
        return Card(table.Rows);
    }

    private static string Joined(JsonElement input, string key) =>
        string.Join("  ·  ", input.GetProperty(key).EnumerateArray().Select(x => x.ToString()));

    private Grid Pager(int count, int page, int pages, Func<int, Task> select, string? description = null)
    {
        var back = ActionButton("Previous", () => select(page - 1));
        var next = ActionButton("Next", () => select(page + 1));
        back.Visibility = ShowIf(page > 0);
        next.Visibility = ShowIf(page + 1 < pages);
        var status = Hint((description ?? $"{count:N0} results") + (pages > 1 ? $"  ·  Page {page + 1:N0} of {pages:N0}" : ""));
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
        var count = data.GetProperty("count").GetInt32();
        var filtered = page.Query.Text.Length > 0 || page.Level.SelectedIndex > 0;
        if (count == 0)
        {
            var changes = page.Comparison && page.Scope.SelectedIndex == 0;
            rows.Add(RustyUi.Empty(filtered ? "\uE721" : "\uE946",
                filtered ? "No matching findings" : changes ? "No changes found by these checks" : "No findings from these checks",
                filtered ? $"Reset the filters to see all findings. Full set: {Counts(data)}." :
                changes ? "Check both inventories for coverage." : "This does not replace installation testing or certification."));
            return;
        }
        rows.Add(Pager(count, data.GetProperty("page").GetInt32(), data.GetProperty("pages").GetInt32(),
            i => FindingsAsync(page, i), filtered ? $"{count:N0} matching  ·  Full set: {Counts(data)}" : Counts(data)));
        var table = new ReviewTable(("Level", 1, false), ("Finding", 3, false), ("Next step", 2.4, false), ("Actions", 1.12, false));
        foreach (var item in data.GetProperty("items").EnumerateArray())
        {
            var level = item.GetProperty("level").ToString();
            var location = item.GetProperty("location").ToString();
            var problem = item.GetProperty("problem").ToString();
            var action = item.GetProperty("action").ToString();
            var glyph = new FontIcon { FontSize = 14, Glyph = level switch { "Error" => "\uEA39", "Review" => "\uE7BA", _ => "\uE946" } };
            var buttons = RustyUi.Toolbar(CopyButton($"Copy {level} check for {location}", $"{level}   ·   {location}\n{problem}\nNext: {action}"));
            if (item.GetProperty("manifest").ValueKind == JsonValueKind.Number)
            {
                int manifestIndex = item.GetProperty("manifest").GetInt32();
                var inspect = IconButton("\uE8B7", $"Inspect package: {location}");
                inspect.Click += async (_, _) => await GuardAsync(() => OpenInventoryAsync(page.Comparison, manifestIndex));
                buttons.Children.Add(inspect);
            }
            var where = Hint(location);
            where.IsTextSelectionEnabled = true;
            var finding = Stack(Note(problem), where);
            finding.Spacing = 3;
            table.Add(RustyUi.Toolbar(glyph, RustyUi.Cell(level)), finding, Note(action), buttons);
        }
        rows.Add(Card(table.Rows));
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

    private static void Fact(StackPanel fields, string label, string value)
    {
        if (value.Length == 0) return;
        fields.Children.Add(RustyUi.Cells((Hint(label), 1), (Note(value), 2.5)));
    }

    private async Task InventoryAsync(bool reset, int index = 0)
    {
        if (!HasCurrent)
        {
            inventory.Children.Clear();
            inventory.Children.Add(RustyUi.Empty("\uE8B7", "No inventory loaded",
                "Choose a package to inspect its manifests, declared capabilities, bundle members or file references."));
            inventory.Children.Add(ChooseCurrent());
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
        ToolTipService.SetToolTip(manifest, manifest.SelectedItem);
        string Field(string key) => package.GetProperty(key).ToString();
        var identity = Stack(Heading("Package identity"));
        foreach (var (key, label) in new[] { ("name", "Name"), ("version", "Version"), ("display", "Display name"),
            ("publisher", "Publisher"), ("location", "Location") })
            Fact(identity, label, Field(key));
        var target = Stack(Heading("Declarations"));
        foreach (var (key, label) in new[] { ("target", "Target"), ("architecture", "Architecture"), ("resource", "Resource ID") })
            Fact(target, label, Field(key));
        foreach (var (key, label) in new[] { ("applications", "Applications"), ("devices", "Device families") })
            Fact(target, label, Joined(package, key));
        inventory.Children.Add(RustyUi.Pair(Card(identity), Card(target), 750));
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
                var list = new ListView { MaxHeight = 148, ItemsSource = capabilities, ItemContainerStyle = StyleFor("ResultItem") };
                AutomationProperties.SetName(list, "Declared capabilities and scopes");
                target.Children.Add(new Expander { Header = $"Capabilities and device scopes   ·   {capabilities.Length:N0}",
                    Content = list, HorizontalAlignment = HorizontalAlignment.Stretch, IsExpanded = true });
            }
            else target.Children.Add(Hint("No capabilities declared."));
            inventory.Children.Add(Heading($"Referenced files   ·   {package.GetProperty("references").GetArrayLength():N0}"));
            inventory.Children.Add(fileFilters);
            inventory.Children.Add(references);
            updating = true;
            assetFilter.Text = "";
            fileStatus.SelectedIndex = 0;
            updating = false;
            RenderReferences(0);
        }
        if (view == 1) selectors.StartBringIntoView();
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
        if (matches.Length == 0)
        {
            members.Children.Add(package.GetProperty("members").GetArrayLength() == 0
                ? RustyUi.Empty("\uE7B8", "No packages declared", "Check the bundle manifest and any associated findings in Review.")
                : RustyUi.Empty("\uE721", "No matching packages", "Reset the filters to see all declared packages."));
            return;
        }
        members.Children.Add(Pager(matches.Length, page, (matches.Length + size - 1) / size, i =>
        {
            RenderMembers(i);
            return Task.CompletedTask;
        }));
        var table = new ReviewTable(("Package", 2.5, false), ("Target", 1.45, false), ("Version", 1.1, true),
            ("Bytes", 1.12, true), ("Offset", 1.12, true), ("Inventory", 1.12, false));
        foreach (var entry in matches.Skip(page * size).Take(size))
        {
            string Get(string key) => entry.GetProperty(key).ToString();
            TextBlock Number(string key)
            {
                var value = entry.GetProperty(key);
                var text = value.ValueKind == JsonValueKind.Number && value.TryGetUInt64(out var n) ? $"{n:N0}" : value.ToString();
                var field = RustyUi.Cell(text.Length > 0 ? text : "—", numeric: true);
                field.IsTextSelectionEnabled = true;
                return field;
            }
            var index = entry.GetProperty("index");
            FrameworkElement inspect = Hint("Not inspected");
            if (index.ValueKind == JsonValueKind.Number)
            {
                inspect = ActionButton("Inspect", () => { manifest.SelectedIndex = index.GetInt32(); return Task.CompletedTask; });
                AutomationProperties.SetName(inspect, $"Inspect {Get("file")}");
            }
            var target = string.Join("\n", new[] { Get("architecture"), Get("kind"), Get("resource") }.Where(t => t.Length > 0));
            table.Add(Note(Get("file")), Note(target), Number("version"), Number("size"), Number("offset"), inspect);
        }
        members.Children.Add(Card(table.Rows));
    }

    private void RenderReferences(int page)
    {
        if (package.ValueKind != JsonValueKind.Object || package.GetProperty("bundle").GetBoolean()) return;
        const int size = 24;
        static string Evidence(JsonElement r) =>
            $"[{r.GetProperty("status")}] {r.GetProperty("field")}: {r.GetProperty("path")}\n{r.GetProperty("evidence")}";
        var items = package.GetProperty("references").EnumerateArray()
            .Where(r => fileStatus.SelectedIndex <= 0 || r.GetProperty("status").ToString() == fileStatus.SelectedItem.ToString())
            .Where(r => Evidence(r).Contains(assetFilter.Text.Trim(), StringComparison.OrdinalIgnoreCase)).ToArray();
        references.Children.Clear();
        if (items.Length == 0)
        {
            references.Children.Add(package.GetProperty("references").GetArrayLength() == 0
                ? RustyUi.Empty("\uE8B7", "No file references", "No supported file references were found in this manifest.")
                : RustyUi.Empty("\uE721", "No matching file references", "Reset the filters to see all evidence for this manifest."));
            return;
        }
        references.Children.Add(Pager(items.Length, page, (items.Length + size - 1) / size, i =>
        {
            RenderReferences(i);
            return Task.CompletedTask;
        }));
        var table = new ReviewTable(("Status", 1.25, false), ("Declared path / field", 2.8, false),
            ("Evidence", 2.8, false), ("Copy", .65, false));
        foreach (var item in items.Skip(page * size).Take(size))
        {
            var path = item.GetProperty("path").ToString();
            var field = Hint(item.GetProperty("field").ToString());
            field.IsTextSelectionEnabled = true;
            var declaration = Stack(Note(path), field);
            declaration.Spacing = 2;
            ToolTipService.SetToolTip(declaration, path);
            table.Add(Note(item.GetProperty("status").ToString()), declaration, Note(item.GetProperty("evidence").ToString()),
                CopyButton($"Copy evidence for {path}", Evidence(item)));
        }
        references.Children.Add(Card(table.Rows));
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
        reportReader.Content = null;
        if (!HasCurrent)
        {
            report.Children.Add(RustyUi.Empty("\uE9F9", "No report yet",
                "Open a current package to create a local text report with the inventory, findings and next steps."));
            report.Children.Add(ChooseCurrent());
            return;
        }
        var data = await CallAsync(new { op = "report", page });
        if (revision != reportRevision) return;
        report.Children.Add(reportActions);
        report.Children.Add(Hint("Use a new .txt file name. The full report ignores filters and includes both inventories when comparing. Check publisher and file names before sharing."));
        report.Children.Add(Pager(0, data.GetProperty("page").GetInt32(), data.GetProperty("pages").GetInt32(),
            ReportAsync, $"{data.GetProperty("bytes").GetInt64():N0} bytes   ·   UTF-8"));
        var preview = Note(data.GetProperty("text").ToString());
        preview.FontFamily = new FontFamily("Consolas");
        preview.FontSize = 13;
        reportReader.Content = Card(preview);
        reportReader.ChangeView(null, 0, null);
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
