using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

namespace Periscope.Mcp;

public enum Tier
{
    /// <summary>Yehor's own agents: act sessions and profiles.</summary>
    Owner,

    /// <summary>Any other agent: read sessions, no profiles.</summary>
    Reader,
}

public sealed record Caller(Tier Tier, string Agent);

public static partial class McpAuth
{
    public const string AgentHeader = "X-Periscope-Agent";
    private const string ItemKey = "periscope.caller";

    /// <summary>The tier a Bearer header earns, or null. A tier whose token is not configured never matches.</summary>
    public static Tier? Authenticate(string? authorization, PeriscopeOptions options)
    {
        const string prefix = "Bearer ";
        if (authorization is null || !authorization.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
        {
            return null;
        }

        var presented = authorization[prefix.Length..].Trim();
        if (presented.Length == 0)
        {
            return null;
        }

        // Check both so timing does not reveal which tier exists.
        var owner = Matches(presented, options.OwnerToken);
        var reader = Matches(presented, options.AgentToken);
        return owner ? Tier.Owner : reader ? Tier.Reader : null;
    }

    public static string AgentName(string? header)
    {
        var name = header?.Trim() ?? "";
        return name.Length is > 0 and <= 64 && NamePattern().IsMatch(name) ? name : "agent";
    }

    public static void Remember(HttpContext context, Caller caller) => context.Items[ItemKey] = caller;

    public static Caller? From(HttpContext? context) => context?.Items.TryGetValue(ItemKey, out var c) == true ? c as Caller : null;

    private static bool Matches(string presented, string? expected)
    {
        if (expected is null)
        {
            return false;
        }

        var a = SHA256.HashData(Encoding.UTF8.GetBytes(presented));
        var b = SHA256.HashData(Encoding.UTF8.GetBytes(expected));
        return CryptographicOperations.FixedTimeEquals(a, b);
    }

    [GeneratedRegex(@"^[A-Za-z0-9._ -]+$")]
    private static partial Regex NamePattern();
}

/// <summary>Bearer on every /mcp request, fail closed. A browser always sends Origin, so rejecting it is the DNS-rebinding guard.</summary>
public sealed class McpAuthMiddleware(RequestDelegate next, PeriscopeOptions options)
{
    public async Task InvokeAsync(HttpContext context)
    {
        if (context.Request.Headers.ContainsKey("Origin"))
        {
            context.Response.StatusCode = StatusCodes.Status403Forbidden;
            return;
        }

        if (McpAuth.Authenticate(context.Request.Headers.Authorization, options) is not { } tier)
        {
            context.Response.StatusCode = StatusCodes.Status401Unauthorized;
            context.Response.Headers.WWWAuthenticate = "Bearer";
            return;
        }

        McpAuth.Remember(context, new Caller(tier, McpAuth.AgentName(context.Request.Headers[McpAuth.AgentHeader])));
        await next(context);
    }
}
