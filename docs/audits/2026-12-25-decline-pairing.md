Verdict: PASS at dea15ba (dea15ba66071aa25692ea6ff9647e717e6b32d25)

# Security review: declining a waiting device pairing, 2026-12-25

One independent review of `DELETE /api/devices/pairings/{id}`, its store method, tests and contract line.

## What held

- Access: the same rules as accept. Only a signed-in person, by proxy or cookie, with the `Origin` check; tokens of every kind, signed-out and cross-site calls were refused.
- Effect: only a waiting request is removed. Accepted pairings and paired devices are untouched.
- Concurrency: accept and decline share one lock, so only one succeeds.
- Disclosure: unknown, run out, declined and accepted ids get the same answer.
- Logging: who declined which request; no code and no key.

## Limits

- Declining does not reset the per-minute limit on new requests.

## Checks

The 21 device tests, extra probes of callers and states, and six mutations.

## Race test, done

A copy of `decline` that checks, unlocks and then removes passed the suite at dea15ba: the test that races the two routes failed in only 1 of 30 runs. `an_accept_and_a_decline_on_two_threads_never_both_succeed` now races `Devices::accept` and `Devices::decline` on two threads in 8 batches of 5,000 rounds, each batch on fresh threads, and takes about 2 s. With that split lock put back, on a loaded 24-core box, it failed in 100 of 100 runs on all cores, 100 of 100 pinned to 4 cores and 100 of 100 pinned to 2; with the real code it passed 45 of 45.

## Not covered

The UI, the Mac app's tests, a dependency audit and running deployments.
