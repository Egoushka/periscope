using System.Text.Json;

namespace Periscope.Sessions;

public sealed record EngineFootprint(int Samples, long MeanBytes, long MaxBytes);

public sealed record EngineInfo(string Name, int Samples, long? FootprintMb);

/// <summary>The engines a session can run, with memory footprints measured from earlier sessions and kept on disk.</summary>
public sealed class EngineRegistry(PeriscopeOptions options)
{
    public static readonly IReadOnlyList<string> Names = ["chromium", "firefox", "webkit"];

    private readonly object _gate = new();
    private Dictionary<string, EngineFootprint>? _cache;

    private string FilePath => Path.Combine(options.DataDir, "engine-footprints.json");

    public static bool IsKnown(string engine) => Names.Contains(engine, StringComparer.Ordinal);

    public IReadOnlyList<EngineInfo> List()
    {
        lock (_gate)
        {
            var data = Load();
            return [.. Names.Select(n => data.TryGetValue(n, out var f) ? new EngineInfo(n, f.Samples, f.MeanBytes / (1024 * 1024)) : new EngineInfo(n, 0, null))];
        }
    }

    /// <summary>Expected bytes for a new session; 0 when nothing has been measured yet. An engine with no samples borrows the largest measured one.</summary>
    public long Estimate(string engine)
    {
        lock (_gate)
        {
            var data = Load();
            if (data.TryGetValue(engine, out var f))
            {
                return f.MeanBytes;
            }

            return data.Count == 0 ? 0 : data.Values.Max(v => v.MeanBytes);
        }
    }

    public void Record(string engine, long bytes)
    {
        if (bytes <= 0)
        {
            return;
        }

        lock (_gate)
        {
            var data = Load();
            data[engine] = data.TryGetValue(engine, out var f)
                ? new EngineFootprint(f.Samples + 1, f.MeanBytes + ((bytes - f.MeanBytes) / (f.Samples + 1)), Math.Max(f.MaxBytes, bytes))
                : new EngineFootprint(1, bytes, bytes);
            Directory.CreateDirectory(options.DataDir);
            var tmp = FilePath + ".tmp";
            File.WriteAllText(tmp, JsonSerializer.Serialize(data));
            File.Move(tmp, FilePath, overwrite: true);
        }
    }

    private Dictionary<string, EngineFootprint> Load()
    {
        if (_cache is not null)
        {
            return _cache;
        }

        try
        {
            _cache = File.Exists(FilePath)
                ? JsonSerializer.Deserialize<Dictionary<string, EngineFootprint>>(File.ReadAllText(FilePath)) ?? []
                : [];
        }
        catch (JsonException)
        {
            _cache = [];
        }

        return _cache;
    }
}
