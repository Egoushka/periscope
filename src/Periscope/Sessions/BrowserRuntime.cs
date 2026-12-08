using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Playwright;
using Periscope.Safety;

namespace Periscope.Sessions;

public sealed record PageView(string Url, string Title, string Snapshot);

/// <summary>One session's Playwright connection: an isolated context (optionally seeded from a profile) and its tabs.</summary>
public sealed partial class BrowserRuntime : IAsyncDisposable
{
    private readonly IBrowser _browser;
    private readonly ConditionalWeakTable<IPage, string> _sealed = [];
    private IPage _active;

    private BrowserRuntime(IBrowser browser, IBrowserContext context, IPage page)
    {
        _browser = browser;
        Context = context;
        _active = page;
        context.Page += (_, p) =>
        {
            _active = p;
            p.Close += (_, closed) =>
            {
                if (ReferenceEquals(_active, closed))
                {
                    _active = Context.Pages.LastOrDefault(x => !ReferenceEquals(x, closed)) ?? closed;
                }
            };
        };
    }

    public IBrowserContext Context { get; }

    public IPage Page => _active;

    public static async Task<BrowserRuntime> ConnectAsync(IPlaywright pw, string engine, string wsEndpoint, string? storageState)
    {
        var type = engine switch
        {
            "chromium" => pw.Chromium,
            "firefox" => pw.Firefox,
            "webkit" => pw.Webkit,
            _ => throw new ArgumentException($"unknown engine '{engine}'"),
        };
        var browser = await type.ConnectAsync(wsEndpoint, new BrowserTypeConnectOptions { Timeout = 10_000 });
        try
        {
            var context = await browser.NewContextAsync(new BrowserNewContextOptions
            {
                // The page fills the real window the user sees in the live view.
                ViewportSize = ViewportSize.NoViewport,
                StorageState = storageState,
            });
            var page = await context.NewPageAsync();
            return new BrowserRuntime(browser, context, page);
        }
        catch
        {
            await browser.CloseAsync();
            throw;
        }
    }

    public async Task<string> StorageStateAsync() => await Context.StorageStateAsync(new BrowserContextStorageStateOptions { IndexedDB = true });

    public ILocator Ref(string reference)
    {
        if (!RefPattern().IsMatch(reference))
        {
            throw new ArgumentException($"'{reference}' is not an element ref from snapshot");
        }

        return Page.Locator($"aria-ref={reference}");
    }

    public async Task<FieldDescriptor> DescribeAsync(ILocator locator)
    {
        var json = await locator.EvaluateAsync<JsonElement>(DescribeScript);
        string? S(string n) => json.TryGetProperty(n, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() : null;
        return new FieldDescriptor(S("tag"), S("type"), S("autocomplete"), S("name"), S("id"), S("ariaLabel"), S("placeholder"), S("label"),
            json.TryGetProperty("isSubmit", out var sub) && sub.ValueKind == JsonValueKind.True);
    }

    public bool IsSealed(IPage page) => _sealed.TryGetValue(page, out var url) && url == page.Url;

    /// <summary>After a card or password hand-off, the pages the user touched stay unreadable until they navigate away.</summary>
    public void SealPages()
    {
        foreach (var p in Context.Pages)
        {
            _sealed.AddOrUpdate(p, p.Url);
        }
    }

    public async Task<PageView> ViewAsync()
    {
        var page = Page;
        var url = page.Url;
        var title = await page.TitleAsync();
        if (IsSealed(page))
        {
            return new PageView(url, "", "(withheld: this page was touched during a card or password hand-off; navigate elsewhere to read pages again)");
        }

        var snapshot = await page.AriaSnapshotAsync(new PageAriaSnapshotOptions { Mode = AriaSnapshotMode.Ai });
        return new PageView(url, title, snapshot);
    }

    public IReadOnlyList<IPage> Tabs => Context.Pages;

    public bool SelectTab(int index)
    {
        if (index < 0 || index >= Context.Pages.Count)
        {
            return false;
        }

        _active = Context.Pages[index];
        return true;
    }

    public async Task<byte[]> ScreenshotAsync() => await Page.ScreenshotAsync(new PageScreenshotOptions { Type = ScreenshotType.Png });

    public async ValueTask DisposeAsync()
    {
        try
        {
            await Context.CloseAsync();
            await _browser.CloseAsync();
        }
        catch (PlaywrightException)
        {
            // The container is removed right after; a browser that already died is fine.
        }
    }

    private const string DescribeScript = """
        el => {
          const g = n => el.getAttribute(n);
          const labels = el.labels ? Array.from(el.labels).map(l => l.innerText).join(' ') : '';
          const b = el.closest('button,input');
          const isSubmit = !!b && ((b.tagName === 'BUTTON' && b.type === 'submit' && !!b.form) || (b.tagName === 'INPUT' && (b.type === 'submit' || b.type === 'image')));
          return { tag: el.tagName.toLowerCase(), type: el.type ?? g('type'), autocomplete: g('autocomplete'), name: g('name'), id: el.id,
                   ariaLabel: g('aria-label'), placeholder: g('placeholder'), label: labels, isSubmit };
        }
        """;

    [GeneratedRegex("^[A-Za-z0-9]{1,16}$")]
    private static partial Regex RefPattern();
}
