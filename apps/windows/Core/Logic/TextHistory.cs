namespace Rivulet;

/// <summary>What was typed into a text, to take back and do again. An editor that colors its text cannot use the framework's own: that takes back colors too.</summary>
public sealed class TextHistory
{
    private const int Most = 500;

    private sealed record Step(int At, string Out, string In);

    private readonly List<Step> _steps = [];
    private int _done;
    private string _text = "";

    public bool CanUndo => _done > 0;
    public bool CanRedo => _done < _steps.Count;

    /// <summary>Another text: nothing before it comes back.</summary>
    public void Reset(string text)
    {
        _steps.Clear();
        (_done, _text) = (0, text);
    }

    /// <summary>The text is this now. Letters typed one after another are taken back together, a word at a time.</summary>
    /// <returns>Where it changed: the first place, and what is there now.</returns>
    public (int At, int Length) Record(string text)
    {
        if (text == _text) return (0, 0);
        int most = Math.Min(text.Length, _text.Length), at = _text.AsSpan().CommonPrefixLength(text), tail = 0;
        while (tail < most - at && _text[^(tail + 1)] == text[^(tail + 1)]) tail++;
        var step = new Step(at, _text[at..^tail], text[at..^tail]);
        _text = text;
        _steps.RemoveRange(_done, _steps.Count - _done);
        if (_steps.Count > 0 && _steps[^1] is { Out: "" } last && step is { Out: "", In: [var letter] } && last.At + last.In.Length == at && !char.IsWhiteSpace(letter)) _steps[^1] = last with { In = last.In + letter };
        else _steps.Add(step);
        if (_steps.Count > Most) _steps.RemoveAt(0);
        _done = _steps.Count;
        return (at, step.In.Length);
    }

    /// <summary>The text one step back, and where the caret goes; null at the beginning.</summary>
    public (string Text, int Caret)? Undo()
    {
        if (!CanUndo) return null;
        var s = _steps[--_done];
        _text = _text[..s.At] + s.Out + _text[(s.At + s.In.Length)..];
        return (_text, s.At + s.Out.Length);
    }

    public (string Text, int Caret)? Redo()
    {
        if (!CanRedo) return null;
        var s = _steps[_done++];
        _text = _text[..s.At] + s.In + _text[(s.At + s.Out.Length)..];
        return (_text, s.At + s.In.Length);
    }
}
