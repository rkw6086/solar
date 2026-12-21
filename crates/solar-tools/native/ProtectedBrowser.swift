import AppKit
import WebKit

private let defaultViewport = NSSize(width: 1280, height: 800)

// Only these fixed codes cross the helper boundary. NSError descriptions
// and script exceptions may contain URLs, credentials, or typed input.
private enum Failure: String, Error {
    case timeout = "navigation_timeout"
    case redirectTimeout = "redirect_timeout"
    case popupTimeout = "popup_timeout"
    case rendererTimeout = "renderer_timeout"
    case snapshotTimeout = "snapshot_timeout"
    case dns = "navigation_dns"
    case connection = "navigation_connection"
    case offline = "navigation_offline"
    case tls = "navigation_tls"
    case certificate = "navigation_certificate"
    case transportSecurity = "navigation_ats"
    case redirect = "navigation_redirect"
    case cancelled = "navigation_cancelled"
    case navigation = "navigation_failed"
    case authentication = "navigation_auth"
    case unsupported = "unsupported_response"
    case blockedURL = "blocked_url"
    case credentials = "blocked_credentials"
    case download = "blocked_download"
    case invalidURL = "invalid_url"
    case noDocument = "no_document"
    case changed = "document_changed"
    case script = "script_failed"
    case interaction = "interaction_unavailable"
    case readOnly = "field_readonly"
    case frame = "embedded_frame"
    case snapshot = "snapshot_failed"
    case terminated = "renderer_terminated"
    case invalidRequest = "invalid_request"
    case unknown = "browser_failed"
    case tabLimit = "tab_limit"
    case tabUnavailable = "tab_unavailable"
    case profileLimit = "profile_limit"
    case profileUnavailable = "profile_unavailable"
    case profileName = "profile_name"
    case foregroundUnavailable = "foreground_unavailable"

    static func classify(_ error: Error, fallback: Failure) -> Failure {
        if let failure = error as? Failure { return failure }
        if let wk = error as? WKError, wk.code == .webContentProcessTerminated {
            return .terminated
        }
        guard let urlError = error as? URLError else { return fallback }
        switch urlError.code {
        case .timedOut: return .timeout
        case .cannotFindHost, .dnsLookupFailed: return .dns
        case .cannotConnectToHost, .networkConnectionLost: return .connection
        case .notConnectedToInternet: return .offline
        case .secureConnectionFailed: return .tls
        case .serverCertificateHasBadDate, .serverCertificateUntrusted,
             .serverCertificateHasUnknownRoot, .serverCertificateNotYetValid: return .certificate
        case .appTransportSecurityRequiresSecureConnection: return .transportSecurity
        case .httpTooManyRedirects, .redirectToNonExistentLocation: return .redirect
        case .cancelled: return .cancelled
        case .clientCertificateRequired, .clientCertificateRejected,
             .userAuthenticationRequired, .userCancelledAuthentication: return .authentication
        case .badURL, .unsupportedURL: return .invalidURL
        case .cannotDecodeContentData, .cannotDecodeRawData, .cannotParseResponse: return .unsupported
        default: return fallback
        }
    }
}

/// A dropped WebKit completion must not block all later commands on the
/// helper's serial pipe. Both the timer and completion run on the main actor.
/// A late result is discarded. In particular, never replay user input.
@MainActor
private final class WebReply<Value> {
    private var pending: CheckedContinuation<Value, Error>?
    private var timer: Task<Void, Never>?

    init(_ pending: CheckedContinuation<Value, Error>, after duration: Duration, failure: Failure) {
        self.pending = pending
        timer = Task { @MainActor in
            do { try await Task.sleep(for: duration) } catch { return }
            self.finish(.failure(failure))
        }
    }

    func finish(_ result: Result<Value, Error>) {
        guard let waiting = pending else { return }
        pending = nil
        timer?.cancel()
        timer = nil
        waiting.resume(with: result)
    }
}

/// Tabs in one profile share sign-in state in memory. Every profile gets a
/// distinct private data store, released along with its tabs on close.
@MainActor
private final class ProtectedProfile {
    private static let maxTabs = 12
    let id: String
    let name: String
    weak var browser: ProtectedBrowser?
    private let store: WKWebsiteDataStore
    private var tabs: [ProtectedPage]
    private(set) var selected: ProtectedPage

    init(id: String, name: String) {
        self.id = id
        self.name = name
        let dataStore = WKWebsiteDataStore.nonPersistent()
        let first = ProtectedPage(store: dataStore)
        store = dataStore
        tabs = [first]
        selected = first
        first.profile = self
    }

    var controls: [String: Any] {
        let list: [[String: Any]] = tabs.map { tab in
            ["id": tab.id, "title": tab.title, "active": tab === selected]
        }
        return ["tabs": list, "canGoBack": selected.canGoBack, "canGoForward": selected.canGoForward]
    }

    func reactivate() { selected.reactivate() }
    func close() { tabs.forEach { $0.close() } }

    private func append(_ tab: ProtectedPage) {
        tab.profile = self
        tabs.append(tab)
        selected = tab
    }

    func openPopup(from opener: ProtectedPage, configuration: WKWebViewConfiguration) -> ProtectedPage? {
        guard let browser, browser.active === self, selected === opener,
              configuration.websiteDataStore === store, tabs.count < Self.maxTabs else { return nil }
        let popup = ProtectedPage(configuration: configuration, openerID: opener.id)
        append(popup)
        do {
            try browser.updateWindow(from: opener)
            return popup
        } catch {
            selected = opener
            tabs.removeLast()
            popup.close()
            return nil
        }
    }

    private func removeTab(at index: Int) {
        let closed = tabs.remove(at: index)
        closed.close()
        if tabs.isEmpty {
            // The user may have closed the opener before the popup finished.
            append(ProtectedPage(store: store))
        } else if selected === closed {
            selected = tabs.first(where: { $0.id == closed.openerID }) ?? tabs[min(index, tabs.count - 1)]
            selected.reactivate()
        }
    }

    func popupDidClose(_ tab: ProtectedPage) {
        guard tab.openerID != nil, let index = tabs.firstIndex(where: { $0 === tab }) else { return }
        let wasSelected = selected === tab
        removeTab(at: index)
        if wasSelected, let browser, browser.active === self {
            try? browser.updateWindow(from: tab)
        }
    }

    func handle(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
        switch method {
        case "Solar.newTab":
            guard tabs.count < Self.maxTabs else { throw Failure.tabLimit }
            append(ProtectedPage(store: store))
        case "Solar.closeTab", "Solar.selectTab":
            guard let id = params["id"] as? String, let index = tabs.firstIndex(where: { $0.id == id }) else {
                throw Failure.tabUnavailable
            }
            if method == "Solar.closeTab" {
                guard tabs.count > 1 else { throw Failure.tabUnavailable }
                removeTab(at: index)
            } else if selected !== tabs[index] {
                selected = tabs[index]
                selected.reactivate()
            }
        default:
            return try await selected.handle(method, params)
        }
        return [:]
    }
}

/// One helper per Sprite. Only the parent can create or switch profiles.
/// Sites receive no script bridge to the session controls.
@MainActor
final class ProtectedBrowser: NSObject, NSApplicationDelegate {
    private var profiles: [ProtectedProfile]
    fileprivate private(set) var active: ProtectedProfile
    private var viewport = defaultViewport
    private var foreground = false

    override init() {
        let first = ProtectedProfile(id: "default", name: "Default")
        profiles = [first]
        active = first
        super.init()
        first.browser = self
        NSApplication.shared.delegate = self
    }

    func applicationDidHide(_ notification: Notification) {
        // A local user hiding a shared window must also stop its stream.
        if foreground { NSApplication.shared.terminate(nil) }
    }

    private func setForeground(_ enabled: Bool) throws {
        foreground = false
        if enabled {
            try active.selected.show(viewport)
            foreground = true
        } else {
            active.selected.hide()
        }
    }

    private func handle(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
        let previous = active.selected
        switch method {
        case "Solar.browserInfo":
            let bundle = Bundle(for: WKWebView.self)
            let version = bundle.object(forInfoDictionaryKey: "CFBundleVersion") as? String
                ?? bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
            return ["version": version ?? ""]
        case "Solar.setForeground":
            guard let enabled = params["enabled"] as? Bool else { throw Failure.invalidRequest }
            try setForeground(enabled)
        case "Solar.resize":
            guard let width = params["width"] as? Int, (320...2560).contains(width),
                  let height = params["height"] as? Int, (240...1600).contains(height) else {
                throw Failure.invalidRequest
            }
            viewport = NSSize(width: CGFloat(width), height: CGFloat(height))
            active.selected.resize(viewport)
        case "Solar.tabs":
            var controls = active.controls
            let list: [[String: Any]] = profiles.map { profile in
                ["id": profile.id, "name": profile.name, "active": profile === active]
            }
            controls["profiles"] = list
            return controls
        case "Solar.newProfile":
            guard profiles.count < 4 else { throw Failure.profileLimit }
            guard let raw = params["name"] as? String else { throw Failure.profileName }
            let name = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard (1...32).contains(name.unicodeScalars.count),
                  !name.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }),
                  !profiles.contains(where: { $0.name.lowercased() == name.lowercased() }) else {
                throw Failure.profileName
            }
            let profile = ProtectedProfile(id: UUID().uuidString, name: name)
            profile.browser = self
            profiles.append(profile)
            active = profile
        case "Solar.closeProfile", "Solar.selectProfile":
            guard let id = params["id"] as? String, let index = profiles.firstIndex(where: { $0.id == id }) else {
                throw Failure.profileUnavailable
            }
            if method == "Solar.closeProfile" {
                guard index != 0 else { throw Failure.profileUnavailable }
                let closed = profiles.remove(at: index)
                closed.close()
                if active === closed {
                    active = profiles[0]
                    active.reactivate()
                }
            } else if active !== profiles[index] {
                active = profiles[index]
                active.reactivate()
            }
        case "Solar.newTab", "Solar.selectTab", "Solar.closeTab":
            _ = try await active.handle(method, params)
        default:
            return try await active.handle(method, params)
        }
        try updateWindow(from: previous)
        return [:]
    }

    fileprivate func updateWindow(from previous: ProtectedPage) throws {
        guard previous !== active.selected else { return }
        previous.hide()
        if foreground {
            try setForeground(true)
        } else {
            active.selected.resize(viewport)
        }
    }

    /// The parent serializes requests. Neither page data nor typed text is
    /// reflected in errors. Respond with exactly one line per request.
    func reply(to line: String) async -> Data {
        var id = 0
        var fallback = Failure.invalidRequest
        do {
            guard let request = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let sequence = request["id"] as? Int, let method = request["method"] as? String else { throw Failure.invalidRequest }
            id = sequence
            switch method {
            case "Solar.setForeground": fallback = .foregroundUnavailable
            case "Solar.resize", "Solar.browserInfo": fallback = .invalidRequest
            case "Solar.tabs", "Solar.newTab", "Solar.closeTab", "Solar.selectTab",
                 "Solar.newProfile", "Solar.selectProfile", "Solar.closeProfile": fallback = .unknown
            case "Page.navigate", "Solar.back", "Solar.forward", "Solar.reload": fallback = .navigation
            case "Page.captureScreenshot": fallback = .snapshot
            case "Page.getFrameTree", "Runtime.evaluate": fallback = .script
            case "Input.dispatchMouseEvent", "Input.insertText", "Input.dispatchKeyEvent": fallback = .interaction
            default: throw Failure.invalidRequest
            }
            let result = try await handle(method, request["params"] as? [String: Any] ?? [:])
            fallback = .unknown
            let response: [String: Any] = ["id": id, "result": result]
            // A large base64 clipboard item can contain many '/' bytes.
            // Escaping each one could exceed the parent pipe's size limit.
            var data = try JSONSerialization.data(withJSONObject: response, options: [.withoutEscapingSlashes])
            data.append(10)
            return data
        } catch {
            let failure = Failure.classify(error, fallback: fallback)
            return Data("{\"id\":\(id),\"error\":\"\(failure.rawValue)\"}\n".utf8)
        }
    }
}

/// One page per tab, hidden by default. Web content has no Tauri bridge, script
/// message handlers, filesystem grants or access to the helper's input pipe.
@MainActor
private final class ProtectedPage: NSObject, WKNavigationDelegate, WKUIDelegate, NSWindowDelegate {
    let id = UUID().uuidString
    let openerID: String?
    weak var profile: ProtectedProfile?
    private var blankID = UUID().uuidString
    private let view: WKWebView
    private let window: NSWindow
    private static let isolatedWorld = WKContentWorld.world(name: "SolarProtectedBrowser")
    private var world: WKContentWorld { Self.isolatedWorld }
    private var document: (url: URL, id: String, navigation: WKNavigation)?
    private var documentFailure = Failure.noDocument
    private var loading: (navigation: WKNavigation, redirected: Bool, timer: Task<Void, Error>,
                          completion: CheckedContinuation<Void, Error>?)?
    private var loadNotice: Failure?

    var canGoBack: Bool { view.canGoBack }
    var canGoForward: Bool { view.canGoForward }

    var title: String {
        guard let host = document?.url.host else { return "New tab" }
        // Do not expose a page-supplied title, query or path in the tab list.
        let permitted = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-_[]:"
        guard host.allSatisfy({ permitted.contains($0) }) else { return "Web page" }
        return String(host.prefix(120))
    }

    func reactivate() {
        // Discard any input sent against a frame from a previous selection.
        document?.id = UUID().uuidString
        blankID = UUID().uuidString
    }

    func close() {
        profile = nil
        view.navigationDelegate = nil
        view.uiDelegate = nil
        finishLoading(.changed)
        view.stopLoading()
        window.delegate = nil
        window.contentView = nil
        window.close()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        // The red close button ends this Sprite's private browser, including
        // all background tabs. Programmatic tab closes detach the delegate.
        hide()
        NSApplication.shared.terminate(nil)
        return false
    }

    func hide() {
        window.orderOut(nil)
    }

    func show(_ viewport: NSSize) throws {
        guard NSScreen.main != nil else {
            hide()
            throw Failure.foregroundUnavailable
        }
        resize(viewport)
        window.center()
        NSApplication.shared.activate()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
        guard window.isVisible else {
            hide()
            throw Failure.foregroundUnavailable
        }
    }

    func resize(_ viewport: NSSize) {
        // The broker versions pointer input on resize. Preserve the page ID
        // for typing and scale only the enclosing AppKit view so WebKit
        // layout, snapshots and input all use the same logical dimensions.
        let bounds = NSRect(origin: .zero, size: viewport)
        var scale: CGFloat = 1
        let screen = window.screen ?? NSScreen.main
        if let screen {
            let available = window.contentRect(forFrameRect: screen.visibleFrame)
            scale = min(1, available.width / viewport.width, available.height / viewport.height)
        }
        window.setContentSize(NSSize(width: max(1, floor(viewport.width * scale)),
                                     height: max(1, floor(viewport.height * scale))))
        if window.isVisible, let screen {
            window.setFrame(window.constrainFrameRect(window.frame, to: screen), display: true)
        }
        window.contentView?.bounds = bounds
        view.frame = bounds
    }

    convenience init(store: WKWebsiteDataStore) {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = store
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.preferences.inactiveSchedulingPolicy = .none
        config.mediaTypesRequiringUserActionForPlayback = .all
        // Older macOS versions do not expose a public geolocation delegate.
        // Suppress interactive permission requests in all frames.
        let permissions = WKUserScript(source: """
            for (const name of ['geolocation', 'mediaDevices', 'clipboard', 'credentials']) {
                Object.defineProperty(navigator, name, {value: undefined});
            }
            Object.defineProperty(window, 'Notification', {value: undefined});
            """, injectionTime: .atDocumentStart, forMainFrameOnly: false)
        config.userContentController.addUserScript(permissions)
        // An HTTP resource error on an HTTPS page is evidence of a failed
        // load, not proof of a policy block. Record one bit in Solar's
        // isolated world. Never copy a resource address into diagnostics.
        config.userContentController.addUserScript(WKUserScript(source: """
            globalThis.solarMixedContentFailure = false;
            if (location.protocol === 'https:') {
                addEventListener('error', event => {
                    const e = event.target;
                    if (!event.isTrusted || !(e instanceof Element)) return;
                    if (!e.matches('script[src],link[rel~="stylesheet"][href],iframe[src],object[data],embed[src],img[src],video[src],audio[src],source[src]')) return;
                    try {
                        const url = new URL(e.getAttribute(e.tagName === 'LINK' ? 'href' :
                            e.tagName === 'OBJECT' ? 'data' : 'src'), e.baseURI);
                        if (url.protocol !== 'http:') return;
                        const host = url.hostname.replace(/[.]$/, '');
                        if (host === 'localhost' || host.endsWith('.localhost') ||
                            host === '[::1]' || /^127[.][0-9]+[.][0-9]+[.][0-9]+$/.test(host)) return;
                        globalThis.solarMixedContentFailure = true;
                    } catch {}
                }, true);
            }
            """, injectionTime: .atDocumentStart, forMainFrameOnly: true, in: Self.isolatedWorld))
        self.init(configuration: config, openerID: nil)
    }

    init(configuration: WKWebViewConfiguration, openerID: String?) {
        self.openerID = openerID
        let bounds = NSRect(origin: .zero, size: defaultViewport)
        window = NSWindow(contentRect: bounds, styleMask: [.titled, .closable], backing: .buffered, defer: false)
        view = WKWebView(frame: bounds, configuration: configuration)
        super.init()
        view.navigationDelegate = self
        view.uiDelegate = self
        window.delegate = self
        window.title = "Solar — Shared browser"
        window.subtitle = "Close to end this session"
        window.tabbingMode = .disallowed
        window.collectionBehavior = [.fullScreenNone, .moveToActiveSpace]
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        let container = NSView(frame: bounds)
        container.autoresizesSubviews = false
        window.contentView = container
        container.addSubview(view)
        view.unregisterDraggedTypes()
        window.makeFirstResponder(view)
        // Keep the view attached for layout and snapshots. Only explicit
        // foreground handoff orders the selected window on screen.
    }

    private func restriction(_ url: URL?) -> Failure? {
        guard let url else { return .invalidURL }
        guard url.scheme == "https" || url.scheme == "http" else { return .blockedURL }
        guard let host = url.host, !host.isEmpty else { return .invalidURL }
        guard url.user == nil && url.password == nil else { return .credentials }
        return nil
    }

    private func permitsPopup(_ action: WKNavigationAction) -> Bool {
        guard document != nil, action.targetFrame == nil, action.sourceFrame.isMainFrame,
              !action.shouldPerformDownload else { return false }
        // Authentication sites sometimes reserve a blank window before
        // navigating it. Only an HTTP(S) commit can expose a document.
        return action.request.url?.absoluteString == "about:blank" || restriction(action.request.url) == nil
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        guard webView === view, permitsPopup(navigationAction) else { return nil }
        // WebKit provides the opener relationship, request and protected
        // configuration. Loading that URL ourselves would break window.opener.
        return profile?.openPopup(from: self, configuration: configuration)?.view
    }

    func webViewDidClose(_ webView: WKWebView) {
        if webView === view { profile?.popupDidClose(self) }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let frame = action.targetFrame else {
            if permitsPopup(action) { return .allow }
            if action.sourceFrame.isMainFrame, document != nil,
               action.request.url?.absoluteString != "about:blank" {
                loadNotice = action.shouldPerformDownload ? .download : restriction(action.request.url)
            }
            return .cancel
        }
        if let failure = restriction(action.request.url) ?? (action.shouldPerformDownload ? Failure.download : nil) {
            if frame.isMainFrame && action.request.url?.absoluteString != "about:blank" {
                // An external-app link can be refused before a provisional
                // navigation exists. Never report a blank popup reservation.
                if loading == nil {
                    loadNotice = failure
                } else {
                    finishLoading(failure)
                }
            }
            return .cancel
        }
        return .allow
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        let disposition = (response.response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition") ?? ""
        let download = disposition.lowercased().contains("attachment")
        if let failure = restriction(response.response.url) ?? (download ? Failure.download : nil)
            ?? (response.canShowMIMEType ? nil : Failure.unsupported) {
            if response.isForMainFrame { finishLoading(failure) }
            return .cancel
        }
        return .allow
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo) async -> [URL]? { nil }

    func webView(_ webView: WKWebView, decideMediaCapturePermissionsFor origin: WKSecurityOrigin,
                 initiatedBy frame: WKFrameInfo, type: WKMediaCaptureType) async -> WKPermissionDecision { .deny }

    func webView(_ webView: WKWebView, respondTo challenge: URLAuthenticationChallenge) async
        -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        // Keep platform TLS validation. Never offer client identities or saved credentials.
        if challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust {
            return (.performDefaultHandling, nil)
        }
        return (.cancelAuthenticationChallenge, nil)
    }

    private func finishLoading(_ failure: Failure? = nil) {
        guard let current = loading else { return }
        loading = nil
        current.timer.cancel()
        guard let failure else {
            current.completion?.resume()
            return
        }
        if let completion = current.completion {
            completion.resume(throwing: failure)
        } else if failure != .cancelled && failure != .changed {
            // Script, link and popup navigations have no waiting Page.navigate
            // caller. Surface their failure once without trapping the user
            // on an inaccessible tab or discarding a still-valid opener.
            loadNotice = failure
        }
    }

    private var timeoutReason: Failure {
        if loading?.redirected == true { return .redirectTimeout }
        if openerID != nil && document == nil { return .popupTimeout }
        return .timeout
    }

    private func requireDocument(_ id: String) throws {
        guard let document else { throw documentFailure }
        guard document.id == id else { throw Failure.changed }
    }

    // pushState and hash changes can replace the path without didCommit.
    // Never label a preview with a provisional address or change its origin.
    private func currentAddress(for committed: URL) -> URL {
        guard let current = view.backForwardList.currentItem?.url,
              restriction(current) == nil, current.scheme == committed.scheme,
              current.host == committed.host, current.port == committed.port else { return committed }
        return current
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        guard let navigation, loading?.navigation !== navigation else { return }
        watchNavigation(navigation)
    }

    func webView(_ webView: WKWebView, didReceiveServerRedirectForProvisionalNavigation navigation: WKNavigation!) {
        // The URL can be temporarily absent mid-redirect. The action, response
        // and commit checks still require a permitted URL before use.
        guard loading?.navigation === navigation else { return }
        loading?.redirected = true
        if let url = webView.url, let failure = restriction(url) {
            finishLoading(failure)
            webView.stopLoading()
        }
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard let url = webView.url, restriction(url) == nil, let navigation else {
            document = nil
            documentFailure = restriction(webView.url) ?? .noDocument
            if loading?.navigation === navigation { finishLoading(documentFailure) }
            webView.stopLoading()
            return
        }
        document = (url, UUID().uuidString, navigation)
        documentFailure = .noDocument
        loadNotice = nil
        if loading?.navigation === navigation { finishLoading() }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        guard loading?.navigation === navigation else { return }
        let failure = Failure.classify(error, fallback: .navigation)
        finishLoading(failure == .timeout ? timeoutReason : failure)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        let failure = Failure.classify(error, fallback: .navigation)
        // A cancelled previous navigation can fail after a new document
        // committed. It must never invalidate the new page or its frame.
        if let navigation, document?.navigation === navigation {
            document = nil
            documentFailure = failure
            if loading == nil && failure != .cancelled { loadNotice = failure }
        }
        if loading?.navigation === navigation { finishLoading(failure) }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if loading == nil && document != nil { loadNotice = .terminated }
        document = nil
        documentFailure = .terminated
        finishLoading(.terminated)
    }

    private func navigate(_ method: String, _ params: [String: Any]) async throws {
        guard loading?.completion == nil else { throw Failure.changed }
        let attempt: WKNavigation?
        var historyItem: WKBackForwardListItem?
        switch method {
        case "Page.navigate":
            guard let raw = params["url"] as? String, let url = URL(string: raw) else { throw Failure.invalidURL }
            if let failure = restriction(url) { throw failure }
            attempt = view.load(URLRequest(url: url, timeoutInterval: 20))
        case "Solar.back", "Solar.forward":
            let list = view.backForwardList
            let destination = method == "Solar.back" ? list.backItem : list.forwardItem
            guard let item = destination else { throw Failure.tabUnavailable }
            if let failure = restriction(item.url) { throw failure }
            historyItem = item
            attempt = view.go(to: item)
        case "Solar.reload":
            guard let url = document?.url else { return }
            if let failure = restriction(url) { throw failure }
            attempt = view.reload()
        default:
            throw Failure.invalidRequest
        }
        guard let navigation = attempt else { throw Failure.navigation }
        try await withCheckedThrowingContinuation { completion in
            watchNavigation(navigation, historyItem: historyItem, completion: completion)
        }
    }

    // Watch only uncommitted main-frame loads. A blank tab or an already
    // rendered sign-in page waiting for the user has no deadline here.
    private func watchNavigation(_ navigation: WKNavigation, historyItem: WKBackForwardListItem? = nil,
                                 completion: CheckedContinuation<Void, Error>? = nil) {
        finishLoading(.cancelled)
        loadNotice = nil
        let timeout = Task { @MainActor [weak self, historyItem] in
            // In-page history traversal may finish without a commit callback.
            // Wait for WebKit's actual history selection, never just a URL
            // match (multiple entries can represent different page states).
            if let historyItem {
                for _ in 0..<20 {
                    try await Task.sleep(for: .milliseconds(50))
                    guard let self, self.loading?.navigation === navigation else { return }
                    if !self.view.isLoading, self.view.backForwardList.currentItem === historyItem,
                       let page = self.document, self.currentAddress(for: page.url) == historyItem.url {
                        self.document?.id = UUID().uuidString
                        self.finishLoading()
                        return
                    }
                }
            }
            try await Task.sleep(for: .seconds(historyItem == nil ? 20 : 19))
            guard let self, self.loading?.navigation === navigation else { return }
            self.finishLoading(self.timeoutReason)
            self.view.stopLoading()
        }
        loading = (navigation, false, timeout, completion)
    }

    private func evaluate(_ script: String, arguments: [String: Any],
                          timeout: Duration = .seconds(3)) async throws -> Any {
        try await withCheckedThrowingContinuation { completion in
            let reply = WebReply(completion, after: timeout, failure: .rendererTimeout)
            view.callAsyncJavaScript(script, arguments: arguments, in: nil, in: world) { result in
                reply.finish(result)
            }
        }
    }

    private func screenshot(_ format: String) async throws -> String {
        let options = WKSnapshotConfiguration()
        options.rect = view.bounds
        options.snapshotWidth = NSNumber(value: Int(view.bounds.width))
        options.afterScreenUpdates = true
        let image: NSImage = try await withCheckedThrowingContinuation { completion in
            let reply = WebReply(completion, after: .milliseconds(1800), failure: .snapshotTimeout)
            view.takeSnapshot(with: options) { image, error in
                if let error { reply.finish(.failure(error)) }
                else if let image { reply.finish(.success(image)) }
                else { reply.finish(.failure(Failure.snapshot)) }
            }
        }
        return try encode(image, format: format)
    }

    private func encode(_ image: NSImage?, format: String) throws -> String {
        // Normalize Retina snapshots to the coordinates used by the preview.
        guard let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil,
                pixelsWide: Int(view.bounds.width), pixelsHigh: Int(view.bounds.height),
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
              let context = NSGraphicsContext(bitmapImageRep: bitmap) else { throw Failure.snapshot }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        if let image {
            image.draw(in: view.bounds)
        } else {
            context.cgContext.setFillColor(gray: 1, alpha: 1)
            context.cgContext.fill(view.bounds)
        }
        NSGraphicsContext.restoreGraphicsState()
        let jpeg = format == "jpeg"
        guard let data = bitmap.representation(using: jpeg ? .jpeg : .png,
            properties: jpeg ? [.compressionFactor: 0.77] : [:]) else { throw Failure.snapshot }
        return data.base64EncodedString()
    }

    func handle(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
        if method == "Page.getFrameTree", let failure = loadNotice {
            loadNotice = nil
            throw failure
        }
        switch method {
        case "Page.navigate", "Solar.back", "Solar.forward", "Solar.reload":
            try await navigate(method, params)
            return [:]
        case "Page.captureScreenshot":
            guard let format = params["format"] as? String, ["jpeg", "png"].contains(format) else { throw Failure.invalidRequest }
            guard let page = document else { return ["data": try encode(nil, format: format)] }
            let data = try await screenshot(format)
            try requireDocument(page.id)
            return ["data": data]
        default:
            break
        }
        guard let page = document else {
            // A new tab is an empty bitmap, never a navigable about: or file:
            // URL. Failed first navigations leave the address bar usable.
            if method == "Page.getFrameTree" {
                return ["frameTree": ["frame": ["url": "about:blank", "loaderId": blankID]]]
            }
            if method.hasPrefix("Input.") {
                guard params["documentId"] as? String == blankID else { throw Failure.changed }
                return [:]
            }
            throw documentFailure
        }
        switch method {
        case "Page.getFrameTree":
            // Bind input to the same isolated JS global as the displayed frame,
            // including the race between an input request and a page redirect.
            _ = try await evaluate("globalThis.solarDocument = token",
                arguments: ["token": page.id], timeout: .milliseconds(1400))
            try requireDocument(page.id)
            let address = currentAddress(for: page.url)
            return ["frameTree": ["frame": ["url": address.absoluteString, "loaderId": page.id]]]
        case "Runtime.evaluate":
            // Only Solar's fixed inspection and interaction scripts reach this
            // private pipe. JSON conversion drops unsupported undefined fields.
            guard let expression = params["expression"] as? String else { throw Failure.invalidRequest }
            let expected = params["documentId"] as? String
            if let expected { try requireDocument(expected) }
            let script = """
                if (expected && globalThis.solarDocument !== expected) return null;
                return JSON.stringify((await (\(expression))) ?? null);
                """
            // Media copy can take up to twelve seconds in the clipboard script.
            let result = try await evaluate(script, arguments: ["expected": expected ?? ""],
                timeout: expression == "document.readyState" ? .seconds(3) : .seconds(16))
            try requireDocument(page.id)
            guard let json = result as? String else { throw Failure.changed }
            let value = try JSONSerialization.jsonObject(with: Data(json.utf8), options: [.fragmentsAllowed])
            return ["result": ["value": value]]
        case "Input.dispatchMouseEvent", "Input.insertText", "Input.dispatchKeyEvent":
            guard params["documentId"] as? String == page.id else { throw Failure.changed }
            let result = try await evaluate(Self.interact,
                arguments: ["method": method, "event": params])
            if let reason = result as? String {
                switch reason {
                case "document_changed": throw Failure.changed
                case "embedded_frame": throw Failure.frame
                case "field_readonly": throw Failure.readOnly
                default: throw Failure.interaction
                }
            }
            guard (result as? Bool) == true else { throw Failure.interaction }
            return [:]
        default:
            throw Failure.invalidRequest
        }
    }

    // Use isolated DOM events on the selected page. Nothing is posted to
    // AppKit or the system keyboard, and text is always a data argument.
    private static let interact = """
        if (event.documentId !== globalThis.solarDocument) return 'document_changed';
        const {x,y,type,key,modifiers} = event;
        if (method === 'Input.dispatchMouseEvent') {
            const target = document.elementFromPoint(x, y);
            if (!target) return 'interaction_unavailable';
            if (target.tagName === 'IFRAME') return 'embedded_frame';
            if (type !== 'mouseWheel' && target.matches(':disabled')) return 'field_readonly';
            if (type === 'mouseWheel') {
                for (let e = target; e; e = e.parentElement) {
                    if (e.scrollHeight > e.clientHeight && /auto|scroll/.test(getComputedStyle(e).overflowY)) {
                        const old = e.scrollTop;
                        e.scrollBy(event.deltaX, event.deltaY);
                        if (old !== e.scrollTop) return true;
                    }
                }
                window.scrollBy(event.deltaX, event.deltaY);
            } else if (type === 'mousePressed') {
                // A synthetic click lacks the browser's native focus transfer.
                // A page click must release the previous field, or subsequent
                // Select All and Paste can still target that field.
                const focusable = target.closest('input,textarea,select,button,a[href],[tabindex],[contenteditable]');
                if (focusable) focusable.focus({preventScroll:true});
                else document.activeElement?.blur?.();
            } else if (type === 'mouseReleased') {
                target.click?.();
            }
            return true;
        }
        const e = document.activeElement;
        if (!e) return 'interaction_unavailable';
        if (e.tagName === 'IFRAME') return 'embedded_frame';
        const field = e instanceof HTMLInputElement || e instanceof HTMLTextAreaElement;
        function edit(text, operation) {
            if (field && (e.readOnly || e.disabled)) return 'field_readonly';
            if (!field || e.selectionStart === null) {
                return document.execCommand(operation, false, text) || 'interaction_unavailable';
            }
            let start = e.selectionStart, end = e.selectionEnd;
            if (start === end) {
                if (operation === 'delete') start = Math.max(0,start-1);
                if (operation === 'forwardDelete') end = Math.min(e.value.length,end+1);
            }
            const inputType = operation === 'delete' ? 'deleteContentBackward' :
                operation === 'forwardDelete' ? 'deleteContentForward' : 'insertText';
            const options = {inputType, data:text, bubbles:true, composed:true};
            if (!e.dispatchEvent(new InputEvent('beforeinput', {...options,cancelable:true}))) return true;
            e.setRangeText(text, start, end, 'end');
            e.dispatchEvent(new InputEvent('input', options));
            return true;
        }
        if (method === 'Input.insertText') {
            return edit(event.text, 'insertText');
        }
        const up = type === 'keyUp', shiftKey = !!(modifiers & 8);
        const keyboard = new KeyboardEvent(up ? 'keyup' : 'keydown', {key, bubbles:true, cancelable:true,
            altKey:!!(modifiers & 1),ctrlKey:!!(modifiers & 2),metaKey:!!(modifiers & 4),shiftKey});
        if (!e.dispatchEvent(keyboard) || up) return true;
        if (key === 'Tab') {
            const focusable = Array.from(document.querySelectorAll('input,textarea,select,button,a[href],[tabindex],[contenteditable]'))
                .filter(el => el.tabIndex >= 0 && !el.disabled && el.getClientRects().length);
            const i = focusable.indexOf(e), n = focusable.length;
            if (n) focusable[(i + (shiftKey ? -1 : 1) + n) % n].focus();
        } else if (key === 'Enter') {
            if (e instanceof HTMLTextAreaElement) return edit(String.fromCharCode(10), 'insertText');
            else if (e.isContentEditable) document.execCommand('insertParagraph');
            else if (e instanceof HTMLInputElement) e.form?.requestSubmit();
            else e.click?.();
        } else if (key === 'Backspace' || key === 'Delete') {
            if (field || e.isContentEditable) return edit('', key === 'Backspace' ? 'delete' : 'forwardDelete');
        } else if (field && e.selectionStart !== null && ['ArrowLeft','ArrowRight','Home','End'].includes(key)) {
            const pos = key === 'Home' ? 0 : key === 'End' ? e.value.length :
                key === 'ArrowLeft' ? Math.max(0,e.selectionStart-1) : Math.min(e.value.length,e.selectionEnd+1);
            e.setSelectionRange(pos,pos);
        } else {
            const dy = {PageUp:-0.9*innerHeight, PageDown:0.9*innerHeight,
                ArrowUp:-40, ArrowDown:40, Home:-1e7, End:1e7}[key];
            if (dy) window.scrollBy(0,dy);
        }
        return true;
        """
}
