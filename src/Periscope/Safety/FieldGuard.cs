using System.Text.RegularExpressions;

namespace Periscope.Safety;

public sealed record FieldDescriptor(
    string? Tag,
    string? Type,
    string? Autocomplete,
    string? Name,
    string? Id,
    string? AriaLabel,
    string? Placeholder,
    string? Label,
    bool IsSubmit = false);

public static partial class FieldGuard
{
    public const string HandoffAdvice = "Never type secrets yourself: call handoff(reason) so the user enters it, then continue after the hand-back.";

    /// <summary>Returns a refusal text naming <c>handoff</c> when the field looks like a secret, else null.</summary>
    public static string? Refusal(FieldDescriptor f)
    {
        var kind = Classify(f);
        return kind is null ? null : $"Refused: this looks like a {kind} field. {HandoffAdvice}";
    }

    internal static string? Classify(FieldDescriptor f)
    {
        if (string.Equals(f.Type, "password", StringComparison.OrdinalIgnoreCase))
        {
            return "password";
        }

        foreach (var token in (f.Autocomplete ?? "").Split(' ', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            var t = token.ToLowerInvariant();
            if (t is "current-password" or "new-password")
            {
                return "password";
            }

            if (t == "one-time-code")
            {
                return "one-time code";
            }

            if (t == "cc-csc")
            {
                return "card security code";
            }

            if (t.StartsWith("cc-", StringComparison.Ordinal))
            {
                return "payment card";
            }
        }

        var text = Separators().Replace(string.Join(' ', f.Name, f.Id, f.AriaLabel, f.Placeholder, f.Label), " ");
        if (Password().IsMatch(text))
        {
            return "password";
        }

        if (CardSecurity().IsMatch(text))
        {
            return "card security code";
        }

        if (Card().IsMatch(text))
        {
            return "payment card";
        }

        return OneTime().IsMatch(text) ? "one-time code" : null;
    }

    [GeneratedRegex("[^A-Za-z0-9]+")]
    private static partial Regex Separators();

    [GeneratedRegex(@"pass(word|wd|code|phrase)|\bpwd\b", RegexOptions.IgnoreCase)]
    private static partial Regex Password();

    [GeneratedRegex(@"\bcv[cvn]2?\b|\bcsc\b|security ?code|card ?verification", RegexOptions.IgnoreCase)]
    private static partial Regex CardSecurity();

    [GeneratedRegex(@"\bcard ?(number|num|no|nr|exp)|\bcc ?(num|number|no|exp)|\bccnum\b|credit ?card", RegexOptions.IgnoreCase)]
    private static partial Regex Card();

    [GeneratedRegex(@"\botp\b|\btotp\b|one ?time|verification ?code|auth(entication)? ?code|\b2fa\b|\bmfa\b|\bsms ?code|\bpin\b", RegexOptions.IgnoreCase)]
    private static partial Regex OneTime();
}

public static partial class HandoffReasons
{
    /// <summary>A card or password hand-off: the pages the user touches are never read back as text.</summary>
    public static bool IsSensitive(string reason) => Sensitive().IsMatch(reason);

    [GeneratedRegex(@"pass(word|code|wd)|\bpwd\b|\bcard|\bcvc\b|\bcvv\b|credit|debit|payment|\botp\b|one.?time|\bpin\b|security code", RegexOptions.IgnoreCase)]
    private static partial Regex Sensitive();
}

public static class PolicyGuard
{
    public const string Read = "read";
    public const string Act = "act";

    public static string? CheckTyping(string policy) =>
        policy == Read ? "Refused: this session has the read policy (no form typing). Open an act session to fill forms." : null;

    public static string? CheckClick(string policy, FieldDescriptor target) =>
        policy == Read && target.IsSubmit ? "Refused: this session has the read policy (no submit). Open an act session to submit forms." : null;
}

public static class Untrusted
{
    public const string Tag = "untrusted-page-content";

    public static string Wrap(string text, string? url = null)
    {
        // Page text must not be able to close the marker early.
        var safe = text.Replace("<" + Tag, "<​" + Tag, StringComparison.OrdinalIgnoreCase)
                       .Replace("</" + Tag, "</​" + Tag, StringComparison.OrdinalIgnoreCase);
        var attr = url is null ? "" : $" url=\"{url.Replace("\"", "%22", StringComparison.Ordinal)}\"";
        return $"<{Tag}{attr}>\n{safe}\n</{Tag}>";
    }
}
