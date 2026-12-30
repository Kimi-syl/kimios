// KimiPlatform: iOS implementations of the host services that do not require
// running Linux guest binaries. These mirror the Android dispatcher so the
// Files/Market/Weather/Clock/Music/Browser apps behave the same in the IPA.

import Foundation
import UIKit
import CoreLocation
import AVFoundation
import UniformTypeIdentifiers
import Network

// MARK: - Location

final class KimiLocation: NSObject, CLLocationManagerDelegate {
    static let shared = KimiLocation()

    private let manager = CLLocationManager()
    private let lock = NSLock()
    private var last: CLLocation?
    private var started = false

    override init() {
        super.init()
        manager.delegate = self
        manager.desiredAccuracy = kCLLocationAccuracyHundredMeters
    }

    func start() {
        DispatchQueue.main.async {
            guard !self.started else { return }
            self.started = true
            switch self.manager.authorizationStatus {
            case .notDetermined:
                self.manager.requestWhenInUseAuthorization()
            case .authorizedWhenInUse, .authorizedAlways:
                self.manager.startUpdatingLocation()
            default:
                break
            }
        }
    }

    func snapshot() -> [UInt64] {
        start()
        lock.lock()
        let loc = last
        lock.unlock()
        guard let loc else { return [0, 0, 0, 0] }
        return [
            loc.coordinate.latitude.bitPattern,
            loc.coordinate.longitude.bitPattern,
            UInt64(max(0, loc.horizontalAccuracy)),
            1,
        ]
    }

    func locationManager(_ manager: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        guard let loc = locations.last else { return }
        lock.lock()
        last = loc
        lock.unlock()
    }

    func locationManager(_ manager: CLLocationManager, didFailWithError error: Error) {
        NSLog("[KimiOS] location error: %@", error.localizedDescription)
    }

    func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        switch manager.authorizationStatus {
        case .authorizedWhenInUse, .authorizedAlways:
            manager.startUpdatingLocation()
        default:
            break
        }
    }
}

// MARK: - Audio

final class KimiAudio: NSObject, AVAudioPlayerDelegate {
    static let shared = KimiAudio()

    private let lock = NSLock()
    private var player: AVAudioPlayer?

    func command(path: String?, cmd: UInt64) -> UInt64 {
        switch cmd {
        case 0:
            guard let path, let url = KimiFS.shared.sandboxURL(forDiskPath: path) else {
                return UInt64.max
            }
            do {
                try AVAudioSession.sharedInstance().setCategory(.playback, mode: .default,
                                                               options: [.mixWithOthers])
                try AVAudioSession.sharedInstance().setActive(true)
                let p = try AVAudioPlayer(contentsOf: url)
                p.delegate = self
                p.prepareToPlay()
                p.play()
                lock.lock(); player = p; lock.unlock()
                return 0
            } catch {
                NSLog("[KimiOS] audio play failed: %@", error.localizedDescription)
                return UInt64.max
            }
        case 1:
            lock.lock(); player?.pause(); lock.unlock()
            return 0
        case 2:
            lock.lock(); player?.stop(); player = nil; lock.unlock()
            return 0
        case 3:
            lock.lock(); player?.play(); lock.unlock()
            return 0
        case 4:
            return 0
        default:
            return UInt64.max
        }
    }

    func query(out: UnsafeMutablePointer<UInt64>) -> UInt64 {
        lock.lock()
        let p = player
        lock.unlock()
        guard let p else {
            out[0] = 0; out[1] = 0; out[2] = 0
            return 0
        }
        out[0] = UInt64(max(0, p.currentTime) * 1000.0)
        out[1] = UInt64(max(0, p.duration) * 1000.0)
        out[2] = p.isPlaying ? 1 : 0
        return 0
    }

    func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
        lock.lock()
        if self.player === player { self.player = nil }
        lock.unlock()
    }
}

// MARK: - Synchronous / async URL fetch (4 concurrent slots + VRoid/Browser parity)

private final class NoRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

final class KimiFetch: NSObject {
    static let shared = KimiFetch()

    static let slotCount = 4
    private static let browserUA = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36"
    private static let appUA = "KimiOS/0.9 (https://kimios.dev)"
    private static let reqHdrWhitelist: Set<String> = [
        "accept", "accept-language", "authorization", "x-requested-with", "cache-control",
    ]

    private let lock = NSLock()
    private var slotDone = [Int64](repeating: 0, count: KimiFetch.slotCount)
    private var slotTotal = [Int64](repeating: 0, count: KimiFetch.slotCount)
    private var slotState = [UInt64](repeating: 0, count: KimiFetch.slotCount) // 0 idle, 1 running, 2 done, 3 error
    private var slotGen = [UInt64](repeating: 0, count: KimiFetch.slotCount)

    private let noRedirectDelegate = NoRedirectDelegate()
    private lazy var noRedirectSession: URLSession = {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 60
        cfg.timeoutIntervalForResource = 3600
        cfg.httpShouldSetCookies = false
        cfg.httpCookieAcceptPolicy = .never
        return URLSession(configuration: cfg, delegate: noRedirectDelegate, delegateQueue: nil)
    }()

    /// Blocking GET used by kpkg/marketplace/fetch (SYS 42, SYS 59).
    func fetchSync(url: String, dest: String, bearer: String? = nil) -> UInt64? {
        var headers: [(String, String)] = []
        if let bearer, !bearer.isEmpty {
            headers.append(("Authorization", "Bearer \(bearer)"))
        }
        return fetchSimple(method: "GET", url: url, dest: dest, body: nil,
                           contentType: nil, headers: headers, ua: "KimiOS-libos")
    }

    /// Blocking GET with one extra request header (SYS 61).
    func fetchHdr(url: String, dest: String, name: String, value: String) -> UInt64? {
        var headers: [(String, String)] = []
        if !name.isEmpty { headers.append((name, value)) }
        return fetchSimple(method: "GET", url: url, dest: dest, body: nil,
                           contentType: nil, headers: headers, ua: "KimiOS-libos")
    }

    /// Blocking POST with form body and one extra request header (SYS 62).
    func fetchPost(url: String, dest: String, body: String, contentType: String,
                   name: String, value: String) -> UInt64? {
        var headers: [(String, String)] = []
        if !name.isEmpty { headers.append((name, value)) }
        let ct = contentType.isEmpty ? "application/x-www-form-urlencoded" : contentType
        return fetchSimple(method: "POST", url: url, dest: dest, body: body,
                           contentType: ct, headers: headers, ua: "KimiOS-libos")
    }

    private func fetchSimple(method: String, url: String, dest: String, body: String?,
                             contentType: String?, headers: [(String, String)], ua: String) -> UInt64? {
        guard let u = URL(string: url), let out = KimiFS.shared.ensureParents(forDiskPath: dest) else {
            return nil
        }
        var req = URLRequest(url: u)
        req.httpMethod = method
        req.timeoutInterval = 60
        req.setValue(ua, forHTTPHeaderField: "User-Agent")
        if let contentType { req.setValue(contentType, forHTTPHeaderField: "Content-Type") }
        for (k, v) in headers { req.setValue(v, forHTTPHeaderField: k) }
        if let body { req.httpBody = Data(body.utf8) }

        let sem = DispatchSemaphore(value: 0)
        var result: UInt64?
        var failure = false
        URLSession.shared.dataTask(with: req) { data, response, error in
            defer { sem.signal() }
            if error != nil { failure = true; return }
            let code = (response as? HTTPURLResponse)?.statusCode ?? 0
            if let data {
                FileManager.default.createFile(atPath: out.path, contents: data)
            }
            if !(200..<300).contains(code) { failure = true; return }
            result = UInt64(data?.count ?? 0)
        }.resume()
        _ = sem.wait(timeout: .now() + 65)
        return failure ? nil : result
    }

    /// General HTTP(S) request (SYS 63). Writes non-2xx bodies to dest too and
    /// optionally dumps response status + headers to `headerDest`.
    func fetchEx(method: String, url: String, dest: String, body: String,
                 headers: [(String, String)], follow: Bool, headerDest: String?) -> UInt64? {
        guard let u = URL(string: url), let out = KimiFS.shared.ensureParents(forDiskPath: dest) else {
            return nil
        }
        var req = URLRequest(url: u)
        req.httpMethod = method.isEmpty ? "GET" : method
        req.timeoutInterval = 60
        req.setValue(Self.browserUA, forHTTPHeaderField: "User-Agent")
        for (k, v) in headers where !k.isEmpty {
            req.setValue(v, forHTTPHeaderField: k)
        }
        if method == "POST" {
            req.httpBody = Data(body.utf8)
        }

        let sem = DispatchSemaphore(value: 0)
        var resultBytes: UInt64?
        let ses = follow ? URLSession.shared : noRedirectSession
        ses.dataTask(with: req) { data, response, error in
            defer { sem.signal() }
            guard error == nil, let http = response as? HTTPURLResponse else { return }
            let payload = data ?? Data()
            FileManager.default.createFile(atPath: out.path, contents: payload)
            if let headerDest, !headerDest.isEmpty,
               let hurl = KimiFS.shared.ensureParents(forDiskPath: headerDest) {
                var text = "STATUS \(http.statusCode)\n"
                for (k, v) in http.allHeaderFields {
                    text += "\(k): \(v)\n"
                }
                FileManager.default.createFile(atPath: hurl.path, contents: Data(text.utf8))
            }
            resultBytes = UInt64(payload.count)
        }.resume()
        _ = sem.wait(timeout: .now() + 65)
        return resultBytes
    }

    func startAsync(url: String, dest: String) -> Bool {
        startAsyncSlot(url: url, dest: dest, body: nil, contentType: nil,
                       cookie: nil, headerDest: nil, reqHeaderPath: nil, slot: 0)
    }

    func startAsyncSlot(url: String, dest: String, body: String?, contentType: String?,
                        cookie: String?, headerDest: String?, reqHeaderPath: String?,
                        slot: Int) -> Bool {
        guard slot >= 0, slot < Self.slotCount,
              let outURL = KimiFS.shared.ensureParents(forDiskPath: dest) else {
            return false
        }
        let hdrURL: URL? = (headerDest != nil && !headerDest!.isEmpty)
            ? KimiFS.shared.ensureParents(forDiskPath: headerDest!) : nil
        let reqHdrURL: URL? = (reqHeaderPath != nil && !reqHeaderPath!.isEmpty)
            ? KimiFS.shared.sandboxURL(forDiskPath: reqHeaderPath!) : nil

        lock.lock()
        slotGen[slot] &+= 1
        let gen = slotGen[slot]
        slotDone[slot] = 0
        slotTotal[slot] = 0
        slotState[slot] = 1
        lock.unlock()

        DispatchQueue.global(qos: .userInitiated).async {
            self.runSlot(gen: gen, slot: slot, url: url, outURL: outURL,
                         body: body, contentType: contentType,
                         cookie: cookie, hdrURL: hdrURL, reqHdrURL: reqHdrURL)
        }
        return true
    }

    private func readWhitelistedHeaders(_ url: URL?) -> [(String, String)] {
        guard let url, let text = try? String(contentsOf: url, encoding: .utf8) else { return [] }
        var seen = Set<String>()
        var out: [(String, String)] = []
        for raw in text.split(whereSeparator: { $0 == "\n" || $0 == "\r" }) {
            if out.count >= 8 { break }
            guard let colon = raw.firstIndex(of: ":") else { continue }
            let name = raw[..<colon].trimmingCharacters(in: .whitespaces)
            var val = raw[raw.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            if name.isEmpty || name.count > 32 { continue }
            if val.count > 256 { val = String(val.prefix(256)) }
            let lower = name.lowercased()
            guard Self.reqHdrWhitelist.contains(lower), !seen.contains(lower) else { continue }
            seen.insert(lower)
            out.append((lower, val))
        }
        return out
    }

    private func runSlot(gen: UInt64, slot: Int, url: String, outURL: URL,
                         body: String?, contentType: String?,
                         cookie: String?, hdrURL: URL?, reqHdrURL: URL?) {
        let extra = readWhitelistedHeaders(reqHdrURL)
        var jar: [String: String] = [:]
        var jarOrder: [String] = []
        if let cookie, !cookie.isEmpty {
            for part in cookie.split(separator: ";") {
                if let eq = part.firstIndex(of: "=") {
                    let k = part[..<eq].trimmingCharacters(in: .whitespaces)
                    let v = part[part.index(after: eq)...].trimmingCharacters(in: .whitespaces)
                    if !k.isEmpty {
                        if jar[k] == nil { jarOrder.append(k) }
                        jar[k] = v
                    }
                }
            }
        }

        var currentURL = url
        var headerLog = ""
        var finalCode = 0
        var finalFile: URL?
        var failed = false
        defer {
            if let f = finalFile { try? FileManager.default.removeItem(at: f) }
        }

        for hop in 0..<6 {
            guard let u = URL(string: currentURL) else { failed = true; break }
            var req = URLRequest(url: u)
            req.timeoutInterval = 60
            let isTiles = currentURL.contains("openstreetmap.org")
            req.setValue(isTiles ? Self.appUA : Self.browserUA, forHTTPHeaderField: "User-Agent")
            if isTiles { req.setValue("https://kimios.dev/", forHTTPHeaderField: "Referer") }
            let ck = jarOrder.compactMap { k -> String? in
                guard let v = jar[k] else { return nil }
                return "\(k)=\(v)"
            }.joined(separator: "; ")
            if !ck.isEmpty { req.setValue(ck, forHTTPHeaderField: "Cookie") }
            if hop == 0 {
                for (k, v) in extra { req.setValue(v, forHTTPHeaderField: k) }
                if let body {
                    req.httpMethod = "POST"
                    req.setValue(contentType?.isEmpty == false ? contentType! : "application/x-www-form-urlencoded",
                                 forHTTPHeaderField: "Content-Type")
                    req.httpBody = Data(body.utf8)
                }
            }

            let sem = DispatchSemaphore(value: 0)
            var hopResp: HTTPURLResponse?
            var hopTemp: URL?
            var hopErr: Error?
            let task = noRedirectSession.downloadTask(with: req) { tmpURL, resp, err in
                if let tmpURL {
                    // Move out of URLSession's ephemeral location before callback returns.
                    let keep = FileManager.default.temporaryDirectory
                        .appendingPathComponent("kimi-dl-\(UUID().uuidString).part")
                    if (try? FileManager.default.moveItem(at: tmpURL, to: keep)) != nil {
                        hopTemp = keep
                    }
                }
                hopResp = resp as? HTTPURLResponse
                hopErr = err
                sem.signal()
            }
            let obs = task.progress.observe(\.completedUnitCount) { [weak self] prog, _ in
                guard let self else { return }
                self.lock.lock()
                if self.slotGen[slot] == gen && self.slotState[slot] == 1 {
                    self.slotDone[slot] = prog.completedUnitCount
                    if prog.totalUnitCount > 0 {
                        self.slotTotal[slot] = prog.totalUnitCount
                    }
                }
                self.lock.unlock()
            }
            task.resume()
            _ = sem.wait(timeout: .now() + 3600)
            obs.invalidate()

            if let prev = finalFile {
                try? FileManager.default.removeItem(at: prev)
                finalFile = nil
            }
            guard hopErr == nil, let http = hopResp else {
                if let t = hopTemp { try? FileManager.default.removeItem(at: t) }
                failed = true
                break
            }
            finalCode = http.statusCode
            finalFile = hopTemp

            // Absorb Set-Cookie headers along redirects.
            for (k, v) in http.allHeaderFields {
                let ks = String(describing: k)
                let vs = String(describing: v)
                if ks.lowercased() == "set-cookie" {
                    let pair = vs.split(separator: ";", maxSplits: 1).first.map(String.init) ?? vs
                    if let eq = pair.firstIndex(of: "=") {
                        let cn = pair[..<eq].trimmingCharacters(in: .whitespaces)
                        let cv = pair[pair.index(after: eq)...].trimmingCharacters(in: .whitespaces)
                        if !cn.isEmpty {
                            if cv.isEmpty { jar.removeValue(forKey: cn) }
                            else {
                                if jar[cn] == nil { jarOrder.append(cn) }
                                jar[cn] = cv
                            }
                        }
                    }
                }
            }
            if hdrURL != nil {
                headerLog += "STATUS \(http.statusCode)\n"
                headerLog += "X-Kimi-Hop \(hop) \(currentURL)\n"
                for (k, v) in http.allHeaderFields {
                    headerLog += "\(k): \(v)\n"
                }
            }
            if (300..<400).contains(http.statusCode), hop < 5,
               let loc = http.value(forHTTPHeaderField: "Location"),
               let next = URL(string: loc, relativeTo: u)?.absoluteString {
                currentURL = next
                continue
            }
            break
        }

        if let hdrURL {
            try? Data(headerLog.utf8).write(to: hdrURL, options: .atomic)
        }

        lock.lock()
        defer { lock.unlock() }
        guard slotGen[slot] == gen else { return }
        if failed || finalCode == 0 {
            slotState[slot] = 3
            return
        }
        if !(200..<300).contains(finalCode) {
            slotTotal[slot] = Int64(-finalCode)
            slotState[slot] = 3
            return
        }
        do {
            if let tmp = finalFile {
                if FileManager.default.fileExists(atPath: outURL.path) {
                    try? FileManager.default.removeItem(at: outURL)
                }
                try FileManager.default.moveItem(at: tmp, to: outURL)
                finalFile = nil
            } else {
                FileManager.default.createFile(atPath: outURL.path, contents: Data())
            }
            let attrs = try? FileManager.default.attributesOfItem(atPath: outURL.path)
            let sz = (attrs?[.size] as? Int64) ?? 0
            slotTotal[slot] = sz
            slotDone[slot] = sz
            slotState[slot] = 2
        } catch {
            slotState[slot] = 3
        }
    }

    func progress(out: UnsafeMutablePointer<UInt64>, slot: Int = 0) -> UInt64 {
        guard slot >= 0, slot < Self.slotCount else { return UInt64.max }
        lock.lock()
        out[0] = UInt64(bitPattern: slotDone[slot])
        out[1] = UInt64(bitPattern: slotTotal[slot])
        out[2] = slotState[slot]
        lock.unlock()
        return 0
    }
}

// MARK: - File import (UIDocumentPicker)

final class KimiImporter: NSObject, UIDocumentPickerDelegate {
    static let shared = KimiImporter()

    private var pendingDir: URL?
    private weak var themePicker: UIDocumentPickerViewController?
    private var exportingTheme = false
    private let themeLock = NSLock()
    private var themeStatus: UInt64 = 0

    private func finishTheme(_ value: UInt64) {
        themeLock.lock()
        themeStatus = value
        themeLock.unlock()
    }

    func themeRequest(_ action: UInt64) -> UInt64 {
        themeLock.lock()
        defer { themeLock.unlock() }
        if action == 3 { return themeStatus }
        guard themeStatus != 1, action == 1 || action == 2 else { return UInt64.max }
        themeStatus = 1
        DispatchQueue.main.async {
            guard let top = Self.topViewController() else { self.finishTheme(4); return }
            self.exportingTheme = action == 2
            let picker: UIDocumentPickerViewController
            if self.exportingTheme {
                guard let url = KimiFS.shared.sandboxURL(forDiskPath: "/disk/themes/KimiOS.zip"),
                      FileManager.default.fileExists(atPath: url.path) else {
                    self.finishTheme(4)
                    return
                }
                picker = UIDocumentPickerViewController(forExporting: [url], asCopy: true)
            } else {
                var types: [UTType] = [.zip]
                if let ext = UTType(filenameExtension: "zip"), !types.contains(ext) {
                    types.append(ext)
                }
                picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: true)
            }
            self.themePicker = picker
            picker.delegate = self
            picker.allowsMultipleSelection = false
            top.present(picker, animated: true)
        }
        return 1
    }

    private func importTheme(_ src: URL) {
        DispatchQueue.global(qos: .userInitiated).async {
            let scoped = src.startAccessingSecurityScopedResource()
            defer { if scoped { src.stopAccessingSecurityScopedResource() } }
            do {
                let size = try src.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
                guard size > 0, size <= 10 * 1024 * 1024 else { self.finishTheme(6); return }
                let id = Int64(Date().timeIntervalSince1970 * 1000)
                guard let dest = KimiFS.shared.ensureParents(forDiskPath: "/disk/themes/inbox/pack-\(id).zip")
                else { self.finishTheme(4); return }
                let bytes = try Data(contentsOf: src, options: .mappedIfSafe)
                guard bytes.count == size else { self.finishTheme(4); return }
                try bytes.write(to: dest, options: .atomic)
                self.finishTheme(2)
            } catch { self.finishTheme(4) }
        }
    }

    func launch(dir: String) -> Bool {
        guard let out = KimiFS.shared.ensureParents(forDiskPath: dir) else { return false }
        if !FileManager.default.fileExists(atPath: out.path) {
            try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        }
        pendingDir = out
        DispatchQueue.main.async {
            guard let top = Self.topViewController() else { return }
            let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
            picker.delegate = self
            picker.allowsMultipleSelection = false
            top.present(picker, animated: true)
        }
        return true
    }

    func documentPicker(_ controller: UIDocumentPickerViewController,
                        didPickDocumentsAt urls: [URL]) {
        if controller === themePicker {
            themePicker = nil
            if exportingTheme { finishTheme(5) }
            else if let src = urls.first { importTheme(src) }
            else { finishTheme(3) }
            return
        }
        guard let src = urls.first, let dir = pendingDir else { return }
        pendingDir = nil
        let scoped = src.startAccessingSecurityScopedResource()
        defer { if scoped { src.stopAccessingSecurityScopedResource() } }
        let dest = dir.appendingPathComponent(src.lastPathComponent)
        if FileManager.default.fileExists(atPath: dest.path) {
            try? FileManager.default.removeItem(at: dest)
        }
        try? FileManager.default.copyItem(at: src, to: dest)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        if controller === themePicker {
            themePicker = nil
            finishTheme(3)
            return
        }
        pendingDir = nil
    }

    private static func topViewController() -> UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let window = scenes.flatMap { $0.windows }.first(where: { $0.isKeyWindow })
            ?? scenes.first?.windows.first
        var top = window?.rootViewController
        while let presented = top?.presentedViewController { top = presented }
        if let nav = top as? UINavigationController { return nav.visibleViewController }
        if let tab = top as? UITabBarController { return tab.selectedViewController }
        return top
    }
}

// MARK: - System services

enum KimiSystem {
    static func localTime(out: UnsafeMutablePointer<UInt64>) {
        let now = Date()
        let cal = Calendar.current
        let c = cal.dateComponents([.year, .month, .day, .hour, .minute, .second, .weekday], from: now)
        out[0] = UInt64(now.timeIntervalSince1970)
        out[1] = UInt64(c.year ?? 1970)
        out[2] = UInt64(c.month ?? 1)
        out[3] = UInt64(c.day ?? 1)
        out[4] = UInt64(c.hour ?? 0)
        out[5] = UInt64(c.minute ?? 0)
        out[6] = UInt64(c.second ?? 0)
        out[7] = UInt64(max(0, (c.weekday ?? 1) - 1))
        out[8] = UInt64(TimeZone.current.secondsFromGMT(for: now) / 60)
    }

    static func sysinfo(out: UnsafeMutablePointer<UInt64>) {
        let total = ProcessInfo.processInfo.physicalMemory
        let attrs = try? FileManager.default.attributesOfFileSystem(forPath: NSHomeDirectory())
        let storageTotal = (attrs?[.systemSize] as? NSNumber)?.uint64Value ?? 0
        let storageFree = (attrs?[.systemFreeSize] as? NSNumber)?.uint64Value ?? 0
        UIDevice.current.isBatteryMonitoringEnabled = true
        let battery = UIDevice.current.batteryLevel
        let pct = battery < 0 ? 0 : UInt64(min(100, max(0, Int((battery * 100.0).rounded()))))
        let charging: UInt64 = (UIDevice.current.batteryState == .charging || UIDevice.current.batteryState == .full) ? 1 : 0
        var batteryBlock: UInt64 = 0
        if battery >= 0 {
            batteryBlock = 1 | (pct << 8) | (charging << 16)
        }
        out[0] = 0
        out[1] = total / 1024
        out[2] = (total / 2) / 1024
        out[3] = storageTotal / 1024
        out[4] = (storageTotal > storageFree ? storageTotal - storageFree : 0) / 1024
        out[5] = UInt64(ProcessInfo.processInfo.systemUptime)
        out[6] = 1
        out[7] = pct
        out[8] = charging
        out[9] = batteryBlock
    }

    private static var savedBrightness: CGFloat?

    /// SYS_SET_WINDOW_BRIGHTNESS (69): 0..100 applies brightness, 101 restores
    /// the original level saved before the first override.
    static func setBrightness(_ percent: UInt64) -> UInt64 {
        let sem = DispatchSemaphore(value: 0)
        var ok: UInt64 = 0
        DispatchQueue.main.async {
            if percent == 101 {
                if let orig = savedBrightness {
                    UIScreen.main.brightness = orig
                    savedBrightness = nil
                }
                ok = 1
            } else {
                if savedBrightness == nil {
                    savedBrightness = UIScreen.main.brightness
                }
                let clamped = min(100, percent)
                let level = max(CGFloat(0.01), CGFloat(clamped) / 100.0)
                UIScreen.main.brightness = level
                ok = 1
            }
            sem.signal()
        }
        _ = sem.wait(timeout: .now() + 0.3)
        return ok
    }

    static func procList(out: UnsafeMutablePointer<UInt64>, capacity: UInt64) -> UInt64 {
        if capacity < 1 { return 0 }
        let name = Array("KimiOS".utf8)
        for i in 0..<8 { out[i] = 0 }
        out[0] = 1          // pid
        out[1] = 0          // ppid
        out[2] = 0          // ram_kb
        out[3] = 0          // cpu_x10
        out[4] = 0          // running
        for (i, b) in name.prefix(24).enumerated() {
            out[5 + i / 8] |= UInt64(b) << UInt64((i % 8) * 8)
        }
        return 1
    }

    static func copyFile(src: String, dst: String) -> Bool {
        guard let s = KimiFS.shared.sandboxURL(forDiskPath: src),
              let d = KimiFS.shared.ensureParents(forDiskPath: dst) else { return false }
        if FileManager.default.fileExists(atPath: d.path) {
            try? FileManager.default.removeItem(at: d)
        }
        do { try FileManager.default.copyItem(at: s, to: d); return true } catch { return false }
    }

    static func symlink(target: String, path: String) -> Bool {
        if path.hasPrefix("/disk/alpine/root/"), KimiISH.available() {
            let guestPath = "/" + String(path.dropFirst("/disk/alpine/root/".count))
            _ = target.withCString { t in
                guestPath.withCString { p in kimi_ish_symlink(t, p) }
            }
        }
        guard let d = KimiFS.shared.ensureParents(forDiskPath: path) else { return false }
        if FileManager.default.fileExists(atPath: d.path) {
            try? FileManager.default.removeItem(at: d)
        }
        do {
            try FileManager.default.createSymbolicLink(atPath: d.path,
                                                        withDestinationPath: target)
            return true
        } catch { return false }
    }

    static func openURL(_ text: String) -> Bool {
        guard let u = URL(string: text) else { return false }
        if let host = u.host, (host == "127.0.0.1" || host == "localhost"),
           KimiNode.shared.serverReady {
            KimiWebSheet.present(url: u, password: KimiNode.shared.webPassword)
            return true
        }
        DispatchQueue.main.async { UIApplication.shared.open(u) }
        return true
    }
}

// MARK: - Device connections (SYS_DEVICE_CONNECTIONS = 70)

final class KimiConnections {
    static let shared = KimiConnections()

    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "kimios.net.monitor")
    private let lock = NSLock()
    private var wifiActive = false

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            let onWifi = path.status == .satisfied && path.usesInterfaceType(.wifi)
            self.lock.lock()
            self.wifiActive = onWifi
            self.lock.unlock()
        }
        monitor.start(queue: queue)
    }

    func request(_ action: UInt64) -> UInt64 {
        if action == 0 {
            lock.lock(); let w = wifiActive; lock.unlock()
            return w ? 1 : 0
        }
        if action == 1 || action == 2 {
            DispatchQueue.main.async {
                if let url = URL(string: UIApplication.openSettingsURLString) {
                    UIApplication.shared.open(url)
                }
            }
            return 1
        }
        return UInt64.max
    }
}

// MARK: - Plugin execution via embedded iSH guest (SYS_PLUGIN_RUN 54 / 55)

enum KimiPlugins {
    static func run(id: String, background: Bool, outPtr: UnsafeMutablePointer<UInt8>?,
                    outCap: Int) -> (code: UInt64, len: Int)? {
        guard KimiISH.available(),
              !id.isEmpty, !id.contains("/"), !id.contains("\\"), !id.contains(".."),
              let manifestURL = KimiFS.shared.sandboxURL(forDiskPath: "/disk/plugins/\(id)/plugin.json"),
              let data = try? Data(contentsOf: manifestURL),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let entry = json["entry"] as? String, !entry.isEmpty else {
            return nil
        }
        let runtime = (json["runtime"] as? String) ?? "native"
        var argv: [String] = []
        let exe: String
        if entry.hasPrefix("sysroot:") {
            let rel = String(entry.dropFirst(8))
            if rel.isEmpty || rel.contains("..") { return nil }
            exe = rel.hasPrefix("/") ? rel : "/" + rel
        } else {
            if entry.hasPrefix("/") || entry.contains("..") { return nil }
            exe = "/disk/plugins/\(id)/\(entry)"
        }
        switch runtime {
        case "python":
            argv = ["/usr/bin/python3", exe]
        case "node":
            argv = ["/usr/bin/node", exe]
        default:
            argv = [exe]
        }
        if let args = json["args"] as? [String] {
            argv.append(contentsOf: args)
        } else if let argStr = json["args"] as? String, !argStr.isEmpty {
            argv.append(contentsOf: argStr.split(whereSeparator: { $0 == " " || $0 == "\t" }).map(String.init))
        }
        let extraEnv = [
            "KIMI_PLUGIN_ID=\(id)",
            "KIMI_PLUGIN_DIR=/disk/plugins/\(id)",
        ]
        let rawArgs = argv.map { strdup($0) ?? strdup("")! }
        let rawEnv = extraEnv.map { strdup($0) ?? strdup("")! }
        let cArgs = rawArgs.map { UnsafePointer<CChar>($0) }
        let cEnv = rawEnv.map { UnsafePointer<CChar>($0) }
        defer {
            rawArgs.forEach { free($0) }
            rawEnv.forEach { free($0) }
        }
        var slot: UInt64 = 0
        let rc = cArgs.withUnsafeBufferPointer { ab in
            cEnv.withUnsafeBufferPointer { eb in
                "/disk/home".withCString { cwd in
                    kimi_pty_spawn_argv(ab.baseAddress!, Int32(ab.count), cwd,
                                        eb.baseAddress, Int32(eb.count), 24, 80, &slot)
                }
            }
        }
        if rc < 0 { return nil }
        if background {
            DispatchQueue.global(qos: .utility).async {
                var sink = [UInt8](repeating: 0, count: 4096)
                while kimi_pty_status(slot) == 0 {
                    _ = kimi_pty_read(slot, &sink, sink.count)
                    usleep(50_000)
                }
                _ = kimi_pty_close(slot)
            }
            return (0, 0)
        }
        var total = 0
        let deadline = Date().addingTimeInterval(60)
        var tmp = [UInt8](repeating: 0, count: 4096)
        while true {
            let n = kimi_pty_read(slot, &tmp, tmp.count)
            if n > 0, let outPtr, total < outCap {
                let take = min(Int(n), outCap - total)
                memcpy(outPtr.advanced(by: total), tmp, take)
                total += take
            }
            let st = kimi_pty_status(slot)
            if st > 0 {
                while true {
                    let m = kimi_pty_read(slot, &tmp, tmp.count)
                    if m <= 0 { break }
                    if let outPtr, total < outCap {
                        let take = min(Int(m), outCap - total)
                        memcpy(outPtr.advanced(by: total), tmp, take)
                        total += take
                    }
                }
                _ = kimi_pty_close(slot)
                let raw = st - 1
                let code = (raw & 0xff) != 0 ? (128 + (raw & 0xff)) : ((raw >> 8) & 0xff)
                return (UInt64(code), total)
            }
            if Date() >= deadline {
                _ = kimi_pty_close(slot)
                return (124, total)
            }
            usleep(2000)
        }
    }
}