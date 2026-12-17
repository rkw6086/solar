import AppKit
import WebKit

/// One off-screen page per process. Web content has no Tauri bridge, script
/// message handlers, filesystem grants or access to the helper's input pipe.
@MainActor
final class ProtectedBrowser: NSObject, WKNavigationDelegate, WKUIDelegate {
    private let view: WKWebView
    private let window: NSWindow
    private let world = WKContentWorld.world(name: "SolarProtectedBrowser")
    private var document: (url: URL, id: String)?
    private var pending: (navigation: WKNavigation, completion: CheckedContinuation<Void, Error>)?
    private let unavailable = NativeFailure.message("Protected browser operation unavailable")

    override init() {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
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
        let bounds = NSRect(x: 0, y: 0, width: 1280, height: 800)
        window = NSWindow(contentRect: bounds, styleMask: [.borderless], backing: .buffered, defer: false)
        view = WKWebView(frame: bounds, configuration: config)
        super.init()
        view.navigationDelegate = self
        view.uiDelegate = self
        window.contentView = view
        window.makeFirstResponder(view)
        // Keep the view attached for layout and snapshots. Never order this
        // window on screen or synthesize events into the user's desktop.
    }

    private func permitted(_ url: URL?) -> Bool {
        guard let url, let host = url.host, !host.isEmpty else { return false }
        return (url.scheme == "https" || url.scheme == "http") && url.user == nil && url.password == nil
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let frame = action.targetFrame else { return .cancel }
        guard permitted(action.request.url), !action.shouldPerformDownload else {
            if frame.isMainFrame { failPending() }
            return .cancel
        }
        return .allow
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        let disposition = (response.response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition") ?? ""
        guard response.canShowMIMEType, permitted(response.response.url),
              !disposition.lowercased().contains("attachment") else {
            if response.isForMainFrame { failPending() }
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

    private func failPending() {
        let waiting = pending
        pending = nil
        waiting?.completion.resume(throwing: unavailable)
    }

    func webView(_ webView: WKWebView, didReceiveServerRedirectForProvisionalNavigation navigation: WKNavigation!) {
        if !permitted(webView.url) {
            webView.stopLoading()
            failPending()
        }
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        guard let url = webView.url, permitted(url) else {
            document = nil
            webView.stopLoading()
            failPending()
            return
        }
        document = (url, UUID().uuidString)
        if let waiting = pending, waiting.navigation === navigation {
            pending = nil
            waiting.completion.resume()
        }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if pending?.navigation === navigation { failPending() }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        document = nil
        if pending?.navigation === navigation { failPending() }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        document = nil
        failPending()
    }

    private func navigate(_ url: URL) async throws {
        guard permitted(url), pending == nil else { throw unavailable }
        let request = URLRequest(url: url, timeoutInterval: 20)
        guard let navigation = view.load(request) else { throw unavailable }
        let timeout = Task { @MainActor [weak self] in
            try await Task.sleep(for: .seconds(24))
            guard let self, self.pending?.navigation === navigation else { return }
            self.view.stopLoading()
            self.failPending()
        }
        defer { timeout.cancel() }
        try await withCheckedThrowingContinuation { completion in
            pending = (navigation, completion)
        }
    }

    private func screenshot(_ format: String) async throws -> String {
        let options = WKSnapshotConfiguration()
        options.rect = view.bounds
        options.snapshotWidth = 1280
        options.afterScreenUpdates = true
        let image = try await view.takeSnapshot(configuration: options)
        return try encode(image, format: format)
    }

    private func encode(_ image: NSImage, format: String) throws -> String {
        // Normalize Retina snapshots to the coordinates used by the preview.
        guard let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 1280, pixelsHigh: 800,
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
              let context = NSGraphicsContext(bitmapImageRep: bitmap) else { throw unavailable }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        image.draw(in: view.bounds)
        NSGraphicsContext.restoreGraphicsState()
        let jpeg = format == "jpeg"
        guard let data = bitmap.representation(using: jpeg ? .jpeg : .png,
            properties: jpeg ? [.compressionFactor: 0.77] : [:]) else { throw unavailable }
        return data.base64EncodedString()
    }

    /// The parent serializes requests. Neither page data nor typed text is
    /// reflected in errors. Respond with exactly one line per request.
    func reply(to line: String) async -> Data {
        var id = 0
        do {
            guard let request = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let sequence = request["id"] as? Int, let method = request["method"] as? String else { throw unavailable }
            id = sequence
            let result = try await handle(method, request["params"] as? [String: Any] ?? [:])
            let response: [String: Any] = ["id": id, "result": result]
            var data = try JSONSerialization.data(withJSONObject: response)
            data.append(10)
            return data
        } catch {
            return Data("{\"id\":\(id),\"error\":\"Protected browser operation failed or was blocked.\"}\n".utf8)
        }
    }

    private func handle(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
        if method == "Page.navigate" {
            guard let raw = params["url"] as? String, let url = URL(string: raw) else { throw unavailable }
            try await navigate(url)
            return [:]
        }
        guard let page = document else { throw unavailable }
        switch method {
        case "Page.getFrameTree":
            // Bind input to the same isolated JS global as the displayed frame,
            // including the race between an input request and a page redirect.
            _ = try await view.callAsyncJavaScript("globalThis.solarDocument = token",
                arguments: ["token": page.id], in: nil, contentWorld: world)
            guard page.id == document?.id else { throw unavailable }
            return ["frameTree": ["frame": ["url": page.url.absoluteString, "loaderId": page.id]]]
        case "Page.captureScreenshot":
            guard let format = params["format"] as? String, ["jpeg", "png"].contains(format) else { throw unavailable }
            let data = try await screenshot(format)
            guard page.id == document?.id else { throw unavailable }
            return ["data": data]
        case "Runtime.evaluate":
            // Only Solar's fixed inspection and interaction scripts reach this
            // private pipe. JSON conversion drops unsupported undefined fields.
            guard let expression = params["expression"] as? String else { throw unavailable }
            let script = "return JSON.stringify((await (\(expression))) ?? null)"
            guard let json = try await view.callAsyncJavaScript(script, in: nil, contentWorld: world) as? String else {
                throw unavailable
            }
            let value = try JSONSerialization.jsonObject(with: Data(json.utf8), options: [.fragmentsAllowed])
            return ["result": ["value": value]]
        case "Input.dispatchMouseEvent", "Input.insertText", "Input.dispatchKeyEvent":
            guard params["documentId"] as? String == page.id else { throw unavailable }
            _ = try await view.callAsyncJavaScript(Self.interact,
                arguments: ["method": method, "event": params], in: nil, contentWorld: world)
            return [:]
        default:
            throw unavailable
        }
    }

    // Use isolated DOM events on the off-screen page. Nothing is posted to
    // AppKit or the system keyboard, and text is always a data argument.
    private static let interact = """
        if (event.documentId !== globalThis.solarDocument) throw Error();
        const {x,y,type,key,modifiers} = event;
        if (method === 'Input.dispatchMouseEvent') {
            const target = document.elementFromPoint(x, y);
            if (!target || target.tagName === 'IFRAME') throw Error();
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
                target.closest('input,textarea,select,button,a,[tabindex],[contenteditable]')?.focus({preventScroll:true});
            } else if (type === 'mouseReleased') {
                target.click?.();
            }
            return true;
        }
        const e = document.activeElement;
        if (!e || e.tagName === 'IFRAME') throw Error();
        const field = e instanceof HTMLInputElement || e instanceof HTMLTextAreaElement;
        function edit(text, operation) {
            if (!field || e.selectionStart === null) {
                if (!document.execCommand(operation, false, text)) throw Error();
                return;
            }
            if (e.readOnly || e.disabled) throw Error();
            let start = e.selectionStart, end = e.selectionEnd;
            if (start === end) {
                if (operation === 'delete') start = Math.max(0,start-1);
                if (operation === 'forwardDelete') end = Math.min(e.value.length,end+1);
            }
            const inputType = operation === 'delete' ? 'deleteContentBackward' :
                operation === 'forwardDelete' ? 'deleteContentForward' : 'insertText';
            const options = {inputType, data:text, bubbles:true, composed:true};
            if (!e.dispatchEvent(new InputEvent('beforeinput', {...options,cancelable:true}))) return;
            e.setRangeText(text, start, end, 'end');
            e.dispatchEvent(new InputEvent('input', options));
        }
        if (method === 'Input.insertText') {
            edit(event.text, 'insertText');
            return true;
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
            if (e instanceof HTMLTextAreaElement) edit(String.fromCharCode(10), 'insertText');
            else if (e.isContentEditable) document.execCommand('insertParagraph');
            else if (e instanceof HTMLInputElement) e.form?.requestSubmit();
            else e.click?.();
        } else if (key === 'Backspace' || key === 'Delete') {
            if (field || e.isContentEditable) edit('', key === 'Backspace' ? 'delete' : 'forwardDelete');
        } else if (key === 'a' || key === 'A') {
            if (field) e.select();
            else document.execCommand('selectAll');
        } else if (field && e.selectionStart !== null && ['ArrowLeft','ArrowRight','Home','End'].includes(key)) {
            const pos = key === 'Home' ? 0 : key === 'End' ? e.value.length :
                key === 'ArrowLeft' ? Math.max(0,e.selectionStart-1) : Math.min(e.value.length,e.selectionEnd+1);
            e.setSelectionRange(pos,pos);
        } else {
            const dy = {PageUp:-720, PageDown:720, ArrowUp:-40, ArrowDown:40, Home:-1e7, End:1e7}[key];
            if (dy) window.scrollBy(0,dy);
        }
        return true;
        """
}
