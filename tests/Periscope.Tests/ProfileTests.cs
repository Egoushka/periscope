using System.Security.Cryptography;
using Periscope.Profiles;
using Periscope.Sessions;

namespace Periscope.Tests;

public sealed class ProfileTests : IDisposable
{
    private readonly string _dir = Path.Combine(Path.GetTempPath(), "periscope-tests-" + Guid.NewGuid().ToString("N"));
    private static readonly byte[] Key = RandomNumberGenerator.GetBytes(32);

    public void Dispose()
    {
        if (Directory.Exists(_dir))
        {
            Directory.Delete(_dir, true);
        }
    }

    private PeriscopeOptions Opts(byte[]? key) => new("unix:///x", "img", "bridge", _dir, key, "owner", "agent", null, null);

    [Fact]
    public void Crypto_round_trips()
    {
        var plain = "{\"cookies\":[]}"u8.ToArray();
        var blob = ProfileCrypto.Encrypt(Key, plain, "work");
        Assert.DoesNotContain("cookies", System.Text.Encoding.UTF8.GetString(blob));
        Assert.Equal(plain, ProfileCrypto.Decrypt(Key, blob, "work"));
    }

    [Fact]
    public void Crypto_uses_a_fresh_nonce_each_time()
    {
        Assert.NotEqual(ProfileCrypto.Encrypt(Key, [1, 2, 3], "a"), ProfileCrypto.Encrypt(Key, [1, 2, 3], "a"));
    }

    [Fact]
    public void Tampered_blob_fails()
    {
        var blob = ProfileCrypto.Encrypt(Key, [1, 2, 3, 4], "work");
        blob[^1] ^= 1;
        Assert.ThrowsAny<CryptographicException>(() => ProfileCrypto.Decrypt(Key, blob, "work"));
    }

    [Fact]
    public void Wrong_key_wrong_name_and_garbage_fail()
    {
        var blob = ProfileCrypto.Encrypt(Key, [1, 2, 3, 4], "work");
        Assert.ThrowsAny<CryptographicException>(() => ProfileCrypto.Decrypt(RandomNumberGenerator.GetBytes(32), blob, "work"));
        Assert.ThrowsAny<CryptographicException>(() => ProfileCrypto.Decrypt(Key, blob, "other"));
        Assert.ThrowsAny<CryptographicException>(() => ProfileCrypto.Decrypt(Key, [1, 2, 3], "work"));
    }

    [Fact]
    public void Store_saves_lists_loads_and_deletes()
    {
        var store = new ProfileStore(Opts(Key));
        Assert.True(store.Enabled);
        Assert.Empty(store.List());
        store.Save("b-site", "{\"b\":1}");
        store.Save("a-site", "{\"a\":1}");
        Assert.Equal(["a-site", "b-site"], store.List().Select(p => p.Name));
        Assert.Equal("{\"a\":1}", store.LoadState("a-site"));
        Assert.True(store.Exists("a-site"));
        Assert.True(store.Delete("a-site"));
        Assert.False(store.Delete("a-site"));
        Assert.Null(store.LoadState("a-site"));
    }

    [Fact]
    public void Resave_keeps_creation_time()
    {
        var store = new ProfileStore(Opts(Key));
        store.Save("p", "1");
        var created = store.List().Single().CreatedAt;
        store.Save("p", "2");
        Assert.Equal(created, store.List().Single().CreatedAt);
        Assert.Equal("2", store.LoadState("p"));
    }

    [Theory]
    [InlineData("")]
    [InlineData("../evil")]
    [InlineData("a/b")]
    [InlineData(".hidden")]
    public void Bad_names_are_rejected(string name)
    {
        Assert.False(ProfileStore.ValidName(name));
        Assert.Throws<ArgumentException>(() => new ProfileStore(Opts(Key)).Save(name, "x"));
        Assert.Null(new ProfileStore(Opts(Key)).LoadState(name));
    }

    [Fact]
    public void Without_key_profiles_are_disabled()
    {
        var store = new ProfileStore(Opts(null));
        Assert.False(store.Enabled);
        Assert.Throws<InvalidOperationException>(() => store.Save("p", "x"));
        Assert.Empty(store.List());
        Assert.False(store.Exists("p"));
    }

    [Fact]
    public void File_copied_to_another_name_does_not_open()
    {
        var store = new ProfileStore(Opts(Key));
        store.Save("one", "secret");
        File.Copy(Path.Combine(_dir, "profiles", "one.enc"), Path.Combine(_dir, "profiles", "two.enc"));
        Assert.Null(store.LoadState("two"));
        Assert.Equal(["one"], store.List().Select(p => p.Name));
    }

    [Fact]
    public void Store_with_other_key_cannot_read()
    {
        new ProfileStore(Opts(Key)).Save("p", "secret");
        Assert.Null(new ProfileStore(Opts(RandomNumberGenerator.GetBytes(32))).LoadState("p"));
    }

    [Fact]
    public void Engine_registry_measures_mean_and_persists()
    {
        var reg = new EngineRegistry(Opts(null));
        Assert.Equal(0, reg.Estimate("chromium"));
        reg.Record("chromium", 200L * 1024 * 1024);
        reg.Record("chromium", 400L * 1024 * 1024);
        Assert.Equal(300L * 1024 * 1024, reg.Estimate("chromium"));
        var again = new EngineRegistry(Opts(null));
        Assert.Equal(300L * 1024 * 1024, again.Estimate("chromium"));
        var info = again.List().Single(e => e.Name == "chromium");
        Assert.Equal(2, info.Samples);
        Assert.Equal(300, info.FootprintMb);
        Assert.True(EngineRegistry.IsKnown("firefox"));
        Assert.False(EngineRegistry.IsKnown("ie"));
    }
}
