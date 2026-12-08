namespace Periscope.Sessions;

public sealed record Candidate(string Id, DateTimeOffset IdleSince, bool HasLiveViewer, long MemoryBytes);

public abstract record CapacityDecision
{
    public sealed record Admit : CapacityDecision;

    public sealed record Evict(IReadOnlyList<string> Ids) : CapacityDecision;

    public sealed record Refuse(string Reason) : CapacityDecision;
}

public static class CapacityPlanner
{
    /// <summary>
    /// Fits a new session into live free memory. When it does not fit, closes the longest-idle sessions without a live viewer,
    /// but only if that is enough; otherwise nothing is closed and the open is refused.
    /// </summary>
    public static CapacityDecision Decide(long freeBytes, long needBytes, IEnumerable<Candidate> sessions)
    {
        if (needBytes <= freeBytes)
        {
            return new CapacityDecision.Admit();
        }

        var closable = sessions.Where(s => !s.HasLiveViewer).OrderBy(s => s.IdleSince).ToList();
        var victims = new List<string>();
        var available = freeBytes;
        foreach (var s in closable)
        {
            victims.Add(s.Id);
            available += s.MemoryBytes;
            if (available >= needBytes)
            {
                return new CapacityDecision.Evict(victims);
            }
        }

        var watched = sessions.Count(s => s.HasLiveViewer);
        return new CapacityDecision.Refuse(
            $"not enough free memory: a new session needs about {Mb(needBytes)} MB, {Mb(freeBytes)} MB is free" +
            (closable.Count > 0 ? $", and closing all {closable.Count} idle session(s) would free only {Mb(available - freeBytes)} MB more" : ", and no session can be closed") +
            (watched > 0 ? $"; {watched} session(s) have a live viewer and were kept." : "."));
    }

    private static long Mb(long bytes) => bytes / (1024 * 1024);
}

public interface IMemoryProbe
{
    long AvailableBytes();
}

public sealed class MemoryProbe : IMemoryProbe
{
    public long AvailableBytes()
    {
        var host = ReadMemAvailable(SafeRead("/proc/meminfo"));
        var cgroup = ReadCgroupV2(SafeRead("/sys/fs/cgroup/memory.max"), SafeRead("/sys/fs/cgroup/memory.current"))
                     ?? ReadCgroupV2(SafeRead("/sys/fs/cgroup/memory/memory.limit_in_bytes"), SafeRead("/sys/fs/cgroup/memory/memory.usage_in_bytes"));
        return (cgroup, host) switch
        {
            ({ } c, { } h) => Math.Min(c, h),
            ({ } c, null) => c,
            (null, { } h) => h,
            _ => long.MaxValue,
        };
    }

    /// <summary>Free bytes under a cgroup limit, or null when the cgroup is unlimited or unreadable.</summary>
    internal static long? ReadCgroupV2(string? max, string? current)
    {
        if (max is null || current is null)
        {
            return null;
        }

        max = max.Trim();
        if (max == "max" || !long.TryParse(max, out var limit) || !long.TryParse(current.Trim(), out var used))
        {
            return null;
        }

        // cgroup v1 reports a huge number instead of "max".
        return limit >= long.MaxValue / 2 ? null : Math.Max(0, limit - used);
    }

    internal static long? ReadMemAvailable(string? meminfo)
    {
        foreach (var line in (meminfo ?? "").Split('\n'))
        {
            if (!line.StartsWith("MemAvailable:", StringComparison.Ordinal))
            {
                continue;
            }

            var parts = line.Split(' ', StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length >= 2 && long.TryParse(parts[1], out var kb))
            {
                return kb * 1024;
            }
        }

        return null;
    }

    private static string? SafeRead(string path)
    {
        try
        {
            return File.Exists(path) ? File.ReadAllText(path) : null;
        }
        catch (IOException)
        {
            return null;
        }
    }
}
