using System.Net.Http.Json;
using Periscope.Sessions;

namespace Periscope.Infra;

public sealed class Notifier(PeriscopeOptions options, IHttpClientFactory http, ILogger<Notifier> log)
{
    public async Task HandoffAsync(Session s)
    {
        if (options.NotifyUrl is not { } url)
        {
            return;
        }

        try
        {
            using var client = http.CreateClient();
            var link = options.PublicUrl is { } pub ? $"{pub}/sessions/{s.Id}" : $"/sessions/{s.Id}";
            using var response = await client.PostAsJsonAsync(url, new
            {
                @event = "handoff",
                session = s.Id,
                engine = s.Engine,
                agent = s.ActorName,
                purpose = s.Purpose,
                reason = s.Machine.HandoffReason,
                url = link,
                text = $"Periscope: {s.ActorName} needs you ({s.Machine.HandoffReason}). {link}",
            });
            response.EnsureSuccessStatusCode();
        }
        catch (Exception e) when (e is HttpRequestException or TaskCanceledException)
        {
            log.LogWarning(e, "hand-off notification failed");
        }
    }
}
