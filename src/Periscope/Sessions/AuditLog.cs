using System.Text.Json;

namespace Periscope.Sessions;

public sealed record AuditEntry(DateTimeOffset At, string Actor, string Tool, string Summary, string Outcome);

public sealed class AuditLog(string? file)
{
    private readonly List<AuditEntry> _entries = [];
    private readonly object _gate = new();

    public void Add(string actor, string tool, string summary, string outcome)
    {
        var entry = new AuditEntry(DateTimeOffset.UtcNow, actor, tool, summary, outcome);
        lock (_gate)
        {
            _entries.Add(entry);
            if (file is not null)
            {
                Directory.CreateDirectory(Path.GetDirectoryName(file)!);
                File.AppendAllText(file, JsonSerializer.Serialize(entry) + "\n");
            }
        }
    }

    public IReadOnlyList<AuditEntry> Entries()
    {
        lock (_gate)
        {
            return [.. _entries];
        }
    }
}
