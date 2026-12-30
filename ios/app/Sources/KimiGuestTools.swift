// KimiGuestTools: iOS command-environment installer mirroring Android's
// GuestTools.java. Downloads the exact pinned Alpine aarch64 packages from
// Resources/guest-aarch64.list, verifies exact byte length + SHA-256 digests,
// decompresses multi-member .apk gzip streams, strips APK metadata/scripts,
// and unpacks them inside the embedded iSH guest so fakefs tracks all
// permissions and symlinks cleanly.

import Foundation
import CryptoKit
import zlib

final class KimiGuestTools: NSObject, URLSessionTaskDelegate {
    static let shared = KimiGuestTools()

    private static let cdn = "https://dl-cdn.alpinelinux.org/alpine/"

    private let lock = NSLock()
    private var statusCode: Int = 0   // 0 idle, 1..99 running, 100 ok, 101 net, 102 pkg, 103 cancel, 104 unsupported
    private var cancelled = false
    private var activeTask: URLSessionDataTask?
    private lazy var session: URLSession = {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 25
        cfg.timeoutIntervalForResource = 120
        return URLSession(configuration: cfg, delegate: self, delegateQueue: nil)
    }()

    private enum ToolsError: Error {
        case download(String)
        case package(String)
        case cancelled
    }

    private struct Pin {
        let digest: String
        let size: Int
        let path: String
        var filename: String {
            (path as NSString).lastPathComponent
        }
    }

    // Disallow redirects on CDN downloads (mirrors GuestTools.java).
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }

    func request(_ action: UInt64) -> UInt64 {
        guard KimiISH.available() else {
            return action == 0 ? 104 : 104
        }
        lock.lock()
        if action == 0 {
            let s = statusCode
            lock.unlock()
            return UInt64(s)
        }
        if action == 2 {
            cancelled = true
            let t = activeTask
            let s = statusCode
            lock.unlock()
            t?.cancel()
            return UInt64(s)
        }
        if statusCode > 0 && statusCode < 100 {
            let s = statusCode
            lock.unlock()
            return UInt64(s)
        }
        cancelled = false
        statusCode = 1
        lock.unlock()

        DispatchQueue.global(qos: .userInitiated).async {
            let result: Int
            do {
                try self.installAll()
                result = 100
            } catch ToolsError.cancelled {
                result = 103
            } catch ToolsError.download(let msg) {
                NSLog("[KimiGuestTools] download error: %@", msg)
                result = 101
            } catch {
                NSLog("[KimiGuestTools] package error: %@", error.localizedDescription)
                result = 102
            }
            self.lock.lock()
            let wasCancelled = self.cancelled
            self.statusCode = wasCancelled ? 103 : result
            self.activeTask = nil
            self.lock.unlock()
        }
        return 1
    }

    private func isCancelled() -> Bool {
        lock.lock(); let c = cancelled; lock.unlock(); return c
    }

    private func setProgress(_ value: Int) {
        lock.lock()
        if statusCode > 0 && statusCode < 100 {
            statusCode = value
        }
        lock.unlock()
    }

    private func loadPins() throws -> [Pin] {
        guard let url = Bundle.main.url(forResource: "guest-aarch64", withExtension: "list") else {
            throw ToolsError.package("guest-aarch64.list missing from app bundle")
        }
        let text = try String(contentsOf: url, encoding: .utf8)
        var pins: [Pin] = []
        for rawLine in text.split(whereSeparator: { $0 == "\n" || $0 == "\r" }) {
            let parts = rawLine.split(separator: " ")
            guard parts.count == 3, let size = Int(parts[1]), size > 0 else { continue }
            pins.append(Pin(digest: String(parts[0]).lowercased(), size: size, path: String(parts[2])))
        }
        if pins.isEmpty { throw ToolsError.package("empty guest-aarch64.list") }
        return pins
    }

    private func sha256Hex(_ data: Data) -> String {
        let digest = SHA256.hash(data: data)
        return digest.map { String(format: "%02x", $0) }.joined()
    }

    private func fetchPackage(_ pin: Pin, cacheDir: URL) throws -> Data {
        let cached = cacheDir.appendingPathComponent(pin.filename)
        if let bytes = try? Data(contentsOf: cached),
           bytes.count == pin.size,
           sha256Hex(bytes) == pin.digest {
            return bytes
        }
        if isCancelled() { throw ToolsError.cancelled }
        guard let url = URL(string: Self.cdn + pin.path) else {
            throw ToolsError.download("invalid URL for \(pin.filename)")
        }
        var req = URLRequest(url: url)
        req.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
        req.timeoutInterval = 25

        let sem = DispatchSemaphore(value: 0)
        var fetched: Data?
        var fetchErr: Error?
        var httpStatus = 0
        let task = session.dataTask(with: req) { data, response, error in
            if let http = response as? HTTPURLResponse { httpStatus = http.statusCode }
            fetched = data
            fetchErr = error
            sem.signal()
        }
        lock.lock()
        activeTask = task
        lock.unlock()
        task.resume()
        _ = sem.wait(timeout: .now() + 130)
        lock.lock()
        if activeTask === task { activeTask = nil }
        lock.unlock()

        if isCancelled() { throw ToolsError.cancelled }
        if let fetchErr { throw ToolsError.download("\(pin.filename): \(fetchErr.localizedDescription)") }
        guard (200..<300).contains(httpStatus), let bytes = fetched else {
            throw ToolsError.download("\(pin.filename): HTTP \(httpStatus)")
        }
        guard bytes.count == pin.size, sha256Hex(bytes) == pin.digest else {
            throw ToolsError.download("\(pin.filename): digest mismatch")
        }
        return bytes
    }

    private func installAll() throws {
        var prepErr: NSString?
        guard KimiISH.prepare(&prepErr) else {
            throw ToolsError.package((prepErr as String?) ?? "iSH boot failed")
        }
        let pins = try loadPins()
        guard let cacheDir = KimiFS.shared.sandboxURL(forDiskPath: "/disk/tools-cache") else {
            throw ToolsError.package("sandbox disk unavailable")
        }
        try FileManager.default.createDirectory(at: cacheDir, withIntermediateDirectories: true)
        let stageURL = cacheDir.appendingPathComponent(".stage.tar")
        defer { try? FileManager.default.removeItem(at: stageURL) }

        for (index, pin) in pins.enumerated() {
            if isCancelled() { throw ToolsError.cancelled }
            setProgress(2 + index * 95 / pins.count)
            let apkData = try fetchPackage(pin, cacheDir: cacheDir)
            let tarStream = try gunzipConcatenated(apkData)
            let cleanTar = try sanitizeApkTar(tarStream)
            if cleanTar.isEmpty { continue }
            try cleanTar.write(to: stageURL, options: .atomic)
            let rc = kimi_ish_extract_tar("/disk/tools-cache/.stage.tar")
            if rc != 0 {
                throw ToolsError.package("extract \(pin.filename) exited \(rc)")
            }
        }
        if isCancelled() { throw ToolsError.cancelled }
        setProgress(98)
        let finalRc = kimi_ish_finalize_tools()
        if finalRc != 0 {
            throw ToolsError.package("finalize tools exited \(finalRc)")
        }
    }

    /// Decompress all concatenated gzip members of an Alpine `.apk` v2 archive.
    private func gunzipConcatenated(_ input: Data) throws -> Data {
        var out = Data()
        let total = input.count
        var offset = 0
        let chunkSize = 65536
        var outBuf = [UInt8](repeating: 0, count: chunkSize)

        try input.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: Bytef.self) else {
                throw ToolsError.package("empty gzip buffer")
            }
            while offset < total {
                if isCancelled() { throw ToolsError.cancelled }
                var strm = z_stream()
                let initRc = inflateInit2_(&strm, 16 + MAX_WBITS, ZLIB_VERSION,
                                           Int32(MemoryLayout<z_stream>.size))
                guard initRc == Z_OK else { throw ToolsError.package("inflateInit2 failed") }
                defer { inflateEnd(&strm) }

                strm.next_in = UnsafeMutablePointer<Bytef>(mutating: base.advanced(by: offset))
                strm.avail_in = uInt(total - offset)

                var done = false
                while !done {
                    let rc: Int32 = outBuf.withUnsafeMutableBytes { ob in
                        strm.next_out = ob.baseAddress!.assumingMemoryBound(to: Bytef.self)
                        strm.avail_out = uInt(chunkSize)
                        return inflate(&strm, Z_NO_FLUSH)
                    }
                    let produced = chunkSize - Int(strm.avail_out)
                    if produced > 0 { out.append(outBuf, count: produced) }
                    if rc == Z_STREAM_END {
                        done = true
                    } else if rc != Z_OK {
                        throw ToolsError.package("gzip inflate error \(rc)")
                    }
                }
                let consumed = Int(strm.total_in)
                if consumed <= 0 { break }
                offset += consumed
            }
        }
        return out
    }

    private func parseOctal(_ data: Data, _ start: Int, _ len: Int) throws -> Int {
        var val = 0
        for i in start..<(start + len) {
            let b = data[i]
            if b == 0 || b == 32 { continue }
            guard b >= 48 && b <= 55 && val <= (128 << 17) else {
                throw ToolsError.package("invalid tar octal")
            }
            val = val * 8 + Int(b - 48)
        }
        return val
    }

    private func cString(_ data: Data, _ start: Int, _ len: Int) -> String {
        var end = start
        while end < start + len && data[end] != 0 { end += 1 }
        return String(data: data.subdata(in: start..<end), encoding: .utf8) ?? ""
    }

    private func safeNormalizedPath(_ raw: String) -> String? {
        if raw.isEmpty || raw.hasPrefix("/") { return nil }
        var comps: [String] = []
        for part in raw.split(separator: "/") {
            if part == "." || part.isEmpty { continue }
            if part == ".." { return nil }
            comps.append(String(part))
        }
        return comps.isEmpty ? nil : comps.joined(separator: "/")
    }

    private func safeLinkTarget(entryPath: String, link: String) -> Bool {
        var comps: [String]
        if link.hasPrefix("/") {
            comps = []
        } else {
            comps = entryPath.split(separator: "/").dropLast().map(String.init)
        }
        for part in link.split(separator: "/") {
            if part == "." || part.isEmpty { continue }
            if part == ".." {
                if comps.isEmpty { return false }
                comps.removeLast()
            } else {
                comps.append(String(part))
            }
        }
        return true
    }

    /// Filter APK metadata/scripts, validate paths/symlinks, rename
    /// `bin/busybox.static` -> `bin/busybox`, and emit one clean tar stream.
    private func sanitizeApkTar(_ tar: Data) throws -> Data {
        var clean = Data()
        var pos = 0
        var pendingPaxData: Data?
        var paxPath: String?
        var paxLink: String?

        while pos + 512 <= tar.count {
            let hdr = tar.subdata(in: pos..<(pos + 512))
            if hdr.allSatisfy({ $0 == 0 }) {
                pos += 512
                pendingPaxData = nil
                paxPath = nil
                paxLink = nil
                continue
            }
            let size = try parseOctal(hdr, 124, 12)
            let type = hdr[156]
            let dataStart = pos + 512
            let padded = (size + 511) & ~511
            guard dataStart + padded <= tar.count else {
                throw ToolsError.package("truncated tar entry")
            }

            if type == UInt8(ascii: "x") {
                let payload = tar.subdata(in: dataStart..<(dataStart + size))
                if let text = String(data: payload, encoding: .utf8) {
                    for row in text.split(separator: "\n") {
                        if let sp = row.firstIndex(of: " ") {
                            let kv = row[row.index(after: sp)...]
                            if kv.hasPrefix("path=") { paxPath = String(kv.dropFirst(5)) }
                            if kv.hasPrefix("linkpath=") { paxLink = String(kv.dropFirst(9)) }
                        }
                    }
                }
                pendingPaxData = tar.subdata(in: pos..<(dataStart + padded))
                pos = dataStart + padded
                continue
            }

            let rawName: String
            if let p = paxPath {
                rawName = p
            } else {
                let n = cString(hdr, 0, 100)
                let prefix = cString(hdr, 345, 155)
                rawName = prefix.isEmpty ? n : "\(prefix)/\(n)"
            }
            let link = paxLink ?? cString(hdr, 157, 100)
            let paxBlock = pendingPaxData
            pendingPaxData = nil
            paxPath = nil
            paxLink = nil

            let skip = rawName.isEmpty || rawName.hasPrefix(".")
            if skip {
                pos = dataStart + padded
                continue
            }
            guard let norm = safeNormalizedPath(rawName) else {
                throw ToolsError.package("unsafe tar path \(rawName)")
            }
            if type == UInt8(ascii: "2") && !safeLinkTarget(entryPath: norm, link: link) {
                throw ToolsError.package("unsafe symlink \(norm) -> \(link)")
            }
            let keepType = type == 0 || type == UInt8(ascii: "0") ||
                           type == UInt8(ascii: "2") || type == UInt8(ascii: "5")
            if !keepType {
                pos = dataStart + padded
                continue
            }

            if let paxBlock { clean.append(paxBlock) }
            clean.append(tar.subdata(in: pos..<(dataStart + padded)))
            pos = dataStart + padded
        }

        if !clean.isEmpty {
            clean.append(Data(count: 1024))
        }
        return clean
    }
}
