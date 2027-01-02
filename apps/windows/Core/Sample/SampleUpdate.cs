using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A newer version of the app in the sample.</summary>
internal static class SampleUpdate
{
    private const ulong Size = 98_566_144;
    /// <summary>Its license is another one, which comes out as the service unpacks it.</summary>
    private const string Agreed = "-license";
    private static readonly TimeSpan Soon = TimeSpan.FromMilliseconds(900), Step = TimeSpan.FromMilliseconds(500);

    public static void Fill(JsonObject answers, string scene)
    {
        var status = new JsonObject { ["daily"] = true, ["downloaded"] = 0UL, ["phase"] = "current" };
        answers[Methods.UpdateStatus.Name] = status;
        if (!scene.EndsWith("-open", StringComparison.Ordinal)) answers["daemon.info"]!["features"]!.AsArray().Add(Methods.UpdateInstall.Name);
        if (scene.EndsWith("-next", StringComparison.Ordinal)) return;
        Ready(status);
        if (scene.EndsWith("-failed", StringComparison.Ordinal)) Fail(status);
    }

    private static void Ready(JsonObject status)
    {
        (status["phase"], status["downloaded"], status["path"]) = ("ready", Size, @"C:\ProgramData\Rivulet\state\updates\Rivulet-setup.exe");
        status.Remove("error");
        status["release"] ??= new JsonObject
        {
            ["filename"] = "Rivulet-setup.exe", ["minimum_os"] = "Windows 10 21H2 (build 19044)", ["published"] = 1, ["sha256"] = "", ["size"] = Size, ["version"] = "99.1.0",
            ["summary"] = "- 首页的线路图更清楚，慢在哪一段直接标出来\n- 规则可以加注释，也能给几条规则写一个小标题\n- 没在使用的配置也能改节点、分组和规则\n- 修复睡眠醒来后偶尔要等几秒才能上网\n- 修复从通知区域打开时窗口被别的程序挡住",
        };
    }

    private static void Fail(JsonObject status)
    {
        (status["phase"], status["error"]) = ("failed", "update failed, previous version restored: new kernel did not become ready");
        status.Remove("path");
    }

    private static void Go(JsonObject status, string phase, ulong downloaded)
    {
        (status["phase"], status["downloaded"]) = (phase, downloaded);
        status.Remove("path");
        status.Remove("error");
    }

    /// <summary>What happens on a call, each after a while.</summary>
    public static IEnumerable<(TimeSpan After, Action Next)> Steps(JsonObject answers, string scene, string method, UpdateSettings? settings)
    {
        var status = answers[Methods.UpdateStatus.Name]!.AsObject();
        bool here = status["downloaded"]!.GetValue<ulong>() == Size;
        if (settings is not null) yield return (TimeSpan.Zero, () => status["daily"] = settings.Daily);
        else if (method == Methods.UpdateCheck.Name)
        {
            yield return (TimeSpan.Zero, () => Go(status, "checking", here ? Size : 0));
            yield return (Soon, () =>
            {
                Ready(status);
                if (!here) Go(status, "available", 0);
            });
        }
        else if (method == Methods.UpdateDownload.Name)
        {
            yield return (TimeSpan.Zero, () => Go(status, "downloading", 0));
            // Unless it is cancelled meanwhile.
            void Next(Action next)
            {
                if (status["phase"]!.GetValue<string>() == "downloading") next();
            }
            for (ulong part = 14; part < 100; part += 14)
            {
                ulong have = Size * part / 100;
                yield return (Step, () => Next(() => Go(status, "downloading", have)));
            }
            yield return (Step, () => Next(() => Ready(status)));
        }
        else if (method == Methods.UpdateCancel.Name) yield return (TimeSpan.Zero, () => Go(status, "available", 0));
        else if (method == Methods.UpdateInstall.Name) yield return (Soon * 2, () =>
        {
            if (scene.EndsWith(Agreed, StringComparison.Ordinal)) (status["reason_code"], status["path"]) = ("update.license_changed", @"C:\Program Files\Rivulet\Installers\Rivulet-setup.exe");
            else Fail(status);
        });
    }
}
