namespace Rivulet;

/// <summary>What stays in its order when a list is arranged anew.</summary>
public static class Sequence
{
    /// <summary>Of things by the places they had, in the order they are in now, the most that never pass each other: by where they are now.</summary>
    public static HashSet<int> Kept(IReadOnlyList<int> were)
    {
        int[] length = new int[were.Count], before = new int[were.Count];
        int last = -1;
        for (int i = 0; i < were.Count; i++)
        {
            (length[i], before[i]) = (1, -1);
            for (int j = 0; j < i; j++) if (were[j] < were[i] && length[j] >= length[i]) (length[i], before[i]) = (length[j] + 1, j);
            if (last < 0 || length[i] > length[last]) last = i;
        }
        HashSet<int> kept = [];
        for (; last >= 0; last = before[last]) kept.Add(last);
        return kept;
    }
}
