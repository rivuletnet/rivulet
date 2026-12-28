using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Rivulet.Control;
using Windows.Storage;
using Windows.Storage.FileProperties;

namespace Rivulet.App;

/// <summary>Who made a connection, as an icon: the program's own, or a sign for what it is.</summary>
public sealed partial class AppIcon : Grid
{
    private static readonly Dictionary<string, Task<BitmapImage?>> s_known = [];
    // Asked for several at once, the system gives some a stand-in or none.
    private static readonly SemaphoreSlim s_asking = new(1);
    private static readonly Symbol Program = new("\uECAA");

    private readonly Image _image = new();
    private readonly double _size;
    private FrameworkElement? _sign;
    private Symbol? _symbol;
    private string? _path;

    public AppIcon(double size)
    {
        Width = Height = _size = size;
        VerticalAlignment = VerticalAlignment.Center;
        Children.Add(_image);
    }

    /// <summary>Lets go of the icons; the next window asks for its own again.</summary>
    public static void Forget() => s_known.Clear();

    public async void Show(FlowOriginKind? kind, string? path)
    {
        var symbol = kind switch { FlowOriginKind.System => Signs.Settings, FlowOriginKind.Device => Signs.Computer, FlowOriginKind.Rivulet => Signs.Rivulet, _ => Program };
        if (symbol != _symbol)
        {
            if (_sign is not null) Children.Remove(_sign);
            _symbol = symbol;
            Children.Add(_sign = symbol.View(_size * 0.86, Theme.T3));
        }
        path = path?.Contains('\\') == true ? path : null;
        if (path == _path) return;
        _path = path;
        _image.Source = null;
        _sign!.Visibility = Visibility.Visible;
        if (path is null) return;
        if (!s_known.TryGetValue(path, out var known)) s_known[path] = known = Load(path);
        if (await known is not { } image || path != _path) return;
        _image.Source = image;
        _sign.Visibility = Visibility.Collapsed;
    }

    private static async Task<BitmapImage?> Load(string path)
    {
        await s_asking.WaitAsync();
        try
        {
            var file = await StorageFile.GetFileFromPathAsync(path);
            using var thumbnail = await file.GetThumbnailAsync(ThumbnailMode.SingleItem, 48);
            if (thumbnail is not { Type: ThumbnailType.Icon or ThumbnailType.Image }) return null;
            var image = new BitmapImage();
            await image.SetSourceAsync(thumbnail);
            return image;
        }
        catch (Exception)
        {
            // Gone, or not ours to read: the sign stays.
            return null;
        }
        finally
        {
            s_asking.Release();
        }
    }
}
