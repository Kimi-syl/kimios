// KimiHost: the library-OS host backend for iOS.
//
// libkimi (compiled for aarch64-apple-ios) routes every KimiOS syscall to the
// C-ABI `kimi_host_syscall` below instead of trapping to EL1. This implements
// the same syscall contract as the Android host and bare-metal kernel using
// iOS primitives: a Metal-shared framebuffer, UIKit multi-touch, mach time,
// the app sandbox, URLSession, and embedded iSH Linux userland.

import Foundation
import Metal
import Darwin

final class KimiHost {
    static let shared = KimiHost()

    private static let touchW = 1080
    private static let touchH = 1920
    private static let maxFramePixels = 1440 * 3200

    private(set) var width = 1080
    private(set) var height = 1920
    var stride: Int { width * 4 }

    // Double framebuffer: GUI renders into `back`, publishes dirty rects to
    // `front` on present; the Metal renderer reads `front`. Mirrors the proven
    // Android shared-memory design (no tearing, dirty-rect copies only).
    private(set) var backPtr: UnsafeMutableRawPointer?
    private(set) var frontPtr: UnsafeMutableRawPointer?
    private var backBuffer: MTLBuffer?
    private var frontBuffer: MTLBuffer?

    private var instrBox: UnsafeMutablePointer<UInt64>?
    private var heapArena: UnsafeMutableRawPointer?
    private var heapBreak: UInt64 = 0
    private let heapSize = 8 * 1024 * 1024

    private var inputQueue: [UInt64] = []
    private let inputLock = NSLock()

    private var startNs: UInt64 = 0
    private(set) var presentCount: UInt64 = 0

    // Called (on the GUI thread) after each present; the view controller hooks
    // this to trigger an on-demand Metal redraw on the main thread.
    var onPresent: (() -> Void)?

    func configure(device: MTLDevice, width reqW: Int = 1080, height reqH: Int = 1920) {
        var w = 1080, h = 1920
        if reqW >= 320 && reqH >= reqW {
            w = reqW
            h = reqH
            while w * h > Self.maxFramePixels {
                w = w * 15 / 16
                h = h * 15 / 16
            }
        }
        width = w
        height = h

        let bytes = width * height * 4
        backBuffer = device.makeBuffer(length: bytes, options: .storageModeShared)
        frontBuffer = device.makeBuffer(length: bytes, options: .storageModeShared)
        backPtr = backBuffer?.contents()
        frontPtr = frontBuffer?.contents()
        if let b = backPtr { memset(b, 0, bytes) }
        if let f = frontPtr { memset(f, 0, bytes) }
        heapArena = malloc(heapSize)
        if let h = heapArena { memset(h, 0, heapSize) }
        instrBox = UnsafeMutablePointer<UInt64>.allocate(capacity: 16)
        instrBox?.initialize(repeating: 0, count: 16)
        startNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        KimiNode.shared.prepare()
        _ = KimiConnections.shared
        if KimiISH.available() {
            DispatchQueue.global(qos: .utility).async {
                _ = KimiISH.prepare(nil)
            }
        }
    }

    var frontBufferMTL: MTLBuffer? { frontBuffer }

    private func nowNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
    private func elapsedMs() -> UInt64 { (nowNs() - startNs) / 1_000_000 }

    // MARK: input (UIKit touches -> virtio-style events, normalized 1080x1920 -> 0..32767)

    private func inputAxis(_ v: Int, span: Int) -> UInt32 {
        let clamped = max(0, min(span - 1, v))
        return UInt32(clamped * 32767 / max(1, span - 1))
    }

    private func pack(_ kind: UInt16, _ code: UInt16, _ value: UInt32) -> UInt64 {
        (UInt64(kind) << 48) | (UInt64(code) << 32) | UInt64(value)
    }

    private func enqueue(_ events: [UInt64], boundary: Bool) {
        inputLock.lock()
        let limit = boundary ? 256 : 240
        if inputQueue.count + events.count <= limit {
            inputQueue.append(contentsOf: events)
        }
        inputLock.unlock()
    }

    /// `state`: 1 = down, 0 = up, -1 = cancel (encoded as 2, matching Android).
    func pushTouch(x: Int, y: Int, state: Int) {
        let ax = inputAxis(x, span: Self.touchW)
        let ay = inputAxis(y, span: Self.touchH)
        let val: UInt32 = state < 0 ? 2 : (state != 0 ? 1 : 0)
        enqueue([pack(3, 0, ax), pack(3, 1, ay), pack(1, 0x14a, val)], boundary: true)
    }

    func pushTouch(x: Int, y: Int, down: Bool) {
        pushTouch(x: x, y: y, state: down ? 1 : 0)
    }

    func pushMove(x: Int, y: Int) {
        let ax = inputAxis(x, span: Self.touchW)
        let ay = inputAxis(y, span: Self.touchH)
        enqueue([pack(3, 0, ax), pack(3, 1, ay)], boundary: false)
    }

    func pushPointers(count: Int, x0: Int, y0: Int, x1: Int, y1: Int) {
        let ax0 = inputAxis(x0, span: Self.touchW)
        let ay0 = inputAxis(y0, span: Self.touchH)
        let ax1 = inputAxis(x1, span: Self.touchW)
        let ay1 = inputAxis(y1, span: Self.touchH)
        if count >= 2 {
            enqueue([
                pack(3, 0, ax0), pack(3, 1, ay0),
                pack(3, 0x35, ax1), pack(3, 0x36, ay1),
                pack(3, 0x2f, 2),
            ], boundary: false)
        } else {
            enqueue([pack(3, 0x2f, 1)], boundary: true)
        }
    }

    private func pollInput() -> UInt64 {
        inputLock.lock()
        defer { inputLock.unlock() }
        if inputQueue.isEmpty { return UInt64.max }
        return inputQueue.removeFirst()
    }

    fileprivate func cntpct() -> UInt64 { nowNs() - startNs }

    // MARK: syscall dispatch

    fileprivate func syscall(_ n: UInt64, _ a0: UInt64, _ a1: UInt64,
                             _ a2: UInt64, _ a3: UInt64, _ a4: UInt64) -> UInt64 {
        switch Int(n) {
        case 16: // SYS_FB_INFO
            let info = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0))!
            info[0] = UInt64(width); info[1] = UInt64(height)
            info[2] = UInt64(stride); info[3] = 0
            return 0
        case 31: // SYS_FB_MAP (front)
            return UInt64(UInt(bitPattern: frontPtr))
        case 36: // SYS_FB_BACK
            return UInt64(UInt(bitPattern: backPtr))
        case 37: // SYS_FB_PRESENT(x0,y0,x1,y1)
            present(rect: a0, a1, a2, a3)
            return 0
        case 17: // SYS_FB_FILL
            fill(x: a0, y: a1, w: a2, h: a3, color: UInt32(a4))
            return 0
        case 32: // SYS_INPUT_POLL
            return pollInput()
        case 33: // SYS_INPUT_WAIT
            return UInt64.max
        case 39: // SYS_INSTR_MAP
            guard let ib = instrBox else { return 0 }
            return UInt64(UInt(bitPattern: UnsafeMutableRawPointer(ib)))
        case 20: // SYS_UPTIME
            return elapsedMs()
        case 21: // SYS_SLEEP(ms)
            usleep(UInt32(min(a0, 1000)) * 1000)
            return 0
        case 26: // SYS_RTC -> [epoch,y,m,d,h,min,s]
            let f = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0))!
            var t = time(nil)
            var tmb = tm()
            gmtime_r(&t, &tmb)
            f[0] = UInt64(t); f[1] = UInt64(tmb.tm_year + 1900); f[2] = UInt64(tmb.tm_mon + 1)
            f[3] = UInt64(tmb.tm_mday); f[4] = UInt64(tmb.tm_hour); f[5] = UInt64(tmb.tm_min); f[6] = UInt64(tmb.tm_sec)
            return 0
        case 1: // SYS_WRITE(fd,buf,len) -> kimios.log (stdout is invisible in LiveContainer)
            if let p = UnsafeMutableRawPointer(bitPattern: UInt(a1)), a2 > 0, a2 < 65536 {
                let text = String(decoding: Data(bytes: p, count: Int(a2)), as: UTF8.self)
                for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
                    KimiLog.write("gui: " + line)
                }
            }
            return a2
        case 3: // SYS_READ
            return 0
        case 11: // SYS_GETPID
            return 1
        case 2: // SYS_EXIT
            KimiLog.write("gui: SYS_EXIT(\(a0))")
            pthread_exit(nil)
            return 0
        case 22: // SYS_BRK
            guard let base = heapArena else { return 0 }
            let baseAddr = UInt64(UInt(bitPattern: base))
            if a0 == 0 { return heapBreak != 0 ? heapBreak : baseAddr }
            if a0 > baseAddr + UInt64(heapSize) { return heapBreak }
            heapBreak = a0
            return heapBreak
        case 12: // SYS_STATS (free frames for `mem`)
            return UInt64(heapSize / 4096)

        // ---- filesystem (sandboxed /disk + RamFS) ----
        case 4: // SYS_OPEN(path,len)
            return KimiFS.shared.open(userStr(a0, a1))
        case 5: // SYS_READ_FILE(fd,offset,buf,len)
            guard let p = userPtr(a2) else { return 0 }
            return KimiFS.shared.readFile(a0, offset: a1, into: p, len: a3)
        case 6: // SYS_CLOSE(fd)
            return KimiFS.shared.close(a0)
        case 8: // SYS_LIST(buf,len)
            guard let p = userPtr(a0) else { return UInt64.max }
            return KimiFS.shared.list(into: p, len: a1)
        case 13: // SYS_CREATE(path,len)
            return KimiFS.shared.create(userStr(a0, a1))
        case 14: // SYS_WRITE_FILE(fd,offset,buf,len)
            guard let p = userPtr(a2) else { return 0 }
            return KimiFS.shared.writeFile(a0, offset: a1, from: p, len: a3)
        case 15: // SYS_DISKINFO
            return KimiFS.shared.diskinfo()
        case 18: // SYS_UNLINK(path,len)
            return KimiFS.shared.unlink(userStr(a0, a1))
        case 19: // SYS_FREEBLOCKS
            return KimiFS.shared.freeblocks()
        case 25: // SYS_RENAME(old,oldlen,new,newlen)
            return KimiFS.shared.rename(userStr(a0, a1), userStr(a2, a3))
        case 27: // SYS_STAT(path,len,out[3])
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a2)) else { return UInt64.max }
            return KimiFS.shared.stat(userStr(a0, a1), out: out)
        case 28: // SYS_LISTDIR(path,len,out,outlen)
            guard let p = userPtr(a2) else { return UInt64.max }
            return KimiFS.shared.listdir(userStr(a0, a1), into: p, len: a3)
        case 29: // SYS_MKDIR(path,len)
            return KimiFS.shared.mkdir(userStr(a0, a1))
        case 30: // SYS_RMDIR(path,len)
            return KimiFS.shared.rmdir(userStr(a0, a1))

        // ---- networking (BSD sockets) ----
        case 34: // SYS_NET(op,...)
            return netSyscall(a0, a1, a2, a3, a4)

        // ---- process services (single native GUI process) ----
        case 23: // SYS_PS(out,capacity) -> one running process record
            guard a1 >= 1, let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else { return UInt64.max }
            out[0] = 1; out[1] = 0; out[2] = 2; out[3] = 0   // pid ppid state=run exit
            return 1
        case 38: // SYS_GFX_BENCH
            return 0
        case 7, 9, 35, 10, 24:
            return UInt64.max

        // ---- host services shared with the Android dispatcher ----
        case 40: // SYS_SYMLINK(target,targetlen,path,pathlen)
            return KimiSystem.symlink(target: userStr(a0, a1), path: userStr(a2, a3))
                ? 0 : UInt64.max
        case 41: // SYS_LINUX_RUN(bin,arg,out) -> iSH emulated Linux guest
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            guard let outp = UnsafeMutableRawPointer(bitPattern: UInt(f[4])) else {
                return UInt64.max
            }
            var length = 0
            let cmd = self.guestCommand(userStr(f[0], f[1]), userStr(f[2], f[3]))
            let code = KimiISH.runCommand(cmd,
                                          output: outp.assumingMemoryBound(to: UInt8.self),
                                          capacity: Int(f[5]),
                                          length: &length,
                                          timeout: 120)
            if code < 0 { return UInt64.max }
            f[6] = UInt64(length)
            f[7] = UInt64(code)
            return 0
        case 51: // SYS_RUN_PATH(path,len,arg,arglen) -> iSH guest, status only
            let cmd = self.guestCommand(userStr(a0, a1), userStr(a2, a3))
            var length = 0
            var scratch = [UInt8](repeating: 0, count: 1)
            let code = scratch.withUnsafeMutableBufferPointer { buf in
                KimiISH.runCommand(cmd, output: buf.baseAddress!, capacity: 1,
                                   length: &length, timeout: 120)
            }
            return code < 0 ? UInt64.max : UInt64(code)
        case 42: // SYS_FETCH_URL(url,urlLen,dest,destLen)
            return KimiFetch.shared.fetchSync(url: userStr(a0, a1), dest: userStr(a2, a3))
                ?? UInt64.max
        case 43: // SYS_LOCAL_TIME(out[9])
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            KimiSystem.localTime(out: out)
            return 0
        case 44: // SYS_LOCATION(out[4])
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            let fix = KimiLocation.shared.snapshot()
            for i in 0..<4 { out[i] = fix[i] }
            return 0
        case 45: // SYS_OPEN_URL(url,len)
            return KimiSystem.openURL(userStr(a0, a1)) ? 0 : UInt64.max
        case 46: // SYS_AUDIO(path,len,cmd)
            if a2 == 4 {
                guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                    return UInt64.max
                }
                return KimiAudio.shared.query(out: out)
            }
            let path = a2 == 0 ? userStr(a0, a1) : nil
            return KimiAudio.shared.command(path: path, cmd: a2)
        case 47: // SYS_IMPORT_FILE(dir,len) or the bounded theme picker
            if a2 != 0 { return KimiImporter.shared.themeRequest(a2) }
            return KimiImporter.shared.launch(dir: userStr(a0, a1)) ? 0 : UInt64.max
        case 49: // SYS_SYSINFO(out[10])
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            KimiSystem.sysinfo(out: out)
            return 0
        case 50: // SYS_PROCLIST(out,capacity)
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            return KimiSystem.procList(out: out, capacity: a1)
        case 52: // SYS_COPY(src,srclen,dst,dstlen)
            return KimiSystem.copyFile(src: userStr(a0, a1), dst: userStr(a2, a3))
                ? 0 : UInt64.max
        case 54: // SYS_PLUGIN_RUN(id,len,bg)
            let id = userStr(a0, a1)
            guard let res = KimiPlugins.run(id: id, background: a2 != 0, outPtr: nil, outCap: 0) else {
                return UInt64.max
            }
            return res.code
        case 55: // SYS_PLUGIN_RUN_OUT(req{id_ptr,id_len,out_ptr,out_cap,out_len,code})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            let id = userStr(f[0], f[1])
            let outp = UnsafeMutablePointer<UInt8>(bitPattern: UInt(f[2]))
            guard let res = KimiPlugins.run(id: id, background: false, outPtr: outp, outCap: Int(f[3])) else {
                return UInt64.max
            }
            f[4] = UInt64(res.len)
            f[5] = res.code
            return res.code
        case 57: // SYS_FETCH_ASYNC(url,urlLen,dest,destLen)
            return KimiFetch.shared.startAsync(url: userStr(a0, a1), dest: userStr(a2, a3))
                ? 0 : UInt64.max
        case 58: // SYS_FETCH_PROGRESS(out[3])
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            return KimiFetch.shared.progress(out: out, slot: 0)
        case 48: // SYS_WEB: embedded WKWebView
            return webSyscall(a0, a1, a2, a3, a4)
        case 56: // SYS_PROC: PTY sessions, scoped agent runs & guest tools setup
            return procSyscall(a0, a1, a2, a3, a4)
        case 59: // SYS_FETCH_AUTH(req{up,ul,dp,dl,kp,kl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.fetchSync(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                bearer: userStr(f[4], f[5])
            ) ?? UInt64.max
        case 61: // SYS_FETCH_HDR(req{up,ul,dp,dl,np,nl,vp,vl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.fetchHdr(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                name: userStr(f[4], f[5]),
                value: userStr(f[6], f[7])
            ) ?? UInt64.max
        case 62: // SYS_FETCH_POST(req{up,ul,dp,dl,bp,bl,cp,cl,np,nl,vp,vl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.fetchPost(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                body: userStr(f[4], f[5]),
                contentType: userStr(f[6], f[7]),
                name: userStr(f[8], f[9]),
                value: userStr(f[10], f[11])
            ) ?? UInt64.max
        case 63: // SYS_FETCH_EX(req{mp,ml,up,ul,dp,dl,bp,bl, 4*(np,nl,vp,vl), follow, hp, hl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            var hdrs: [(String, String)] = []
            for i in 0..<4 {
                let b = 8 + i * 4
                if f[b + 1] > 0 {
                    hdrs.append((userStr(f[b], f[b + 1]), userStr(f[b + 2], f[b + 3])))
                }
            }
            let hdrDest = f[26] > 0 ? userStr(f[25], f[26]) : nil
            return KimiFetch.shared.fetchEx(
                method: userStr(f[0], f[1]),
                url: userStr(f[2], f[3]),
                dest: userStr(f[4], f[5]),
                body: userStr(f[6], f[7]),
                headers: hdrs,
                follow: f[24] != 0,
                headerDest: hdrDest
            ) ?? UInt64.max
        case 65: // SYS_FETCH_ASYNC_EX(req{up,ul,dp,dl,cp,cl,hp,hl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.startAsyncSlot(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                body: nil,
                contentType: nil,
                cookie: f[5] > 0 ? userStr(f[4], f[5]) : nil,
                headerDest: f[7] > 0 ? userStr(f[6], f[7]) : nil,
                reqHeaderPath: nil,
                slot: 0
            ) ? 0 : UInt64.max
        case 66: // SYS_FETCH_ASYNC_SLOT(req{up,ul,dp,dl,cp,cl,hp,hl,slot,rp,rl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.startAsyncSlot(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                body: nil,
                contentType: nil,
                cookie: f[5] > 0 ? userStr(f[4], f[5]) : nil,
                headerDest: f[7] > 0 ? userStr(f[6], f[7]) : nil,
                reqHeaderPath: f[10] > 0 ? userStr(f[9], f[10]) : nil,
                slot: Int(f[8])
            ) ? 0 : UInt64.max
        case 67: // SYS_FETCH_PROGRESS_SLOT(out[3], slot)
            guard let out = UnsafeMutablePointer<UInt64>(bitPattern: UInt(a0)) else {
                return UInt64.max
            }
            return KimiFetch.shared.progress(out: out, slot: Int(a1))
        case 68: // SYS_FETCH_ASYNC_POST(req{up,ul,dp,dl,bp,bl,ctp,ctl,ckp,ckl,hp,hl,slot,rp,rl})
            guard let base = userPtr(a0) else { return UInt64.max }
            let f = base.assumingMemoryBound(to: UInt64.self)
            return KimiFetch.shared.startAsyncSlot(
                url: userStr(f[0], f[1]),
                dest: userStr(f[2], f[3]),
                body: userStr(f[4], f[5]),
                contentType: f[7] > 0 ? userStr(f[6], f[7]) : nil,
                cookie: f[9] > 0 ? userStr(f[8], f[9]) : nil,
                headerDest: f[11] > 0 ? userStr(f[10], f[11]) : nil,
                reqHeaderPath: f[14] > 0 ? userStr(f[13], f[14]) : nil,
                slot: Int(f[12])
            ) ? 0 : UInt64.max
        case 69: // SYS_SET_WINDOW_BRIGHTNESS
            return KimiSystem.setBrightness(a0)
        case 70: // SYS_DEVICE_CONNECTIONS
            return KimiConnections.shared.request(a0)
        default:
            return UInt64.max
        }
    }

    private func isISHSlot(_ slot: UInt64) -> Bool {
        (slot >> 32) == 0x4953485F
    }

    /// Mirror Android's `split_guest_args`: tokenize quoted arguments without
    /// invoking a shell so agent prompts remain literal argv entries.
    private func splitGuestArgs(_ arg: String) -> [String] {
        var result: [String] = []
        let bytes = Array(arg.utf8)
        var i = 0
        while i < bytes.count && result.count < 60 {
            while i < bytes.count && (bytes[i] == 0x20 || bytes[i] == 0x09) { i += 1 }
            if i >= bytes.count { break }
            var token: [UInt8] = []
            var quote: UInt8 = 0
            while i < bytes.count {
                var c = bytes[i]
                if quote == 0 && (c == 0x20 || c == 0x09) { break }
                if quote == 0 && (c == 0x27 || c == 0x22) {
                    quote = c
                    i += 1
                    continue
                }
                if quote != 0 && c == quote {
                    quote = 0
                    i += 1
                    continue
                }
                if c == 0x5c && quote != 0x27 && i + 1 < bytes.count {
                    i += 1
                    c = bytes[i]
                }
                token.append(c)
                i += 1
            }
            result.append(String(decoding: token, as: UTF8.self))
        }
        return result
    }

    private func spawnProc(_ reqPtr: UInt64, withKey: Bool) -> UInt64 {
        guard let base = userPtr(reqPtr) else { return UInt64.max }
        let f = base.assumingMemoryBound(to: UInt64.self)
        let bin = userStr(f[0], f[1])
        let arg = userStr(f[2], f[3])
        let rows = f[4]
        let cols = f[5]

        var extraEnv: [String] = []
        let baseName = (bin as NSString).lastPathComponent
        if baseName == "gemini" {
            extraEnv.append("GEMINI_CLI_NO_RELAUNCH=1")
        }
        if withKey {
            let envName: String?
            switch baseName {
            case "claude": envName = "ANTHROPIC_API_KEY"
            case "codex":  envName = "CODEX_API_KEY"
            case "gemini": envName = "GEMINI_API_KEY"
            case "aider":  envName = "OPENAI_API_KEY"
            default:       envName = nil
            }
            let keyLen = Int(f[7])
            guard let envName, keyLen > 0, keyLen <= 256, let kp = userPtr(f[6]) else {
                return UInt64.max
            }
            let keyBytes = UnsafeBufferPointer(start: kp.assumingMemoryBound(to: UInt8.self), count: keyLen)
            for b in keyBytes {
                if b <= 0x20 || b > 0x7e { return UInt64.max }
            }
            let keyStr = String(decoding: keyBytes, as: UTF8.self)
            extraEnv.append("\(envName)=\(keyStr)")
        }

        if !withKey && KimiNode.shared.canRun(bin: bin, arg: arg),
           let slot = KimiNode.shared.spawnServer(port: 4199) {
            return slot
        }

        if KimiISH.available() {
            var prog = bin.isEmpty ? "/bin/sh" : bin
            if !prog.hasPrefix("/") && prog.contains("/") { prog = "/" + prog }
            var argv = [prog]
            if !arg.isEmpty {
                argv.append(contentsOf: splitGuestArgs(arg))
            }
            // Mirror Android's user-local pip prefix substitution (`@home`).
            if baseName == "python3" && argv.count >= 6 &&
               argv[1] == "-m" && argv[2] == "pip" &&
               argv[4] == "--prefix" && argv[5] == "@home" {
                argv[5] = "/disk/home/.local"
            }

            let rawArgs = argv.map { strdup($0) ?? strdup("")! }
            let rawEnv = extraEnv.map { strdup($0) ?? strdup("")! }
            let cArgs = rawArgs.map { UnsafePointer<CChar>($0) }
            let cEnv = rawEnv.map { UnsafePointer<CChar>($0) }
            defer {
                rawArgs.forEach { free($0) }
                rawEnv.forEach { free($0) }
            }

            var slot: UInt64 = 0
            let rc: Int32 = cArgs.withUnsafeBufferPointer { ab in
                cEnv.withUnsafeBufferPointer { eb in
                    "/disk/home".withCString { cwd in
                        kimi_pty_spawn_argv(
                            ab.baseAddress!, Int32(ab.count), cwd,
                            eb.count > 0 ? eb.baseAddress : nil, Int32(eb.count),
                            Int32(min(rows, UInt64(Int32.max))),
                            Int32(min(cols, UInt64(Int32.max))),
                            &slot
                        )
                    }
                }
            }
            if rc == 0 { return slot }
            return UInt64.max
        }

        if withKey { return UInt64.max }
        return KimiRemoteTTY.shared.spawn(bin: bin, arg: arg, rows: rows, cols: cols) ?? UInt64.max
    }

    private func procSyscall(_ op: UInt64, _ a1: UInt64, _ a2: UInt64,
                             _ a3: UInt64, _ a4: UInt64) -> UInt64 {
        switch Int(op) {
        case 0: // spawn without key
            return spawnProc(a1, withKey: false)
        case 8: // spawn with scoped agent API key
            return spawnProc(a1, withKey: true)
        case 9: // guest tools installer (0 poll, 1 start, 2 cancel)
            return KimiGuestTools.shared.request(a1)
        case 1: // read(slot,buf,cap)
            guard let p = UnsafeMutableRawPointer(bitPattern: UInt(a2)) else { return 0 }
            if isISHSlot(a1) {
                let n = kimi_pty_read(a1, p, Int(a3))
                return n < 0 ? UInt64.max : UInt64(n)
            }
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.read(slot: a1, into: p, cap: a3)
            }
            return KimiRemoteTTY.shared.read(slot: a1, into: p, cap: a3)
        case 2: // write(slot,buf,len)
            guard let p = UnsafeMutableRawPointer(bitPattern: UInt(a2)) else { return 0 }
            if isISHSlot(a1) {
                let n = kimi_pty_write(a1, p, Int(a3))
                return n < 0 ? UInt64.max : UInt64(n)
            }
            let data = Data(bytes: p, count: Int(a3))
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.write(slot: a1, data: data)
            }
            return KimiRemoteTTY.shared.write(slot: a1, data: data)
        case 3: // kill(slot)
            if isISHSlot(a1) {
                return kimi_pty_close(a1) == 0 ? 0 : UInt64.max
            }
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.close(slot: a1) ? 0 : UInt64.max
            }
            return KimiRemoteTTY.shared.close(slot: a1) ? 0 : UInt64.max
        case 4: // resize(slot,rows,cols)
            if isISHSlot(a1) {
                return kimi_pty_resize(a1, Int32(a2), Int32(a3)) == 0 ? 0 : UInt64.max
            }
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.resize(slot: a1, rows: a2, cols: a3) ? 0 : UInt64.max
            }
            return KimiRemoteTTY.shared.resize(slot: a1, rows: a2, cols: a3) ? 0 : UInt64.max
        case 5: // status
            if isISHSlot(a1) {
                let st = kimi_pty_status(a1)
                return st < 0 ? UInt64.max : UInt64(st)
            }
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.status(slot: a1)
            }
            return KimiRemoteTTY.shared.status(slot: a1)
        case 6: // close
            if isISHSlot(a1) {
                return kimi_pty_close(a1) == 0 ? 0 : UInt64.max
            }
            if KimiNode.shared.isLocalSlot(a1) {
                return KimiNode.shared.close(slot: a1) ? 0 : UInt64.max
            }
            return KimiRemoteTTY.shared.close(slot: a1) ? 0 : UInt64.max
        case 7: // capability
            if KimiISH.available() { return 1 }
            return KimiRemoteTTY.shared.supported() ? 1 : 0
        default:
            return UInt64.max
        }
    }

    private func webSyscall(_ op: UInt64, _ a1: UInt64, _ a2: UInt64,
                            _ a3: UInt64, _ a4: UInt64) -> UInt64 {
        switch Int(op) {
        case 0: // init(width,height)
            return KimiWeb.shared.initialize(w: Int(a1), h: Int(a2)) ? 0 : UInt64.max
        case 1: // buffer pointer
            guard let p = KimiWeb.shared.buffer() else { return 0 }
            return UInt64(UInt(bitPattern: p))
        case 2: // render(force) -> sequence
            return KimiWeb.shared.render(force: a1 != 0)
        case 3: // touch(x,y,action)
            return KimiWeb.shared.touch(x: UInt32(a1), y: UInt32(a2), action: UInt32(a3))
                ? 0 : UInt64.max
        case 4: // load(url)
            return KimiWeb.shared.load(userStr(a1, a2)) ? 0 : UInt64.max
        case 5: return KimiWeb.shared.back() ? 0 : UInt64.max
        case 6: return KimiWeb.shared.forward() ? 0 : UInt64.max
        case 7: return KimiWeb.shared.reload() ? 0 : UInt64.max
        case 8: return writeString(KimiWeb.shared.url(), ptr: a1, cap: a2)
        case 9: return writeString(KimiWeb.shared.title(), ptr: a1, cap: a2)
        case 10: return KimiWeb.shared.canGoBack() ? 1 : 0
        case 11: return KimiWeb.shared.canGoForward() ? 1 : 0
        case 12: return KimiWeb.shared.viewport(w: Int(a1), h: Int(a2)) ? 0 : UInt64.max
        case 13: return KimiWeb.shared.pause() ? 0 : UInt64.max
        case 14: return KimiWeb.shared.resume() ? 0 : UInt64.max
        default: return UInt64.max
        }
    }

    private func writeString(_ text: String, ptr: UInt64, cap: UInt64) -> UInt64 {
        let bytes = Array(text.utf8)
        let n = min(bytes.count, Int(cap))
        if n > 0, let p = UnsafeMutableRawPointer(bitPattern: UInt(ptr)) {
            memcpy(p, bytes, n)
        }
        return UInt64(n)
    }

    private func netSyscall(_ op: UInt64, _ a1: UInt64, _ a2: UInt64, _ a3: UInt64, _ a4: UInt64) -> UInt64 {
        switch Int(op) {
        case 0: return KimiNet.shared.status()
        case 1:
            guard let out = userPtr(a3) else { return UInt64.max }
            return KimiNet.shared.resolve(userStr(a1, a2), out: out)
        case 2: return KimiNet.shared.connect(ip: a1, port: a2, timeoutMs: a3)
        case 3:
            guard let p = userPtr(a2) else { return 0 }
            return KimiNet.shared.send(slot: a1, buf: p, len: a3)
        case 4:
            guard let p = userPtr(a2) else { return 0 }
            return KimiNet.shared.recv(slot: a1, buf: p, len: a3, timeoutMs: a4)
        case 5: return KimiNet.shared.close(slot: a1)
        default: return UInt64.max
        }
    }

    private func userStr(_ ptr: UInt64, _ len: UInt64) -> String {
        guard len > 0, let p = UnsafeMutableRawPointer(bitPattern: UInt(ptr)) else { return "" }
        return String(data: Data(bytes: p, count: Int(len)), encoding: .utf8) ?? ""
    }

    private func userPtr(_ p: UInt64) -> UnsafeMutableRawPointer? {
        UnsafeMutableRawPointer(bitPattern: UInt(p))
    }

    /// Build a guest command line from a sysroot-relative binary + argument
    /// payload (SYS_LINUX_RUN / SYS_RUN_PATH). `usr/bin/node` -> `/usr/bin/node`.
    private func guestCommand(_ bin: String, _ arg: String) -> String {
        var path = bin
        if !path.hasPrefix("/") && path.contains("/") { path = "/" + path }
        let a = arg.trimmingCharacters(in: .whitespacesAndNewlines)
        return a.isEmpty ? path : path + " " + a
    }

    private func present(rect x0: UInt64, _ y0: UInt64, _ x1: UInt64, _ y1: UInt64) {
        guard let b = backPtr, let f = frontPtr else { return }
        let xa = Int(min(x0, UInt64(width))), xb = Int(min(x1, UInt64(width)))
        let ya = Int(min(y0, UInt64(height))), yb = Int(min(y1, UInt64(height)))
        if xb <= xa || yb <= ya { return }
        let rowBytes = (xb - xa) * 4
        for y in ya..<yb {
            let off = y * stride + xa * 4
            memcpy(f + off, b + off, rowBytes)
        }
        presentCount &+= 1
        if presentCount == 1 { KimiLog.write("first frame presented") }
        onPresent?()
    }

    private func fill(x: UInt64, y: UInt64, w: UInt64, h: UInt64, color: UInt32) {
        guard let b = backPtr else { return }
        let px = b.assumingMemoryBound(to: UInt32.self)
        let xe = min(Int(x + w), width), ye = min(Int(y + h), height)
        for j in Int(y)..<ye {
            for i in Int(x)..<xe { px[j * width + i] = color }
        }
    }
}

// MARK: - C-ABI entry points resolved by the Rust staticlib

@_cdecl("kimi_host_syscall")
func kimi_host_syscall(_ n: UInt64, _ a0: UInt64, _ a1: UInt64,
                       _ a2: UInt64, _ a3: UInt64, _ a4: UInt64) -> UInt64 {
    KimiHost.shared.syscall(n, a0, a1, a2, a3, a4)
}

@_cdecl("kimi_host_cntpct")
func kimi_host_cntpct() -> UInt64 {
    KimiHost.shared.cntpct()
}
