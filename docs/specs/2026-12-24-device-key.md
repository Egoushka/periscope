# A key for each device instead of the owner token

Status: built. What the hub does is in [the contract](../contract.md) under "Devices". The app does not go on the owner's Mac before it is in. It closes finding M3 of [the review of the app](../audits/2026-12-24-mac-app-skeleton.md) and section 4.4 of [the two products spec](2026-12-13-two-products.md).

## Now

The app keeps the hub's owner token in the keychain and sends it with every request. That token opens everything on the hub, never ends, and is the same on every device. A lost Mac means a new owner token for all of them.

## What replaces it

A device is paired once, in the browser where the person is already signed in to the hub. The Mac makes a key pair, the hub keeps the public half with a name, and the private half never leaves the Mac. The owner token is not typed into the app at any time.

1. The app makes a P-256 key in the Secure Enclave and shows a code of fourteen letters made from the public key.
2. The app opens the hub's page `/devices` in the browser. The person signs in there as today, sees the device's name and the code, compares it with the app's and accepts. The app then shows whose account accepted it and keeps the pairing only after its person confirms: anyone signed in to the hub can accept a request.
3. For each connection the app signs a fresh challenge and gets a short sign-in, which it holds in memory only.

## What the hub needs

| Endpoint | Who may call it | What it does |
|---|---|---|
| `POST /api/devices/pairings` `{name, publicKey}` | anyone; rate-limited, at most 5 waiting, gone after 5 minutes | returns `{id, origin}`; the hub and the app each work the fourteen letters out of the public key, which is never sent as a code, so a key swapped on the way shows other letters; the same key asking again is the same request |
| `GET /api/devices/pairings/{id}` | the holder of the key, by signature | `waiting`, `accepted` with the device's id, or 404 |
| `GET /api/devices/pairings`, `POST /api/devices/pairings/{id}/accept` | a signed-in person, cookie or proxy, with the `Origin` check of every write; never a device or an agent | lists what waits; binds the key to that person |
| `DELETE /api/devices/pairings/{id}` | a signed-in person, under the same rules as accepting | declines a waiting request: it can no longer be accepted, and the app's `GET` answers 404; a paired device is left alone |
| `POST /api/devices/{id}/challenge` | anyone; rate-limited | returns 32 random bytes, good once and for 60 seconds |
| `POST /api/devices/{id}/signin` `{challenge, signature}` | the holder of the key | returns a Bearer for 15 minutes; the signature covers the hub's origin, the device's id and the challenge |
| `GET /api/devices`, `DELETE /api/devices/{id}` | a signed-in person | lists name, day of pairing and last use; removal ends its sign-ins and live sockets at once |

A device's Bearer is a new tier, `device`: it lists the person's tabs, watches, takes over and hands back. It does not make tokens, manage people, pair devices or read profiles. `GET /api/me` says `device`, and the app then accepts only that.

## Checks

- Hub, in Rust: a wrong signature, a used or old challenge, a challenge of another device and a signature for another origin are refused; each route outside the four allowed ones answers 403 to a device; removal closes an open live socket; public keys are the only thing on disk.
- App, in the `mac` workflow: pairing against the fake hub, a second start with no question, and "removed on the hub" leads to the sign-in page in words. An owner token pasted into the app is refused.
- An independent security review of both halves before the app is installed.

## Open

- UNKNOWN: whether an ad hoc signed app may keep a Secure Enclave key across builds. A test in the `mac` workflow settles it; without it the key is a keychain item of this device only that does not synchronise.
