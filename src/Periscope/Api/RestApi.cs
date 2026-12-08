using Periscope.Profiles;
using Periscope.Safety;
using Periscope.Sessions;

namespace Periscope.Api;

public sealed record CreateSession(string Engine, string? Profile, string? Purpose, string? Policy, string? Driver);

public static class RestApi
{
    private const string UiActor = "you";

    public static void MapRest(this IEndpointRouteBuilder app)
    {
        app.MapGet("/healthz", () => Results.Text("ok"));

        var api = app.MapGroup("/api");
        api.MapGet("/engines", (EngineRegistry engines) => engines.List());
        api.MapGet("/sessions", (SessionManager m) => m.List().Select(s => s.ToDto()));
        api.MapGet("/sessions/{id}", (SessionManager m, string id) => Guarded(() => Results.Ok(m.Require(id).ToDto())));

        api.MapPost("/sessions", (SessionManager m, CreateSession body, CancellationToken ct) => GuardedAsync(async () =>
        {
            var s = await m.OpenAsync(new OpenRequest(body.Engine, body.Profile, body.Purpose ?? "", body.Policy ?? PolicyGuard.Act, body.Driver ?? "human", null), ct);
            return Results.Ok(s.ToDto());
        }));

        api.MapDelete("/sessions/{id}", (SessionManager m, string id, string? saveProfile) => GuardedAsync(async () =>
        {
            await m.CloseAsync(m.Require(id), string.IsNullOrWhiteSpace(saveProfile) ? null : saveProfile, UiActor);
            return Results.NoContent();
        }));

        api.MapPost("/sessions/{id}/takeover", (SessionManager m, string id) => Guarded(() =>
        {
            var s = m.Require(id);
            m.Takeover(s, UiActor);
            return Results.Ok(s.ToDto());
        }));

        api.MapPost("/sessions/{id}/handback", (SessionManager m, string id) => Guarded(() =>
        {
            var s = m.Require(id);
            m.Handback(s, UiActor);
            return Results.Ok(s.ToDto());
        }));

        api.MapGet("/sessions/{id}/actions", (SessionManager m, string id) => Guarded(() => Results.Ok(m.Require(id).Audit.Entries())));

        api.MapGet("/sessions/{id}/screenshot", (SessionManager m, string id) => GuardedAsync(async () =>
        {
            var runtime = m.Require(id).Runtime ?? throw new InvalidStateException("the session browser is not connected");
            return Results.File(await runtime.ScreenshotAsync(), "image/png");
        }));

        api.MapGet("/profiles", (ProfileStore p) => p.List());

        api.MapPost("/profiles/{name}/save-from/{sessionId}", (SessionManager m, string name, string sessionId) => GuardedAsync(async () =>
        {
            await m.SaveProfileAsync(m.Require(sessionId), name);
            return Results.NoContent();
        }));

        api.MapDelete("/profiles/{name}", (ProfileStore p, string name) => p.Delete(name) ? Results.NoContent() : Results.NotFound(new { error = $"no profile '{name}'" }));
    }

    private static IResult Guarded(Func<IResult> run)
    {
        try
        {
            return run();
        }
        catch (Exception e) when (Map(e) is { } result)
        {
            return result;
        }
    }

    private static async Task<IResult> GuardedAsync(Func<Task<IResult>> run)
    {
        try
        {
            return await run();
        }
        catch (Exception e) when (Map(e) is { } result)
        {
            return result;
        }
    }

    private static IResult? Map(Exception e) => e switch
    {
        KeyNotFoundException => Results.NotFound(new { error = e.Message }),
        ArgumentException => Results.BadRequest(new { error = e.Message }),
        RefusedException or InvalidStateException => Results.Conflict(new { error = e.Message }),
        _ => null,
    };
}
