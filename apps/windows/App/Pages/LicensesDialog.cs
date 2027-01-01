using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

internal sealed partial class LicensesDialog : ContentDialog
{
    private sealed record Grant(string Group, string Name, string Version, string License, string Copyright, string Source, string Body);
    private sealed record Library(string Name, string License, Grant[] Grants);
    private static readonly string Folder = System.IO.Path.Combine(System.AppContext.BaseDirectory, "licenses");
    private readonly Rows<Library> _rows = new(() => new LibraryRow(), library => library.Name);
    private readonly string _title = Words.Text(TextTable.Message, "open_source_licenses");
    private readonly Grid _page = new() { Width = 480, Height = 440 };

    private sealed partial class LibraryRow : Grid, IRow<Library>
    {
        private readonly TextBlock _name = Build.Text("", 13.5);
        private readonly TextBlock _license = Build.Text("", 13.5, Theme.Caption);
        public LibraryRow()
        {
            Height = 44;
            Padding = new(12, 0, 12, 0);
            Children.Add(Build.Columns("*,auto,10", 10, _name, _license, Symbol.Right.View(9, Theme.T3)));
        }
        public void Show(Library item)
        {
            _name.Text = item.Name;
            _license.Text = item.License;
            this.Named(item.Name + " " + item.License);
        }
    }

    public LicensesDialog()
    {
        Title = _title;
        CloseButtonText = L.Get("Close");
        Content = _page;
        _page.Children.Add(_rows);
        _rows.Clicked += Open;
        Opened += async (_, _) =>
        {
            try { _rows.Show(await Task.Run(LoadIndex)); }
            catch (Exception e) when (e is IOException or JsonException) { Content = Build.Wrapping(e.Message); }
        };
    }

    private static Library[] LoadIndex() => Directory.EnumerateFiles(Folder, "*.json")
        .SelectMany(file => JsonSerializer.Deserialize<Grant[]>(File.ReadAllBytes(file), JsonSerializerOptions.Web)!)
        .GroupBy(g => g.Group)
        .OrderBy(g => g.Key, StringComparer.OrdinalIgnoreCase)
        .Select(g => new Library(g.Key, string.Join(" / ", g.Select(x => x.License).Distinct().Order()), [.. g]))
        .Prepend(new Library(Words.Text(TextTable.Message, "windows_license_terms"), "", []))
        .ToArray();

    private async void Open(Library library)
    {
        var header = Build.Column(6);
        var detail = new ListView
        {
            SelectionMode = ListViewSelectionMode.None,
            ItemTemplate = (DataTemplate)Application.Current.Resources["LicenseParagraph"],
            ItemContainerTransitions = [], Header = header,
        };
        var back = Build.IconButton(Symbol.Back, _title, null, 14, 32);
        back.Click += (_, _) =>
        {
            _page.Children.Remove(detail);
            _rows.Visibility = Visibility.Visible;
            Title = _title;
        };
        Title = Build.Row(8, back, Build.Text(library.Name, 18, null, Build.Semibold));
        _rows.Visibility = Visibility.Collapsed;
        _page.Children.Add(detail);
        foreach (var grant in library.Grants.DistinctBy(g => (g.Name, g.Version, g.License, g.Copyright)))
        {
            var name = Build.Wrapping(grant.Name + "  " + grant.Version, 15);
            name.FontWeight = Build.Semibold;
            name.IsTextSelectionEnabled = true;
            header.Children.Add(name);
            header.Children.Add(Build.Text(grant.License, 13, Theme.Caption));
            if (grant.Copyright.Length > 0)
            {
                var credit = Build.Wrapping(grant.Copyright);
                credit.IsTextSelectionEnabled = true;
                header.Children.Add(credit);
            }
            if (Uri.TryCreate(grant.Source, UriKind.Absolute, out var uri) && uri.Scheme == "https")
                header.Children.Add(new HyperlinkButton { Content = uri.Host, NavigateUri = uri, Padding = new(0, 2, 0, 8) });
        }
        try
        {
            IEnumerable<string> files = library.Grants.Length == 0
                ? ["agreement.txt"] : library.Grants.Select(g => g.Body).Distinct();
            detail.ItemsSource = await Task.Run(() => files
                .SelectMany(file => File.ReadAllText(System.IO.Path.Combine(Folder, System.IO.Path.GetFileName(file)))
                    .ReplaceLineEndings("\n").Split("\n\n", StringSplitOptions.RemoveEmptyEntries)).ToArray());
        }
        catch (IOException e) { detail.ItemsSource = new[] { e.Message }; }
    }
}
