namespace Periscope;

public sealed record PeriscopeOptions(
    string DockerHost,
    string SessionImage,
    string SessionNetwork,
    string DataDir,
    byte[]? ProfileKey,
    string? OwnerToken,
    string? AgentToken,
    string? NotifyUrl,
    string? PublicUrl)
{
    public static PeriscopeOptions From(IConfiguration c)
    {
        static string? Blank(string? s) => string.IsNullOrWhiteSpace(s) ? null : s.Trim();

        byte[]? key = null;
        if (Blank(c["PERISCOPE_PROFILE_KEY"]) is { } b64)
        {
            try
            {
                var raw = Convert.FromBase64String(b64);
                key = raw.Length == 32 ? raw : null;
            }
            catch (FormatException)
            {
                // A malformed key disables profiles instead of guessing.
            }
        }

        return new PeriscopeOptions(
            Blank(c["PERISCOPE_DOCKER_HOST"]) ?? "unix:///var/run/docker.sock",
            Blank(c["PERISCOPE_SESSION_IMAGE"]) ?? "ghcr.io/egoushka/periscope-session:latest",
            Blank(c["PERISCOPE_SESSION_NETWORK"]) ?? "bridge",
            Blank(c["PERISCOPE_DATA_DIR"]) ?? "/data",
            key,
            Blank(c["PERISCOPE_OWNER_TOKEN"]),
            Blank(c["PERISCOPE_AGENT_TOKEN"]),
            Blank(c["PERISCOPE_NOTIFY_URL"]),
            Blank(c["PERISCOPE_PUBLIC_URL"])?.TrimEnd('/'));
    }
}
