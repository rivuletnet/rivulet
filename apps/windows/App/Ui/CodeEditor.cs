using System.Text;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;
using Windows.UI.Core;

namespace Rivulet.App;

/// <summary>JSONC to edit: numbered lines, colors, plain paste, and undo that knows only text.</summary>
public sealed partial class CodeEditor : Grid
{
    private const double LineHeight = 20, Inset = 6;
    /// <summary>Longer text is not colored: the control sets colors piece by piece.</summary>
    private const int Colored = 512 * 1024;
    private static readonly CodeKind[] Kinds = [CodeKind.Plain, CodeKind.Key, CodeKind.String, CodeKind.Number, CodeKind.Comment];

    private readonly RichEditBox _box = new()
    {
        TextWrapping = TextWrapping.NoWrap, IsSpellCheckEnabled = false, IsTextPredictionEnabled = false, BorderThickness = new(0), Padding = new(0, Inset, 12, 0), CornerRadius = new(0), FontSize = 12.5,
        FontFamily = (FontFamily)Application.Current.Resources["CodeFont"], DisabledFormattingAccelerators = DisabledFormattingAccelerators.All, ClipboardCopyFormat = RichEditClipboardFormat.PlainText,
        VerticalAlignment = VerticalAlignment.Stretch, SelectionFlyout = null,
    };
    private readonly TextBlock _numbers = new()
    {
        FontSize = 12, FontFamily = (FontFamily)Application.Current.Resources["CodeFont"], LineHeight = LineHeight, LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
        TextAlignment = TextAlignment.Right, Width = 44, Foreground = Theme.CodeGutter.Brush, IsHitTestVisible = false,
    };
    private readonly Canvas _gutter = new() { Width = 60 };
    private readonly TextHistory _history = new();
    private readonly FindBar _find;
    private IReadOnlyList<CodeLine> _lines = [];
    private IReadOnlySet<int> _wrong = new HashSet<int>();
    private ScrollViewer? _scroll;
    private string _text = "";
    private int _count = 1;
    private bool _dark, _readOnly;

    /// <summary>The user changed the text.</summary>
    public event Action<string>? Edited;

    public CodeEditor()
    {
        foreach (string state in new[] { "", "PointerOver", "Focused", "Disabled" })
        {
            _box.Resources["TextControlBackground" + state] = Theme.T1.Fade(0).Brush;
            _box.Resources["TextControlBorderBrush" + state] = Theme.T1.Fade(0).Brush;
        }
        _box.SelectionHighlightColorWhenNotFocused = Theme.Accent.Fade(0.28, 0.42).Brush;
        _box.Named(L.Get("ConfigurationSource"));
        _box.Document.UndoLimit = 0;
        _gutter.Children.Add(_numbers);
        ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        ColumnDefinitions.Add(new());
        Children.Add(_gutter);
        Children.Add(_box.At(column: 1));
        _find = new(this) { Visibility = Visibility.Collapsed };
        Children.Add(_find.Align(HorizontalAlignment.Right, VerticalAlignment.Top).Margin(0, 8, 22, 0).At(column: 1));

        _box.TextChanged += (_, _) => Take();
        _box.Watched(Take);
        _box.PreviewKeyDown += Press;
        _box.Paste += (_, e) =>
        {
            e.Handled = true;
            Paste();
        };
        var menu = new MenuFlyout();
        menu.Opening += (_, _) => Fill(menu);
        Fill(menu);
        _box.ContextFlyout = menu;
        // Not when it is loaded: hidden then, it has no parts yet.
        _box.SizeChanged += (_, _) =>
        {
            if (_scroll is not null || Build.Scroller(_box) is not { } scroll) return;
            _scroll = scroll;
            scroll.ViewChanged += (_, _) => Number();
            Number();
        };
        SizeChanged += (_, e) =>
        {
            _gutter.Clip = new() { Rect = new(0, 0, _gutter.Width, e.NewSize.Height) };
            Number();
        };
        this.Painted(() =>
        {
            if (_dark != Theme.IsDark) Set(_text);
        });
    }

    public bool IsReadOnly
    {
        get => _readOnly;
        set => _box.IsReadOnly = _readOnly = value;
    }

    /// <summary>The lines with something wrong, counted from 1.</summary>
    public void Mark(IReadOnlySet<int> wrong)
    {
        if (_wrong.SetEquals(wrong)) return;
        _wrong = wrong;
        Number();
    }

    /// <summary>Another text, lines ended by `\n`. What was undone before does not come back.</summary>
    /// <param name="same">It is the text shown, changed elsewhere: the lines being read stay where they are.</param>
    public void Load(string text, bool same = false)
    {
        _history.Reset(text);
        if (same && _scroll is { VerticalOffset: > 0 and var offset })
        {
            int line = Math.Max(0, (int)((offset - Inset) / LineHeight)), moved = CodeText.Moved(_text, text, line) - line;
            Set(text);
            if (moved != 0) _scroll.ChangeView(null, Math.Max(0, offset + moved * LineHeight), null, true);
            Number();
            return;
        }
        Set(text);
        _box.Document.Selection.SetRange(0, 0);
        _scroll?.ChangeView(0, 0, null, true);
        Number();
    }

    private string Read()
    {
        _box.Document.GetText(TextGetOptions.None, out string text);
        // The control ends every text with a line end of its own.
        return (text.EndsWith('\r') ? text[..^1] : text).Replace('\r', '\n').Replace('\v', '\n');
    }

    /// <summary>The document can only be changed while the control can be.</summary>
    private void Change(Action change)
    {
        _box.IsReadOnly = false;
        _box.Document.BatchDisplayUpdates();
        change();
        _box.Document.ApplyDisplayUpdates();
        _box.IsReadOnly = _readOnly;
    }

    private void Set(string text)
    {
        _dark = Theme.IsDark;
        var selection = _box.Document.Selection;
        var (from, to, offset) = (selection.StartPosition, selection.EndPosition, _scroll?.VerticalOffset ?? 0);
        _text = text;
        _lines = text.Length <= Colored ? CodeText.Lines(text) : [];
        Change(() => _box.Document.SetText(TextSetOptions.FormatRtf, Rich(text)));
        selection.SetRange(from, to);
        _scroll?.ChangeView(null, offset, null, true);
        Count();
    }

    private static Windows.UI.Color Color(CodeKind kind) => (kind switch
    {
        CodeKind.Key => Theme.CodeKey, CodeKind.String => Theme.CodeString.Mix(Theme.T1, 0.35, 0), CodeKind.Number => Theme.CodeNumber.Mix(Theme.T1, 0.25, 0), CodeKind.Comment => Theme.CodeComment, _ => Theme.T1,
    }).Color;

    /// <summary>The whole text with its colors at once: far quicker than piece by piece.</summary>
    private string Rich(string text)
    {
        var rich = new StringBuilder(@"{\rtf1\ansi\deff0{\fonttbl{\f0 Consolas;}}{\colortbl;");
        foreach (var kind in Kinds)
        {
            var c = Color(kind);
            rich.Append($@"\red{c.R}\green{c.G}\blue{c.B};");
        }
        rich.Append(@"}\pard\sl-300\slmult0\f0\fs19\cf1 ");
        void Add(string part)
        {
            foreach (char c in part)
            {
                if (c is '\\' or '{' or '}') rich.Append('\\').Append(c);
                else if (c == '\n') rich.Append(@"\par ");
                else if (c == '\t') rich.Append(@"\tab ");
                else if (c < 128) rich.Append(c);
                else rich.Append(@"\u").Append((short)c).Append('?');
            }
        }
        if (_lines.Count == 0) Add(text);
        else
        {
            for (int i = 0; i < _lines.Count; i++)
            {
                if (i > 0) rich.Append(@"\par ");
                foreach (var (part, kind) in _lines[i].Pieces)
                {
                    if (kind == CodeKind.Plain) Add(part);
                    else
                    {
                        rich.Append($@"{{\cf{Array.IndexOf(Kinds, kind) + 1} ");
                        Add(part);
                        rich.Append('}');
                    }
                }
            }
            // The lines leave out empty ones at the end.
            Add(text[text.TrimEnd('\n').Length..]);
        }
        return rich.Append('}').ToString();
    }

    /// <summary>What was typed. While an input method is composing, the text is not final and coloring it would break it off.</summary>
    private void Take()
    {
        if (Composing.IsActive) return;
        string now = Read();
        if (now == _text) return;
        _history.Record(now);
        Settle(now);
    }

    private void Settle(string now)
    {
        _text = now;
        Paint();
        Count();
        Edited?.Invoke(now);
    }

    /// <summary>Colors the lines that read otherwise than before.</summary>
    private void Paint()
    {
        var was = _lines;
        _lines = _text.Length <= Colored ? CodeText.Lines(_text) : [];
        if (_lines.Count == 0) return;
        int first = 0, last = _lines.Count - 1, old = was.Count - 1;
        static bool Same(CodeLine a, CodeLine b) => a.Pieces.SequenceEqual(b.Pieces);
        while (first <= last && first <= old && Same(_lines[first], was[first])) first++;
        while (last > first && old > first && Same(_lines[last], was[old])) (last, old) = (last - 1, old - 1);
        if (first > last) return;
        int at = 0;
        for (int i = 0; i < first; i++) at += _lines[i].Text.Length + 1;
        Change(() =>
        {
            for (int i = first; i <= last; i++, at++)
            {
                if (_lines[i].Text.Length == 0) continue;
                _box.Document.GetRange(at, at + _lines[i].Text.Length).CharacterFormat.ForegroundColor = Color(CodeKind.Plain);
                foreach (var (part, kind) in _lines[i].Pieces)
                {
                    if (kind != CodeKind.Plain) _box.Document.GetRange(at, at + part.Length).CharacterFormat.ForegroundColor = Color(kind);
                    at += part.Length;
                }
            }
        });
    }

    private void Count()
    {
        _count = _text.AsSpan().Count('\n') + 1;
        Number();
    }

    /// <summary>Numbers the lines on screen.</summary>
    private void Number()
    {
        double offset = _scroll?.VerticalOffset ?? 0;
        int first = (int)(offset / LineHeight), last = Math.Min(_count, first + (int)(ActualHeight / LineHeight) + 2);
        _numbers.Inlines.Clear();
        for (int n = first + 1; n <= last; n++)
        {
            var run = new Run { Text = n == last ? $"{n}" : $"{n}\n" };
            if (_wrong.Contains(n)) (run.Foreground, run.FontWeight) = (Theme.Danger.Brush, FontWeights.Bold);
            _numbers.Inlines.Add(run);
        }
        Canvas.SetTop(_numbers, Inset - offset % LineHeight);
    }

    private void Press(object sender, KeyRoutedEventArgs e)
    {
        bool control = Build.Down(VirtualKey.Control), shift = Build.Down(VirtualKey.Shift);
        if (control && e.Key is (VirtualKey.Z or VirtualKey.Y))
        {
            e.Handled = true;
            if (!Composing.IsActive) Step(e.Key == VirtualKey.Z && !shift ? _history.Undo : _history.Redo);
        }
        else if (control && !Build.Down(VirtualKey.Menu) && (e.Key is (>= VirtualKey.Number0 and <= VirtualKey.Number9) or VirtualKey.E or VirtualKey.L or VirtualKey.R or VirtualKey.J or VirtualKey.Add or VirtualKey.Subtract or (VirtualKey)187 or (VirtualKey)189
            || shift && e.Key is VirtualKey.A or (VirtualKey)188 or (VirtualKey)190)) e.Handled = true; // The box's own keys for spacing, alignment, bullets, sizes and raised letters.
        else if (_readOnly || Composing.IsActive || control) return;
        else if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            // The next line starts as far in as this one.
            int at = _box.Document.Selection.StartPosition, start = at == 0 ? 0 : _text.LastIndexOf('\n', at - 1) + 1, end = start;
            while (end < at && _text[end] is ' ' or '\t') end++;
            Type("\n" + _text[start..Math.Min(end, at)]);
        }
        else if (e.Key == VirtualKey.Tab && !shift)
        {
            e.Handled = true;
            Type("  ");
        }
    }

    private void Type(string text)
    {
        var selection = _box.Document.Selection;
        selection.SetText(TextSetOptions.None, text.Replace('\n', '\r'));
        selection.SetRange(selection.EndPosition, selection.EndPosition);
        selection.ScrollIntoView(PointOptions.None);
        Take();
    }

    private void Step(Func<(string Text, int Caret)?> step)
    {
        if (_readOnly || step() is not { } to) return;
        int most = Math.Min(_text.Length, to.Text.Length), at = _text.AsSpan().CommonPrefixLength(to.Text), tail = 0;
        while (tail < most - at && _text[^(tail + 1)] == to.Text[^(tail + 1)]) tail++;
        _box.Document.GetRange(at, _text.Length - tail).SetText(TextSetOptions.None, to.Text[at..^tail].Replace('\n', '\r'));
        _box.Document.Selection.SetRange(to.Caret, to.Caret);
        Settle(to.Text);
        _box.Document.Selection.ScrollIntoView(PointOptions.None);
    }

    private async void Paste()
    {
        var data = Clipboard.GetContent();
        if (!_readOnly && data.Contains(StandardDataFormats.Text)) Type((await data.GetTextAsync()).ReplaceLineEndings("\n"));
    }

    private void Fill(MenuFlyout menu)
    {
        bool some = _box.Document.Selection.Length != 0;
        menu.Items.Clear();
        menu.Items.Add(Build.Item(L.Get("Cut"), () => _box.Document.Selection.Cut(), new("\uE8C6"), some && !_readOnly));
        menu.Items.Add(Build.Item(L.Get("Copy"), () => _box.Document.Selection.Copy(), Symbol.Copy, some));
        menu.Items.Add(Build.Item(L.Get("Paste"), Paste, new("\uE77F"), !_readOnly));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("Undo"), () => Step(_history.Undo), new("\uE7A7"), !_readOnly && _history.CanUndo));
        menu.Items.Add(Build.Item(L.Get("Redo"), () => Step(_history.Redo), new("\uE7A6"), !_readOnly && _history.CanRedo));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("SelectAll"), () => _box.Document.Selection.SetRange(0, _text.Length)));
        menu.Items.Add(Build.Item(L.Get("Find"), Find, Symbol.Search));
    }

    /// <summary>Selects a line, or goes to a column in it, and shows it.</summary>
    public void Reveal(int line, int? column = null)
    {
        int at = 0;
        for (int i = 1; i < line && _text.IndexOf('\n', at) is >= 0 and var end; i++) at = end + 1;
        int stop = _text.IndexOf('\n', at) is >= 0 and var next ? next : _text.Length;
        int from = column is { } c ? Math.Min(at + c - 1, stop) : at;
        Select(from, column is null ? stop : from);
        _box.Focus(FocusState.Programmatic);
    }

    private void Select(int from, int to)
    {
        _box.Document.Selection.SetRange(from, to);
        double y = Inset + _text.AsSpan(0, from).Count('\n') * LineHeight;
        bool far = _scroll is { } v && (y < v.VerticalOffset + LineHeight || y > v.VerticalOffset + v.ViewportHeight - 2 * LineHeight);
        _box.Document.Selection.ScrollIntoView(PointOptions.None);
        // A line in the middle of the view, not at its very edge.
        if (far) _scroll!.ChangeView(null, Math.Max(0, y - _scroll.ViewportHeight / 2), null, true);
    }

    public void Find() => _find.Take();

    /// <summary>Finds words in the text, going round at its ends.</summary>
    private sealed partial class FindBar : Grid
    {
        private readonly CodeEditor _editor;
        private readonly TextBox _box = new() { PlaceholderText = L.Get("Find"), Width = 190, IsSpellCheckEnabled = false, FontSize = 13 };
        private readonly TextBlock _count = Build.Text("", 12, Theme.Caption);

        public FindBar(CodeEditor editor)
        {
            _editor = editor;
            _box.Watched(() => Go(0));
            _box.TextChanged += (_, _) =>
            {
                if (!Composing.IsActive) Go(0);
            };
            _box.KeyDown += (_, e) =>
            {
                if (Composing.IsActive || e.Key is not (VirtualKey.Enter or VirtualKey.Escape)) return;
                e.Handled = true;
                if (e.Key == VirtualKey.Enter) Go(Build.Down(VirtualKey.Shift) ? -1 : 1); else Leave();
            };
            _count.MinWidth = 44;
            _count.TextAlignment = TextAlignment.Center;
            var row = Build.Row(2, _box, _count, Build.IconButton(Symbol.Up, L.Get("Previous"), () => Go(-1), 11, 28), Build.IconButton(Symbol.Down, L.Get("Next"), () => Go(1), 11, 28), Build.IconButton(Symbol.Close, L.Get("Close"), Leave, 10, 28));
            row.Padding = new(5);
            Children.Add(Build.Card(row, "Floating"));
        }

        public void Take()
        {
            Visibility = Visibility.Visible;
            var chosen = _editor._box.Document.Selection;
            if (chosen.Length is > 0 and < 100 && _editor._text[chosen.StartPosition..chosen.EndPosition] is var words && !words.Contains('\n')) _box.Text = words;
            _box.Focus(FocusState.Keyboard);
            _box.SelectAll();
        }

        private void Leave()
        {
            Visibility = Visibility.Collapsed;
            _editor._box.Focus(FocusState.Programmatic);
        }

        private void Go(int step)
        {
            var places = new List<int>();
            string words = _box.Text;
            for (int at = 0; words.Length > 0 && (at = _editor._text.IndexOf(words, at, StringComparison.OrdinalIgnoreCase)) >= 0; at += words.Length) places.Add(at);
            if (places.Count == 0)
            {
                _count.Text = words.Length > 0 ? "0" : "";
                return;
            }
            int from = _editor._box.Document.Selection.StartPosition;
            int next = step < 0 ? places.FindLastIndex(p => p < from) : places.FindIndex(p => step == 0 ? p >= from : p > from);
            if (next < 0) next = step < 0 ? places.Count - 1 : 0;
            _count.Text = $"{next + 1} / {places.Count}";
            _editor.Select(places[next], places[next] + words.Length);
        }
    }
}
