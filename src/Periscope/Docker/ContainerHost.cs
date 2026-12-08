using Docker.DotNet;
using Docker.DotNet.Models;

namespace Periscope.Docker;

public sealed record ContainerSpec(string SessionId, string Engine, string Image, string Network, string ViewerPassword, string AdminPassword);

public sealed record ContainerInfo(string Id, string Address);

/// <summary>The only container operations the control plane uses: create, start, stop, remove (plus read-only inspect and stats).</summary>
public interface IContainerHost
{
    Task<ContainerInfo> StartAsync(ContainerSpec spec, CancellationToken ct);

    Task<bool> IsRunningAsync(string id, CancellationToken ct);

    Task<long> MemoryBytesAsync(string id, CancellationToken ct);

    Task RemoveAsync(string id, CancellationToken ct);
}

public sealed class DockerContainerHost(PeriscopeOptions options) : IContainerHost, IDisposable
{
    private const long ShmBytes = 1073741824;
    private readonly Lazy<DockerClient> _client = new(() => new DockerClientConfiguration(new Uri(options.DockerHost)).CreateClient());

    public async Task<ContainerInfo> StartAsync(ContainerSpec spec, CancellationToken ct)
    {
        var docker = _client.Value;
        var created = await docker.Containers.CreateContainerAsync(new CreateContainerParameters
        {
            Image = spec.Image,
            Labels = new Dictionary<string, string>
            {
                ["periscope.session"] = "true",
                ["periscope.session.id"] = spec.SessionId,
            },
            Env =
            [
                $"ENGINE={spec.Engine}",
                $"NEKO_MEMBER_MULTIUSER_USER_PASSWORD={spec.ViewerPassword}",
                $"NEKO_MEMBER_MULTIUSER_ADMIN_PASSWORD={spec.AdminPassword}",
            ],
            HostConfig = new HostConfig
            {
                NetworkMode = spec.Network,
                ShmSize = ShmBytes,
                ExtraHosts = ["host.docker.internal:host-gateway"],
            },
        }, ct);

        try
        {
            await docker.Containers.StartContainerAsync(created.ID, new ContainerStartParameters(), ct);
            var inspect = await docker.Containers.InspectContainerAsync(created.ID, ct);
            var net = inspect.NetworkSettings.Networks.TryGetValue(spec.Network, out var n) ? n : inspect.NetworkSettings.Networks.Values.FirstOrDefault();
            if (net is null || string.IsNullOrEmpty(net.IPAddress))
            {
                throw new InvalidOperationException($"container has no address on network '{spec.Network}'");
            }

            return new ContainerInfo(created.ID, net.IPAddress);
        }
        catch
        {
            await RemoveAsync(created.ID, CancellationToken.None);
            throw;
        }
    }

    public async Task<bool> IsRunningAsync(string id, CancellationToken ct)
    {
        var inspect = await _client.Value.Containers.InspectContainerAsync(id, ct);
        return inspect.State.Running;
    }

    public async Task<long> MemoryBytesAsync(string id, CancellationToken ct)
    {
        ContainerStatsResponse? last = null;
        await _client.Value.Containers.GetContainerStatsAsync(
            id,
            new ContainerStatsParameters { Stream = false, OneShot = true },
            new Progress<ContainerStatsResponse>(r => last = r),
            ct);
        if (last?.MemoryStats is not { } mem)
        {
            return 0;
        }

        // Page cache is reclaimable, so it is not part of what the session needs.
        var cache = 0UL;
        if (mem.Stats is not null)
        {
            if (!mem.Stats.TryGetValue("inactive_file", out cache))
            {
                mem.Stats.TryGetValue("total_inactive_file", out cache);
            }
        }

        return (long)(mem.Usage > cache ? mem.Usage - cache : mem.Usage);
    }

    public async Task RemoveAsync(string id, CancellationToken ct)
    {
        var docker = _client.Value;
        try
        {
            await docker.Containers.StopContainerAsync(id, new ContainerStopParameters { WaitBeforeKillSeconds = 3 }, ct);
        }
        catch (DockerApiException)
        {
            // Already stopped or gone; removal below decides.
        }

        try
        {
            await docker.Containers.RemoveContainerAsync(id, new ContainerRemoveParameters { Force = true, RemoveVolumes = true }, ct);
        }
        catch (DockerContainerNotFoundException)
        {
        }
    }

    public void Dispose()
    {
        if (_client.IsValueCreated)
        {
            _client.Value.Dispose();
        }
    }
}
