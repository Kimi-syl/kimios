// KimiLog: earliest-possible on-device logging.
//
// LiveContainer shows no console and crash reports are hard to reach, so
// every launch breadcrumb and crash goes to Documents/kimios.log
// (UIFileSharingEnabled is on: Files app / LiveContainer file browser can
// read it even if the app dies instantly). Installed from main.swift before
// UIApplicationMain so even a viewDidLoad crash leaves a trail.

import Foundation
import Darwin

enum KimiLog {
    static var logURL: URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("kimios.log")
    }

    private static let lock = NSLock()
    private static var fd: Int32 = -1

    static func install() {
        let path = logURL.path
        fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0o644)
        write("=== launch \(Date()) pid=\(getpid()) ===")
        write("bundle=\(Bundle.main.bundlePath)")
        write("docs=\(logURL.deletingLastPathComponent().path)")
        for name in ["alpine-rootfs", "Frameworks/NodeMobile.framework/NodeMobile",
                     "opencode/opencode.mjs", "Resources/opencode/opencode.mjs"] {
            let p = Bundle.main.bundlePath + "/" + name
            write("exists \(name): \(FileManager.default.fileExists(atPath: p))")
        }
        NSSetUncaughtExceptionHandler { ex in
            KimiLog.write("UNCAUGHT EXCEPTION \(ex.name.rawValue): \(ex.reason ?? "?")")
            KimiLog.write(ex.callStackSymbols.joined(separator: "\n"))
        }
        for sig in [SIGSEGV, SIGBUS, SIGABRT, SIGILL, SIGFPE, SIGTRAP] {
            signal(sig) { s in
                // Async-signal-safe only: raw write to the pre-opened fd.
                let msg = "FATAL SIGNAL "
                _ = msg.withCString { Darwin.write(KimiLog.rawFD, $0, strlen($0)) }
                var n = s
                var buf = [CChar](repeating: 0, count: 12)
                var i = buf.count - 2
                if n == 0 { buf[i] = 48; i -= 1 }
                while n > 0 && i >= 0 { buf[i] = CChar(48 + n % 10); n /= 10; i -= 1 }
                buf[buf.count - 1] = 10
                _ = buf.withUnsafeBufferPointer {
                    Darwin.write(KimiLog.rawFD, $0.baseAddress!.advanced(by: i + 1),
                          buf.count - i - 1)
                }
                fsync(KimiLog.rawFD)
                signal(s, SIG_DFL)
                raise(s)
            }
        }
        write("crash handlers installed")
    }

    static var rawFD: Int32 { fd }

    static func write(_ line: String) {
        lock.lock()
        defer { lock.unlock() }
        let s = "[\(Date())] \(line)\n"
        if fd >= 0 {
            _ = s.withCString { Darwin.write(fd, $0, strlen($0)) }
            fsync(fd)
        }
        NSLog("[KimiOS] %@", line)
    }
}
