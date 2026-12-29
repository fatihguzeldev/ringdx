import AppKit
import WebKit

final class Navigation: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
        fail("Navigation failed: \(error)")
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
        fail("Provisional navigation failed: \(error)")
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        fail("WebKit content process terminated")
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        FileHandle.standardError.write(Data("\(message.body)\n".utf8))
    }

    private func fail(_ message: String) -> Never {
        FileHandle.standardError.write(Data("\(message)\n".utf8))
        exit(1)
    }
}

guard CommandLine.arguments.count == 2,
      let url = URL(string: CommandLine.arguments[1]),
      url.scheme == "http", url.host == "127.0.0.1" else {
    FileHandle.standardError.write(Data("Expected a loopback fixture URL\n".utf8))
    exit(2)
}

let app = NSApplication.shared
guard app.activationPolicy() == .accessory || app.setActivationPolicy(.accessory) else {
    FileHandle.standardError.write(Data("Could not set accessory activation policy\n".utf8))
    exit(1)
}
let navigation = Navigation()
let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
// Keep JavaScript running while WebGPU callbacks and the final result are pending.
if #available(macOS 14.0, *) {
    config.preferences.inactiveSchedulingPolicy = .none
}
config.userContentController.add(navigation, name: "fixtureError")
let diagnostics = """
    addEventListener('error', event => webkit.messageHandlers.fixtureError.postMessage(event.error?.stack ?? event.message));
    addEventListener('unhandledrejection', event => webkit.messageHandlers.fixtureError.postMessage(event.reason?.stack ?? String(event.reason)));
    """
config.userContentController.addUserScript(WKUserScript(source: diagnostics, injectionTime: .atDocumentStart, forMainFrameOnly: true))
let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 800, height: 600), configuration: config)
// An unattached WKWebView suspends requestAnimationFrame even with the
// inactive scheduling policy disabled. Give the compositor a display clock
// without stealing keyboard focus or accepting pointer events.
let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 4, height: 4),
                    styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
panel.ignoresMouseEvents = true
panel.hidesOnDeactivate = false
panel.hasShadow = false
panel.contentView = view
panel.orderFrontRegardless()
view.navigationDelegate = navigation
view.load(URLRequest(url: url))
app.run()
