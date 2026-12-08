using Periscope.Safety;
using Periscope.Sessions;

namespace Periscope.Tests;

public class StateMachineTests
{
    private static SessionStateMachine Agent()
    {
        var m = new SessionStateMachine();
        m.Ready("agent");
        return m;
    }

    [Fact]
    public void Starts_then_becomes_agent_or_human()
    {
        Assert.Equal(States.Starting, new SessionStateMachine().State);
        Assert.Equal(States.Agent, Agent().State);
        var h = new SessionStateMachine();
        h.Ready("human");
        Assert.Equal(States.Human, h.State);
    }

    [Fact]
    public void Ready_twice_throws()
    {
        Assert.Throws<InvalidStateException>(() => Agent().Ready("agent"));
    }

    [Fact]
    public async Task Handoff_blocks_until_handback()
    {
        var m = Agent();
        var wait = m.BeginHandoff("solve the captcha");
        Assert.Equal(States.NeedsYou, m.State);
        Assert.Equal("solve the captcha", m.HandoffReason);
        Assert.False(wait.IsCompleted);

        m.Handback();

        Assert.Equal(HandoffOutcome.HandedBack, await wait.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(States.Agent, m.State);
        Assert.Null(m.HandoffReason);
    }

    [Fact]
    public async Task Takeover_then_handback_releases_the_wait()
    {
        var m = Agent();
        var wait = m.BeginHandoff("log in");
        m.Takeover();
        Assert.Equal(States.Human, m.State);
        Assert.False(wait.IsCompleted);

        m.Handback();

        Assert.Equal(HandoffOutcome.HandedBack, await wait.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task Close_releases_the_wait_with_closed()
    {
        var m = Agent();
        var wait = m.BeginHandoff("log in");
        m.Close();
        Assert.Equal(HandoffOutcome.Closed, await wait.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(States.Closed, m.State);
    }

    [Fact]
    public void Cancel_returns_browser_to_agent()
    {
        var m = Agent();
        _ = m.BeginHandoff("log in");
        m.CancelHandoff();
        Assert.Equal(States.Agent, m.State);
        Assert.Null(m.HandoffReason);
        m.CancelHandoff();
        Assert.Equal(States.Agent, m.State);
    }

    [Fact]
    public void Invalid_transitions_throw()
    {
        Assert.Throws<InvalidStateException>(() => { _ = new SessionStateMachine().BeginHandoff("x"); });
        Assert.Throws<InvalidStateException>(() => new SessionStateMachine().Takeover());
        Assert.Throws<InvalidStateException>(() => Agent().Handback());
        var m = Agent();
        _ = m.BeginHandoff("x");
        Assert.Throws<InvalidStateException>(() => { _ = m.BeginHandoff("y"); });
        m.Close();
        Assert.Throws<InvalidStateException>(() => m.Takeover());
        Assert.Throws<InvalidStateException>(() => m.Handback());
    }

    [Theory]
    [InlineData("enter your card details", true)]
    [InlineData("type the account password", true)]
    [InlineData("solve the captcha", false)]
    public void Card_and_password_reasons_forbid_text_read_back(string reason, bool noReadBack)
    {
        var m = Agent();
        _ = m.BeginHandoff(reason);
        Assert.Equal(noReadBack, HandoffReasons.IsSensitive(m.HandoffReason!));
    }
}
