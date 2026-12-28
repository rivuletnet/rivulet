namespace Rivulet.Control;

public static class RuntimeStates
{
    /// <summary>
    /// Every member of every group by its name: the kernel names a subscription all of whose nodes
    /// are members once, not each of them again.
    /// </summary>
    public static RuntimeState Expanded(this RuntimeState state) => state with
    {
        Groups = state.Groups.ToDictionary(p => p.Key, p => p.Value is { Subscriptions: { Count: > 0 } whole } g ? g with { Members = Expanded(state, g.Members, whole), Subscriptions = null } : p.Value),
    };

    private static List<string> Expanded(RuntimeState state, IReadOnlyList<string> own, IReadOnlyList<WholeSubscription> whole)
    {
        var members = new List<string>();
        int taken = 0;
        foreach (var source in whole)
        {
            int at = Math.Clamp((int)source.At, taken, own.Count);
            members.AddRange(own.Skip(taken).Take(at - taken));
            taken = at;
            members.AddRange((state.Subscriptions?.GetValueOrDefault(source.Name) ?? []).Select(n => n.Name));
        }
        members.AddRange(own.Skip(taken));
        return members;
    }
}
