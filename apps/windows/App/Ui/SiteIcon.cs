using System.Globalization;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The icons the kernel has for sites, asked for once each and kept while the app runs.</summary>
public sealed class SiteIcons(KernelStore store)
{
    private const int Most = 400;
    private readonly Dictionary<string, BitmapImage?> _known = [];
    private readonly HashSet<string> _asked = [];

    public event Action<string>? Arrived;

    /// <summary>The icon, or nothing yet: asking for it raises <see cref="Arrived"/> when there is one.</summary>
    public BitmapImage? Of(string domain)
    {
        if (_known.TryGetValue(domain, out var image)) return image;
        if (_known.Count + _asked.Count < Most && _asked.Add(domain)) _ = Load(domain);
        return null;
    }

    /// <summary>Lets go of the icons; the next window asks for its own again.</summary>
    public void Forget() => _known.Clear();

    private async Task Load(string domain)
    {
        var answer = await store.Try(Methods.InsightIcon, new InsightIconQuery { Service = domain });
        _asked.Remove(domain);
        BitmapImage? image = null;
        if (answer?.Image is { Length: > 0 } encoded)
        {
            try
            {
                byte[] bytes = Convert.FromBase64String(encoded[(encoded.IndexOf(',') + 1)..]);
                image = new() { DecodePixelWidth = 64 };
                await image.SetSourceAsync(new MemoryStream(bytes).AsRandomAccessStream());
            }
            catch (Exception e) when (e is FormatException or System.Runtime.InteropServices.COMException)
            {
                image = null;
            }
        }
        _known[domain] = image;
        if (image is not null) Arrived?.Invoke(domain);
    }
}

/// <summary>A site's icon on a rounded plate, its first letter without one; every icon the same size.</summary>
public sealed partial class SiteIcon : Grid
{
    private readonly TextBlock _letter;
    private readonly Image _image = new();
    private readonly Border _plate = new() { BorderThickness = new(1), BorderBrush = Theme.Line.Brush };
    private readonly SiteIcons _icons;
    private string? _domain;

    public SiteIcon(SiteIcons icons, double size = 20)
    {
        _icons = icons;
        Width = Height = size;
        _letter = Build.Text("", size * 0.5, Theme.T2, Build.Semibold);
        _letter.HorizontalAlignment = HorizontalAlignment.Center;
        _plate.CornerRadius = new(size * 0.24);
        _plate.Child = _letter;
        Children.Add(_plate);
        Loaded += (_, _) => _icons.Arrived += Arrived;
        Unloaded += (_, _) => _icons.Arrived -= Arrived;
    }

    public void Show(string name, string? domain)
    {
        _domain = domain;
        var image = domain is null ? null : _icons.Of(domain);
        _plate.Background = (image is null ? Theme.Fill : Theme.IconPlate).Brush;
        _plate.Child = image is null ? _letter : _image;
        _image.Source = image;
        string trimmed = name.TrimStart();
        _letter.Text = trimmed.Length == 0 ? "·" : StringInfo.GetNextTextElement(trimmed).ToUpperInvariant();
        _letter.Tag = name;
    }

    private void Arrived(string domain)
    {
        if (domain == _domain) Show((string)_letter.Tag, domain);
    }
}
