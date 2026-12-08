namespace Periscope.Sessions;

public sealed record SessionDto(
    string Id,
    string Engine,
    string? Profile,
    string Policy,
    string Purpose,
    string State,
    string Driver,
    string? Url,
    string ViewerUrl,
    string? HandoffReason,
    DateTimeOffset CreatedAt,
    DateTimeOffset LastActivityAt,
    long ContainerMemoryMb,
    string? AgentName);

public sealed class Session(string id, string engine, string? profile, string policy, string purpose, string? agentName, string viewerPassword, string adminPassword)
{
    private long _lastActivityTicks = DateTimeOffset.UtcNow.UtcTicks;
    private int _viewers;

    public string Id { get; } = id;

    public string Engine { get; } = engine;

    public string? Profile { get; } = profile;

    public string Policy { get; } = policy;

    public string Purpose { get; } = purpose;

    public string? AgentName { get; } = agentName;

    public string ViewerPassword { get; } = viewerPassword;

    public string AdminPassword { get; } = adminPassword;

    public DateTimeOffset CreatedAt { get; } = DateTimeOffset.UtcNow;

    public SessionStateMachine Machine { get; } = new();

    public required AuditLog Audit { get; init; }

    public string? ContainerId { get; set; }

    public string? Address { get; set; }

    public long ContainerBytes { get; set; }

    public long ReservedBytes { get; set; }

    public BrowserRuntime? Runtime { get; set; }

    public int Viewers => Volatile.Read(ref _viewers);

    public DateTimeOffset LastActivityAt => new(Interlocked.Read(ref _lastActivityTicks), TimeSpan.Zero);

    /// <summary>A person is looking: a proxied live-view socket is open, or they are driving.</summary>
    public bool HasLiveViewer => Viewers > 0 || Machine.State is States.Human or States.NeedsYou;

    public void Touch() => Interlocked.Exchange(ref _lastActivityTicks, DateTimeOffset.UtcNow.UtcTicks);

    public void ViewerConnected()
    {
        Interlocked.Increment(ref _viewers);
        Touch();
    }

    public void ViewerGone()
    {
        Interlocked.Decrement(ref _viewers);
        Touch();
    }

    public string ViewerUrl => $"/neko/{Id}/?usr=user&pwd={Uri.EscapeDataString(ViewerPassword)}";

    public string ActorName => AgentName ?? "agent";

    public SessionDto ToDto()
    {
        var state = Machine.State;
        return new SessionDto(
            Id, Engine, Profile, Policy, Purpose, state,
            state is States.Human or States.NeedsYou ? "human" : "agent",
            Runtime?.Page.Url, ViewerUrl, Machine.HandoffReason, CreatedAt, LastActivityAt, ContainerBytes / (1024 * 1024), AgentName);
    }
}
