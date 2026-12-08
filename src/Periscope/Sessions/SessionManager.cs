using System.Collections.Concurrent;
using System.Security.Cryptography;
using Microsoft.Playwright;
using Periscope.Docker;
using Periscope.Infra;
using Periscope.Profiles;
using Periscope.Safety;

namespace Periscope.Sessions;

public sealed record OpenRequest(string Engine, string? Profile, string Purpose, string Policy, string Driver, string? AgentName);

/// <summary>The request is understood but must not be done (capacity, policy, unknown profile).</summary>
public sealed class RefusedException(string message) : Exception(message);

public sealed class SessionManager(
    PeriscopeOptions options,
    IContainerHost containers,
    IMemoryProbe memory,
    EngineRegistry engines,
    ProfileStore profiles,
    Notifier notifier,
    NekoRoutes routes,
    ILogger<SessionManager> log) : IAsyncDisposable
{
    private readonly ConcurrentDictionary<string, Session> _sessions = new();
    private readonly SemaphoreSlim _admission = new(1, 1);
    private readonly SemaphoreSlim _playwrightGate = new(1, 1);
    private readonly object _ledgerGate = new();
    private IPlaywright? _playwright;

    private string LedgerPath => Path.Combine(options.DataDir, "containers.txt");

    public IReadOnlyList<Session> List() => [.. _sessions.Values.OrderBy(s => s.CreatedAt)];

    public Session? Find(string id) => _sessions.GetValueOrDefault(id);

    public Session Require(string id) => Find(id) ?? throw new KeyNotFoundException($"no session '{id}'");

    public async Task<Session> OpenAsync(OpenRequest request, CancellationToken ct)
    {
        if (!EngineRegistry.IsKnown(request.Engine))
        {
            throw new ArgumentException($"unknown engine '{request.Engine}' (use {string.Join(", ", EngineRegistry.Names)})");
        }

        if (request.Policy is not (PolicyGuard.Read or PolicyGuard.Act))
        {
            throw new ArgumentException("policy must be 'read' or 'act'");
        }

        if (request.Driver is not ("agent" or "human"))
        {
            throw new ArgumentException("driver must be 'agent' or 'human'");
        }

        string? state = null;
        if (request.Profile is { } profile)
        {
            if (!profiles.Exists(profile))
            {
                throw new RefusedException($"profile '{profile}' does not exist");
            }

            state = profiles.LoadState(profile) ?? throw new RefusedException($"profile '{profile}' cannot be opened (wrong key or damaged file)");
        }

        var id = Convert.ToHexString(RandomNumberGenerator.GetBytes(6)).ToLowerInvariant();
        var session = new Session(id, request.Engine, request.Profile, request.Policy, request.Purpose, request.AgentName, Secret(), Secret())
        {
            Audit = new AuditLog(Path.Combine(options.DataDir, "audit", id + ".jsonl")),
        };

        await _admission.WaitAsync(ct);
        try
        {
            await AdmitAsync(session, ct);
            _sessions[session.Id] = session;
        }
        finally
        {
            _admission.Release();
        }

        try
        {
            await StartAsync(session, request.Driver, state, ct);
        }
        catch
        {
            await CloseAsync(session, null, "system");
            throw;
        }

        session.Audit.Add(request.AgentName ?? "ui", "session_open", $"engine={request.Engine} profile={request.Profile ?? "-"} policy={request.Policy} purpose={request.Purpose}", "ok");
        return session;
    }

    public async Task CloseAsync(Session s, string? saveProfile, string actor)
    {
        if (s.Machine.State == States.Closed)
        {
            return;
        }

        if (saveProfile is not null)
        {
            await SaveProfileAsync(s, saveProfile);
        }

        if (s.ContainerId is not null)
        {
            try
            {
                s.ContainerBytes = await containers.MemoryBytesAsync(s.ContainerId, CancellationToken.None);
                engines.Record(s.Engine, s.ContainerBytes);
            }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                log.LogWarning(e, "could not measure session {Id}", s.Id);
            }
        }

        s.Machine.Close();
        _sessions.TryRemove(s.Id, out _);
        routes.Remove(s.Id);
        if (s.Runtime is { } runtime)
        {
            await runtime.DisposeAsync();
        }

        if (s.ContainerId is { } cid)
        {
            await containers.RemoveAsync(cid, CancellationToken.None);
            Ledger(l => l.Remove(cid));
        }

        s.Audit.Add(actor, "session_close", saveProfile is null ? "closed" : $"closed, saved profile {saveProfile}", "ok");
    }

    public async Task SaveProfileAsync(Session s, string name)
    {
        if (!profiles.Enabled)
        {
            throw new RefusedException("profiles are disabled: PERISCOPE_PROFILE_KEY is not set");
        }

        if (!ProfileStore.ValidName(name))
        {
            throw new ArgumentException("profile names are 1-64 chars of letters, digits, '.', '_' or '-'");
        }

        var runtime = s.Runtime ?? throw new InvalidStateException("the session browser is not connected");
        profiles.Save(name, await runtime.StorageStateAsync());
        s.Audit.Add("ui", "profile_save", $"saved as {name}", "ok");
    }

    public void Takeover(Session s, string actor)
    {
        s.Machine.Takeover();
        s.Touch();
        s.Audit.Add(actor, "takeover", "person took the browser", "ok");
    }

    public void Handback(Session s, string actor)
    {
        // Sealing precedes the release so the waiting agent can never read the touched pages.
        if (s.Machine.HandoffReason is { } reason && HandoffReasons.IsSensitive(reason))
        {
            s.Runtime?.SealPages();
        }

        s.Machine.Handback();
        s.Touch();
        s.Audit.Add(actor, "handback", "person gave the browser back", "ok");
    }

    /// <summary>Blocks until the person hands back (or the session closes). Cancelling the call returns the browser to the agent.</summary>
    public async Task<HandoffOutcome> HandoffAsync(Session s, string reason, string actor, CancellationToken ct)
    {
        var wait = s.Machine.BeginHandoff(reason);
        s.Audit.Add(actor, "handoff", $"asked the person to act: {reason}", "waiting");
        await notifier.HandoffAsync(s);
        try
        {
            return await wait.WaitAsync(ct);
        }
        catch (OperationCanceledException)
        {
            s.Machine.CancelHandoff();
            throw;
        }
    }

    public async Task<IPlaywright> PlaywrightAsync()
    {
        await _playwrightGate.WaitAsync();
        try
        {
            return _playwright ??= await Playwright.CreateAsync();
        }
        finally
        {
            _playwrightGate.Release();
        }
    }

    /// <summary>Removes session containers left by a previous run of the control plane.</summary>
    public async Task CleanOrphansAsync()
    {
        string[] ids;
        lock (_ledgerGate)
        {
            ids = File.Exists(LedgerPath) ? File.ReadAllLines(LedgerPath) : [];
        }

        foreach (var id in ids.Where(i => i.Length > 0))
        {
            try
            {
                await containers.RemoveAsync(id, CancellationToken.None);
            }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                log.LogWarning(e, "could not remove orphan container {Id}", id);
            }
        }

        lock (_ledgerGate)
        {
            if (File.Exists(LedgerPath))
            {
                File.Delete(LedgerPath);
            }
        }
    }

    public async ValueTask DisposeAsync()
    {
        foreach (var s in _sessions.Values)
        {
            try
            {
                await CloseAsync(s, null, "system");
            }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                log.LogWarning(e, "could not close session {Id} on shutdown", s.Id);
            }
        }

        _playwright?.Dispose();
    }

    private async Task AdmitAsync(Session session, CancellationToken ct)
    {
        var estimate = engines.Estimate(session.Engine);
        if (estimate <= 0)
        {
            // Nothing measured yet for any engine: the first sessions teach the registry.
            return;
        }

        var starting = _sessions.Values.Where(s => s.Machine.State == States.Starting).Sum(s => s.ReservedBytes);
        var need = estimate + starting;
        var candidates = _sessions.Values
            .Where(s => s.Machine.State is States.Agent or States.Human or States.NeedsYou)
            .Select(s => new Candidate(s.Id, s.LastActivityAt, s.HasLiveViewer, s.ContainerBytes));
        switch (CapacityPlanner.Decide(memory.AvailableBytes(), need, candidates))
        {
            case CapacityDecision.Refuse refuse:
                throw new RefusedException(refuse.Reason);
            case CapacityDecision.Evict evict:
                foreach (var id in evict.Ids)
                {
                    if (Find(id) is { } victim)
                    {
                        await CloseAsync(victim, null, "system");
                        victim.Audit.Add("system", "evicted", $"closed to make room for session {session.Id}", "ok");
                    }
                }

                break;
        }

        session.ReservedBytes = estimate;
        ct.ThrowIfCancellationRequested();
    }

    private async Task StartAsync(Session s, string driver, string? storageState, CancellationToken ct)
    {
        var info = await containers.StartAsync(new ContainerSpec(s.Id, s.Engine, options.SessionImage, options.SessionNetwork, s.ViewerPassword, s.AdminPassword), ct);
        s.ContainerId = info.Id;
        s.Address = info.Address;
        Ledger(l => l.Add(info.Id));
        routes.Add(s.Id, info.Address);

        var pw = await PlaywrightAsync();
        while (true)
        {
            ct.ThrowIfCancellationRequested();
            try
            {
                s.Runtime = await BrowserRuntime.ConnectAsync(pw, s.Engine, $"ws://{info.Address}:3000/pw", storageState);
                break;
            }
            catch (Exception e) when (e is PlaywrightException or TimeoutException)
            {
                // The browser server needs a moment after the container starts; give up only when the container is gone.
                if (!await containers.IsRunningAsync(info.Id, ct))
                {
                    throw new InvalidOperationException("the session container stopped before its browser was reachable", e);
                }

                await Task.Delay(TimeSpan.FromSeconds(1), ct);
            }
        }

        s.ContainerBytes = await containers.MemoryBytesAsync(info.Id, ct);
        if (engines.Estimate(s.Engine) == 0)
        {
            engines.Record(s.Engine, s.ContainerBytes);
        }

        s.ReservedBytes = 0;
        s.Machine.Ready(driver);
    }

    private void Ledger(Action<HashSet<string>> change)
    {
        lock (_ledgerGate)
        {
            var ids = File.Exists(LedgerPath) ? File.ReadAllLines(LedgerPath).Where(l => l.Length > 0).ToHashSet() : [];
            change(ids);
            Directory.CreateDirectory(options.DataDir);
            File.WriteAllLines(LedgerPath, ids);
        }
    }

    private static string Secret() => Convert.ToBase64String(RandomNumberGenerator.GetBytes(18)).Replace('+', '-').Replace('/', '_');
}
