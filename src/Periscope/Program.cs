using Periscope;
using Periscope.Api;
using Periscope.Docker;
using Periscope.Infra;
using Periscope.Mcp;
using Periscope.Profiles;
using Periscope.Sessions;
using Yarp.ReverseProxy.Configuration;

var builder = WebApplication.CreateBuilder(args);

builder.Services.AddSingleton(sp => PeriscopeOptions.From(sp.GetRequiredService<IConfiguration>()));
builder.Services.AddHttpClient();
builder.Services.AddHttpContextAccessor();
builder.Services.AddSingleton<IContainerHost, DockerContainerHost>();
builder.Services.AddSingleton<IMemoryProbe, MemoryProbe>();
builder.Services.AddSingleton<EngineRegistry>();
builder.Services.AddSingleton<ProfileStore>();
builder.Services.AddSingleton<Notifier>();
builder.Services.AddSingleton<NekoRoutes>(sp => new NekoRoutes(sp.GetRequiredService<InMemoryConfigProvider>()));
builder.Services.AddSingleton<SessionManager>();
builder.Services.AddReverseProxy().LoadFromMemory([], []);
builder.Services.AddMcpServer().WithHttpTransport(o => o.Stateless = true).WithTools<PeriscopeTools>();

var app = builder.Build();

try
{
    await app.Services.GetRequiredService<SessionManager>().CleanOrphansAsync();
}
catch (Exception e)
{
    app.Logger.LogWarning(e, "orphan cleanup failed; the container host may be unreachable");
}

app.UseWhen(c => c.Request.Path.StartsWithSegments("/mcp"), b => b.UseMiddleware<McpAuthMiddleware>());

// The live-view socket counts as a viewer: a session someone is watching is never evicted for capacity.
app.Use(async (context, next) =>
{
    var segments = context.Request.Path.Value?.Split('/', StringSplitOptions.RemoveEmptyEntries);
    if (context.WebSockets.IsWebSocketRequest && segments is ["neko", var id, ..] && app.Services.GetRequiredService<SessionManager>().Find(id) is { } session)
    {
        session.ViewerConnected();
        try
        {
            await next(context);
        }
        finally
        {
            session.ViewerGone();
        }

        return;
    }

    await next(context);
});

app.UseDefaultFiles();
app.UseStaticFiles();
app.MapRest();
app.MapMcp("/mcp");
app.MapReverseProxy();
app.MapFallback(async context =>
{
    var path = context.Request.Path;
    var file = context.RequestServices.GetRequiredService<IWebHostEnvironment>().WebRootFileProvider.GetFileInfo("index.html");
    if (new[] { "/api", "/mcp", "/neko", "/healthz" }.Any(p => path.StartsWithSegments(p)) || !file.Exists)
    {
        context.Response.StatusCode = StatusCodes.Status404NotFound;
        return;
    }

    context.Response.ContentType = "text/html; charset=utf-8";
    await context.Response.SendFileAsync(file);
});

app.Run();

public partial class Program;
