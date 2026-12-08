namespace Periscope.Sessions;

public static class States
{
    public const string Starting = "starting";
    public const string Agent = "agent";
    public const string Human = "human";
    public const string NeedsYou = "needs-you";
    public const string Closed = "closed";
}

public enum HandoffOutcome
{
    HandedBack,
    Closed,
}

public sealed class SessionStateMachine
{
    private readonly object _gate = new();
    private TaskCompletionSource<HandoffOutcome>? _pending;

    public string State { get; private set; } = States.Starting;

    public string? HandoffReason { get; private set; }

    public void Ready(string driver)
    {
        lock (_gate)
        {
            Require(State == States.Starting, "session is not starting");
            State = driver == "human" ? States.Human : States.Agent;
        }
    }

    public void Takeover()
    {
        lock (_gate)
        {
            Require(State is States.Agent or States.NeedsYou or States.Human, $"cannot take over a {State} session");
            State = States.Human;
        }
    }

    /// <summary>The agent asks the user to act; the task completes on hand-back or close.</summary>
    public Task<HandoffOutcome> BeginHandoff(string reason)
    {
        lock (_gate)
        {
            Require(State == States.Agent, $"hand-off needs the agent to be driving (state is {State})");
            _pending = new TaskCompletionSource<HandoffOutcome>(TaskCreationOptions.RunContinuationsAsynchronously);
            HandoffReason = reason;
            State = States.NeedsYou;
            return _pending.Task;
        }
    }

    /// <summary>The user gives the browser back; releases a pending hand-off if there is one.</summary>
    public void Handback()
    {
        TaskCompletionSource<HandoffOutcome>? pending;
        lock (_gate)
        {
            Require(State is States.Human or States.NeedsYou, $"nothing to hand back (state is {State})");
            pending = _pending;
            _pending = null;
            HandoffReason = null;
            State = States.Agent;
        }

        pending?.TrySetResult(HandoffOutcome.HandedBack);
    }

    /// <summary>The waiting agent call went away; the browser goes back to the agent.</summary>
    public void CancelHandoff()
    {
        lock (_gate)
        {
            if (_pending is null)
            {
                return;
            }

            _pending = null;
            HandoffReason = null;
            if (State is States.NeedsYou or States.Human)
            {
                State = States.Agent;
            }
        }
    }

    public void Close()
    {
        TaskCompletionSource<HandoffOutcome>? pending;
        lock (_gate)
        {
            pending = _pending;
            _pending = null;
            HandoffReason = null;
            State = States.Closed;
        }

        pending?.TrySetResult(HandoffOutcome.Closed);
    }

    private static void Require(bool ok, string message)
    {
        if (!ok)
        {
            throw new InvalidStateException(message);
        }
    }
}

public sealed class InvalidStateException(string message) : InvalidOperationException(message);
