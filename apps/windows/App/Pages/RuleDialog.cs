using System.Text.Json;

namespace Rivulet.App;

/// <summary>A new rule put together elsewhere: its conditions, where it sends what they match, and which connections that moves. The rules page has a panel of its own.</summary>
public sealed partial class RuleDialog : EditorDialog
{
    private readonly RuleDraft _draft;
    private readonly JsonElement _start;

    protected override bool Dirty => Loses || _draft.Rows.Any(r => r.Text.Length > 0);
    protected override bool Loses => !JsonElement.DeepEquals(_draft.Rule, _start);

    /// <param name="at">The place it is put into.</param>
    public RuleDialog(RulesModel model, KernelStore store, int at, RuleDraft draft)
        : base(new(new(store), () => model.Add(at, draft.Rule), () => draft.Problem(model.Names()), routes: true), L.Get("AddRule"), L.Get("Add"), 560, new EditDesk(store).CanKeep("rules", null))
    {
        (_draft, _start) = (draft, draft.Rule);
        var form = new SchemaForm(store.Catalog, [], Touch);
        var conditions = new RuleConditions(model, true);
        conditions.Show(draft, Touch);
        form.Children.Add(conditions);
        form.Row(L.Get("RouteTo"), RuleParts.Way(model, draft, Touch));
        form.Text(L.Get("Name"), draft.Name, "", t => draft.Name = t);
        form.Row(L.Get("ResolveDomainFirst"), RuleParts.Switch(draft.Resolve, on =>
        {
            draft.Resolve = on;
            Touch();
        }), L.Get("AlsoCheckIPConditionsForDomains"));
        Lay(form);
    }
}
