using System.Security.Cryptography;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace Periscope.Profiles;

public sealed record ProfileInfo(string Name, DateTimeOffset CreatedAt);

public sealed partial class ProfileStore(PeriscopeOptions options)
{
    private sealed record Envelope(DateTimeOffset CreatedAt, string StorageState);

    private string Dir => Path.Combine(options.DataDir, "profiles");

    public bool Enabled => options.ProfileKey is not null;

    public static bool ValidName(string name) => NamePattern().IsMatch(name);

    public IReadOnlyList<ProfileInfo> List()
    {
        if (!Enabled || !Directory.Exists(Dir))
        {
            return [];
        }

        var result = new List<ProfileInfo>();
        foreach (var file in Directory.EnumerateFiles(Dir, "*.enc"))
        {
            var name = Path.GetFileNameWithoutExtension(file);
            if (TryRead(name) is { } e)
            {
                result.Add(new ProfileInfo(name, e.CreatedAt));
            }
        }

        return [.. result.OrderBy(p => p.Name, StringComparer.Ordinal)];
    }

    public bool Exists(string name) => Enabled && ValidName(name) && File.Exists(PathFor(name));

    /// <summary>The decrypted storageState JSON. Only the control plane uses it; it never goes out through MCP or REST.</summary>
    public string? LoadState(string name) => TryRead(name)?.StorageState;

    public void Save(string name, string storageState)
    {
        var key = options.ProfileKey ?? throw new InvalidOperationException("profiles are disabled: PERISCOPE_PROFILE_KEY is not set to 32 base64 bytes");
        if (!ValidName(name))
        {
            throw new ArgumentException("profile names are 1-64 chars of letters, digits, '.', '_' or '-'");
        }

        var created = TryRead(name)?.CreatedAt ?? DateTimeOffset.UtcNow;
        Directory.CreateDirectory(Dir);
        var blob = ProfileCrypto.Encrypt(key, JsonSerializer.SerializeToUtf8Bytes(new Envelope(created, storageState)), name);
        var target = PathFor(name);
        var tmp = target + ".tmp";
        File.WriteAllBytes(tmp, blob);
        File.Move(tmp, target, overwrite: true);
    }

    public bool Delete(string name)
    {
        if (!Exists(name))
        {
            return false;
        }

        File.Delete(PathFor(name));
        return true;
    }

    private Envelope? TryRead(string name)
    {
        if (options.ProfileKey is not { } key || !ValidName(name) || !File.Exists(PathFor(name)))
        {
            return null;
        }

        try
        {
            return JsonSerializer.Deserialize<Envelope>(ProfileCrypto.Decrypt(key, File.ReadAllBytes(PathFor(name)), name));
        }
        catch (CryptographicException)
        {
            return null;
        }
    }

    private string PathFor(string name) => Path.Combine(Dir, name + ".enc");

    [GeneratedRegex(@"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")]
    private static partial Regex NamePattern();
}
