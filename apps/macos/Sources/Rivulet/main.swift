import AppKit
import RivuletUI

RivuletLanguage.configure()
let app = NSApplication.shared
let controller = AppController()
if UserDefaults.standard.bool(forKey: "e2eHeadless") {
    // The end-to-end test of the start path in the VM, which has no login session for
    // windows: the app's core without the menu bar and windows.
    controller.startCore(headless: true)
    RunLoop.main.run()
} else {
    app.delegate = controller
    app.run()
}
