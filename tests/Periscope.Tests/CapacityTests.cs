using Periscope.Sessions;

namespace Periscope.Tests;

public class CapacityTests
{
    private const long Mb = 1024 * 1024;
    private static readonly DateTimeOffset T0 = new(2026, 1, 1, 0, 0, 0, TimeSpan.Zero);

    private static Candidate C(string id, int idleMinutesAgo, bool viewer, long mb) =>
        new(id, T0.AddMinutes(-idleMinutesAgo), viewer, mb * Mb);

    [Fact]
    public void Fits_is_admitted_without_looking_at_sessions()
    {
        Assert.IsType<CapacityDecision.Admit>(CapacityPlanner.Decide(500 * Mb, 400 * Mb, [C("a", 5, false, 300)]));
    }

    [Fact]
    public void Evicts_longest_idle_without_viewer_and_stops_when_enough()
    {
        var d = CapacityPlanner.Decide(100 * Mb, 400 * Mb,
            [C("recent", 1, false, 300), C("old", 60, false, 300), C("older", 120, false, 300), C("watched", 500, true, 900)]);
        var evict = Assert.IsType<CapacityDecision.Evict>(d);
        Assert.Equal(["older"], evict.Ids);
    }

    [Fact]
    public void Evicts_several_in_idle_order_when_one_is_not_enough()
    {
        var d = CapacityPlanner.Decide(0, 500 * Mb, [C("b", 10, false, 300), C("a", 20, false, 300)]);
        Assert.Equal(["a", "b"], Assert.IsType<CapacityDecision.Evict>(d).Ids);
    }

    [Fact]
    public void Refuses_with_reason_and_evicts_nothing_when_closing_is_not_enough()
    {
        var d = CapacityPlanner.Decide(100 * Mb, 1000 * Mb, [C("a", 10, false, 200), C("w", 99, true, 5000)]);
        var refuse = Assert.IsType<CapacityDecision.Refuse>(d);
        Assert.Contains("not enough free memory", refuse.Reason);
        Assert.Contains("live viewer", refuse.Reason);
    }

    [Fact]
    public void Refuses_when_nothing_can_be_closed()
    {
        var d = CapacityPlanner.Decide(0, 10 * Mb, []);
        Assert.Contains("no session can be closed", Assert.IsType<CapacityDecision.Refuse>(d).Reason);
    }

    [Fact]
    public void Scales_with_whatever_memory_is_free()
    {
        Assert.IsType<CapacityDecision.Admit>(CapacityPlanner.Decide(long.MaxValue, 10_000 * Mb, []));
        Assert.IsType<CapacityDecision.Refuse>(CapacityPlanner.Decide(1 * Mb, 10_000 * Mb, []));
    }

    [Fact]
    public void Reads_mem_available_from_meminfo()
    {
        Assert.Equal(2048L * 1024, MemoryProbe.ReadMemAvailable("MemTotal: 9 kB\nMemAvailable:    2048 kB\n"));
        Assert.Null(MemoryProbe.ReadMemAvailable("MemTotal: 9 kB\n"));
        Assert.Null(MemoryProbe.ReadMemAvailable(null));
    }

    [Fact]
    public void Reads_cgroup_free_bytes()
    {
        Assert.Equal(600, MemoryProbe.ReadCgroupV2("1000\n", "400\n"));
        Assert.Equal(0, MemoryProbe.ReadCgroupV2("1000", "1500"));
        Assert.Null(MemoryProbe.ReadCgroupV2("max\n", "400"));
        Assert.Null(MemoryProbe.ReadCgroupV2(null, "400"));
        Assert.Null(MemoryProbe.ReadCgroupV2("9223372036854771712", "400"));
    }
}
