using Periscope.Mcp;

namespace Periscope.Tests;

public class McpAuthTests
{
    private static PeriscopeOptions Opts(string? owner, string? agent) => new("h", "i", "n", "/d", null, owner, agent, null, null);

    [Fact]
    public void Owner_and_reader_tokens_earn_their_tiers()
    {
        var o = Opts("owner-secret", "agent-secret");
        Assert.Equal(Tier.Owner, McpAuth.Authenticate("Bearer owner-secret", o));
        Assert.Equal(Tier.Reader, McpAuth.Authenticate("Bearer agent-secret", o));
        Assert.Equal(Tier.Owner, McpAuth.Authenticate("bearer owner-secret ", o));
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("Bearer ")]
    [InlineData("Bearer nope")]
    [InlineData("owner-secret")]
    [InlineData("Basic owner-secret")]
    public void Missing_or_wrong_header_is_rejected(string? header)
    {
        Assert.Null(McpAuth.Authenticate(header, Opts("owner-secret", "agent-secret")));
    }

    [Fact]
    public void Unconfigured_tier_fails_closed()
    {
        var none = Opts(null, null);
        Assert.Null(McpAuth.Authenticate("Bearer anything", none));
        Assert.Null(McpAuth.Authenticate("Bearer ", none));
        var onlyOwner = Opts("o", null);
        Assert.Equal(Tier.Owner, McpAuth.Authenticate("Bearer o", onlyOwner));
        Assert.Null(McpAuth.Authenticate("Bearer a", onlyOwner));
    }

    [Fact]
    public void Same_token_for_both_tiers_is_owner()
    {
        Assert.Equal(Tier.Owner, McpAuth.Authenticate("Bearer same", Opts("same", "same")));
    }

    [Theory]
    [InlineData("claude-code", "claude-code")]
    [InlineData("  my agent 1 ", "my agent 1")]
    [InlineData(null, "agent")]
    [InlineData("", "agent")]
    [InlineData("<script>", "agent")]
    [InlineData("a\nb", "agent")]
    public void Agent_name_is_sanitised(string? header, string expected)
    {
        Assert.Equal(expected, McpAuth.AgentName(header));
    }

    [Fact]
    public void Overlong_agent_name_falls_back()
    {
        Assert.Equal("agent", McpAuth.AgentName(new string('a', 65)));
        Assert.Equal(new string('a', 64), McpAuth.AgentName(new string('a', 64)));
    }
}
