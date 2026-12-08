using Yarp.ReverseProxy.Configuration;

namespace Periscope.Infra;

/// <summary>One YARP route per live session: <c>/neko/{id}/</c> goes to that container's Neko on port 8080 with the prefix stripped. WebSockets are upgraded by YARP itself.</summary>
public sealed class NekoRoutes(InMemoryConfigProvider provider)
{
    private readonly object _gate = new();
    private readonly Dictionary<string, (RouteConfig Route, ClusterConfig Cluster)> _entries = [];

    public void Add(string sessionId, string address)
    {
        var cluster = new ClusterConfig
        {
            ClusterId = $"neko-{sessionId}",
            Destinations = new Dictionary<string, DestinationConfig> { ["neko"] = new() { Address = $"http://{address}:8080/" } },
        };
        var route = new RouteConfig
        {
            RouteId = $"neko-{sessionId}",
            ClusterId = cluster.ClusterId,
            Match = new RouteMatch { Path = $"/neko/{sessionId}/{{**rest}}" },
            Transforms = [new Dictionary<string, string> { ["PathRemovePrefix"] = $"/neko/{sessionId}" }],
        };
        lock (_gate)
        {
            _entries[sessionId] = (route, cluster);
            Publish();
        }
    }

    public void Remove(string sessionId)
    {
        lock (_gate)
        {
            if (_entries.Remove(sessionId))
            {
                Publish();
            }
        }
    }

    private void Publish() => provider.Update([.. _entries.Values.Select(e => e.Route)], [.. _entries.Values.Select(e => e.Cluster)]);
}
