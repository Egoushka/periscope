#!/usr/bin/env bash
# Build A saves a keychain item; build B, ad hoc signed with another code hash, reads it. A scratch service only.
set -uo pipefail
dir=$(mktemp -d "${RUNNER_TEMP:-/tmp}/pairing.XXXXXX")
cat > "$dir/probe.swift" <<'SWIFT'
import CryptoKit
import Foundation
import Security

let build = "BUILD"
let args = CommandLine.arguments
func item(_ account: String) -> [CFString: Any] {
    [kSecClass: kSecClassGenericPassword, kSecAttrService: "periscope-pairing-probe", kSecAttrAccount: account]
}
func say(_ what: String, _ status: OSStatus) {
    print("build \(build): \(what): \(status) \(SecCopyErrorMessageString(status, nil) as String? ?? "")")
}
func save(_ account: String, _ data: Data) {
    SecItemDelete(item(account) as CFDictionary)
    var new = item(account)
    new[kSecValueData] = data
    say("save \(account)", SecItemAdd(new as CFDictionary, nil))
}
func read(_ account: String) -> Data? {
    var query = item(account)
    query[kSecReturnData] = true
    var out: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &out)
    say("read \(account)", status)
    return out as? Data
}
print("build \(build): Secure Enclave available: \(SecureEnclave.isAvailable)")
if args[1] == "save" {
    save("secret", Data("scratch".utf8))
    if SecureEnclave.isAvailable {
        do { save("enclave", try SecureEnclave.P256.Signing.PrivateKey().dataRepresentation) } catch { print("no enclave key: \(error)") }
    }
} else {
    if args[1] == "quiet" { say("interaction off", SecKeychainSetUserInteractionAllowed(false)) }
    print("build \(build): got the secret: \(read("secret") != nil)")
    if SecureEnclave.isAvailable, let blob = read("enclave") {
        do {
            let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: blob)
            _ = try key.signature(for: Data("x".utf8))
            print("build \(build): the enclave key signs")
        } catch { print("build \(build): the enclave key is refused: \(error)") }
    }
}
SWIFT
for b in A B; do
  sed "s/let build = \"BUILD\"/let build = \"$b\"/" "$dir/probe.swift" > "$dir/$b.swift"
  swiftc -o "$dir/$b" "$dir/$b.swift" 2>/dev/null || { echo "build $b did not compile"; swiftc -o "$dir/$b" "$dir/$b.swift"; exit 1; }
  codesign -f -s - -i dev.periscope.pairing-probe "$dir/$b"
  echo "build $b: $(codesign -dvvv "$dir/$b" 2>&1 | grep -E '^CDHash=|^Signature=' | tr '\n' ' ')"
done
# The same path for both, as an app installed over its last build.
cp "$dir/A" "$dir/app"
"$dir/app" save
"$dir/app" quiet
cp -f "$dir/B" "$dir/app"
echo "--- the next build, with no dialog allowed"
"$dir/app" quiet
echo "exit $?"
echo "--- the next build, with a dialog allowed, 30 s"
perl -e 'alarm 30; exec @ARGV' "$dir/app" loud
echo "exit $? (142 means it sat waiting on a dialog)"
security delete-generic-password -s periscope-pairing-probe -a secret >/dev/null 2>&1 || true
security delete-generic-password -s periscope-pairing-probe -a enclave >/dev/null 2>&1 || true

echo "--- does a script of the app's run in a frame sandboxed without scripts"
cat > "$dir/frames.swift" <<'SWIFT'
import AppKit
import WebKit

final class Heard: NSObject, WKScriptMessageHandler {
    var count = 0
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) { count += 1 }
}
_ = NSApplication.shared
for sandbox in ["allow-scripts", "allow-forms", "allow-same-origin allow-forms"] {
    let heard = Heard()
    let config = WKWebViewConfiguration()
    let world = WKContentWorld.world(name: "probe")
    config.userContentController.addUserScript(
        WKUserScript(source: "window.webkit.messageHandlers.p.postMessage('here')", injectionTime: .atDocumentStart, forMainFrameOnly: false, in: world))
    config.userContentController.add(heard, contentWorld: world, name: "p")
    let web = WKWebView(frame: NSRect(x: 0, y: 0, width: 400, height: 300), configuration: config)
    web.loadHTMLString("<p>top</p><iframe sandbox='\(sandbox)' srcdoc='<p>inner</p>'></iframe>", baseURL: URL(string: "https://example.com/"))
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 5))
    print("sandbox '\(sandbox)': documents that ran the script: \(heard.count) of 2")
}
SWIFT
swiftc -o "$dir/frames" "$dir/frames.swift" && perl -e 'alarm 60; exec @ARGV' "$dir/frames"
echo "exit $?"
