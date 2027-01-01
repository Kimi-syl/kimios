// ViewController: hosts the Metal view, forwards UIKit multi-touch and
// hardware keyboard input to the KimiOS input queue, and launches the native
// GUI loop on a dedicated thread.

import UIKit
import MetalKit

final class ViewController: UIViewController {
    private var mtkView: MTKView!
    private var renderer: Renderer?
    private var guiThread: Thread?
    private var aspect: CGFloat = 1080.0 / 1920.0
    private var primaryTouch: UITouch?
    private var secondaryTouch: UITouch?

    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }

    override func viewDidLoad() {
        KimiLog.write("viewDidLoad start")
        super.viewDidLoad()
        view.backgroundColor = .black
        view.isMultipleTouchEnabled = true

        guard let device = MTLCreateSystemDefaultDevice() else {
            KimiLog.write("FATAL Metal unavailable"); return
        }

        let scale = UIScreen.main.scale
        let bounds = view.bounds
        let pxW = Int((min(bounds.width, bounds.height) * scale).rounded())
        let pxH = Int((max(bounds.width, bounds.height) * scale).rounded())
        KimiLog.write("configure host px=\(pxW)x\(pxH)")
        KimiHost.shared.configure(device: device, width: pxW, height: pxH)
        KimiLog.write("host configured fb=\(KimiHost.shared.width)x\(KimiHost.shared.height)")
        let fbW = KimiHost.shared.width
        let fbH = KimiHost.shared.height
        aspect = CGFloat(fbW) / CGFloat(max(1, fbH))

        guard let renderer = Renderer(device: device, width: fbW, height: fbH) else {
            KimiLog.write("FATAL Metal renderer unavailable"); return
        }
        self.renderer = renderer

        let mv = MTKView(frame: view.bounds, device: device)
        mv.delegate = renderer
        mv.colorPixelFormat = .bgra8Unorm
        mv.clearColor = MTLClearColorMake(0, 0, 0, 1)
        mv.isPaused = true                 // render only when the GUI presents
        mv.enableSetNeedsDisplay = true
        mv.preferredFramesPerSecond = 120  // ProMotion where available
        mv.autoResizeDrawable = true
        mv.contentMode = .scaleToFill
        mv.isMultipleTouchEnabled = true
        view.addSubview(mv)
        self.mtkView = mv

        KimiHost.shared.onPresent = { [weak mv] in
            DispatchQueue.main.async { mv?.setNeedsDisplay() }
        }

        let t = Thread { KimiLog.write("gui thread: kimi_gui_start"); kimi_gui_start() }
        t.name = "kimios.gui"
        t.stackSize = 64 << 20 // Ui + draw call chains overflow the 512KB default
        t.qualityOfService = .userInteractive
        t.start()
        guiThread = t
        KimiLog.write("viewDidLoad done, gui thread started")

        // Hub OAuth token refresh runs off the GUI thread (mirrors MainActivity.java).
        DispatchQueue.global(qos: .utility).async {
            while true {
                if kimi_refresh_pending() != 0 {
                    _ = kimi_refresh_token()
                }
                Thread.sleep(forTimeInterval: 15.0)
            }
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        // Fill portrait screens edge-to-edge; aspect-fit on landscape/iPad.
        let b = view.bounds
        var w = b.width
        var h = w / aspect
        if h > b.height { h = b.height; w = h * aspect }
        mtkView.frame = CGRect(x: (b.width - w) / 2, y: (b.height - h) / 2, width: w, height: h)
    }

    // MARK: touches -> KimiOS input (normalized 1080x1920 + primary-finger + pinch)

    private func fbPoint(_ touch: UITouch) -> (Int, Int) {
        let p = touch.location(in: mtkView)
        let bw = max(1, mtkView.bounds.width), bh = max(1, mtkView.bounds.height)
        let x = Int(p.x / bw * 1080.0)
        let y = Int(p.y / bh * 1920.0)
        return (max(0, min(1079, x)), max(0, min(1919, y)))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            if primaryTouch == nil {
                primaryTouch = t
                let (x, y) = fbPoint(t)
                KimiHost.shared.pushTouch(x: x, y: y, state: 1)
            } else if secondaryTouch == nil && t !== primaryTouch {
                secondaryTouch = t
                if let p0 = primaryTouch {
                    let (x0, y0) = fbPoint(p0)
                    let (x1, y1) = fbPoint(t)
                    KimiHost.shared.pushPointers(count: 2, x0: x0, y0: y0, x1: x1, y1: y1)
                }
            }
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if let p0 = primaryTouch, let p1 = secondaryTouch {
            let (x0, y0) = fbPoint(p0)
            let (x1, y1) = fbPoint(p1)
            KimiHost.shared.pushPointers(count: 2, x0: x0, y0: y0, x1: x1, y1: y1)
        } else if let p0 = primaryTouch, touches.contains(p0) {
            let (x, y) = fbPoint(p0)
            KimiHost.shared.pushMove(x: x, y: y)
        }
    }

    private func finishTouches(_ touches: Set<UITouch>, cancelled: Bool) {
        for t in touches {
            if t === secondaryTouch {
                secondaryTouch = nil
                if let p0 = primaryTouch {
                    let (x0, y0) = fbPoint(p0)
                    KimiHost.shared.pushPointers(count: 1, x0: x0, y0: y0, x1: x0, y1: y0)
                }
            } else if t === primaryTouch {
                let (x, y) = fbPoint(t)
                primaryTouch = nil
                if secondaryTouch != nil {
                    secondaryTouch = nil
                    KimiHost.shared.pushPointers(count: 1, x0: x, y0: y, x1: x, y1: y)
                }
                KimiHost.shared.pushTouch(x: x, y: y, state: cancelled ? -1 : 0)
            }
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        finishTouches(touches, cancelled: false)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        finishTouches(touches, cancelled: true)
    }

    // MARK: hardware keyboard

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var handled = false
        for press in presses {
            guard let key = press.key else { continue }
            switch key.keyCode {
            case .keyboardEscape:
                _ = kimi_request_back()
                handled = true
            case .keyboardDeleteOrBackspace:
                _ = kimi_push_key(0x08)
                handled = true
            case .keyboardReturnOrEnter:
                _ = kimi_push_key(0x0a)
                handled = true
            case .keyboardTab:
                _ = kimi_push_key(0x09)
                handled = true
            default:
                if let scalar = key.characters.unicodeScalars.first, scalar.value >= 0x20 {
                    _ = kimi_push_key(scalar.value)
                    handled = true
                }
            }
        }
        if !handled { super.pressesBegan(presses, with: event) }
    }
}
