import AppKit
import RivuletControl
import Testing
import UserNotifications

@testable import RivuletKit
@testable import RivuletUI

/// Opening and quitting the app beside a proxy that runs on its own.
@MainActor @Suite struct LaunchTests {
    func event(_ id: AEEventID, _ parameter: (AEKeyword, OSType)? = nil, reason: OSType? = nil) -> NSAppleEventDescriptor {
        let e = NSAppleEventDescriptor(
            eventClass: AEEventClass(kCoreEventClass), eventID: id, targetDescriptor: nil,
            returnID: AEReturnID(kAutoGenerateReturnID), transactionID: AETransactionID(kAnyTransactionID))
        if let (key, value) = parameter {
            e.setParam(NSAppleEventDescriptor(enumCode: value), forKeyword: key)
        }
        if let reason { e.setAttribute(NSAppleEventDescriptor(enumCode: reason), forKeyword: AEKeyword(kAEQuitReason)) }
        return e
    }

    @Test func whoeverOpensTheAppSeesItsWindow() {
        let atLogin = event(kAEOpenApplication, (keyAEPropData, keyAELaunchedAsLogInItem))
        #expect(Launch(event: event(kAEOpenApplication), notification: false).opensWindow(asked: nil))
        #expect(Launch(event: nil, notification: false).opensWindow(asked: nil), "from a terminal")
        #expect(!Launch(event: atLogin, notification: false).opensWindow(asked: nil))
        #expect(!Launch(event: event(kAEOpenApplication), notification: true).opensWindow(asked: nil))
        #expect(Launch(event: atLogin, notification: false).opensWindow(asked: true))
        #expect(!Launch(event: nil, notification: false).opensWindow(asked: false))
    }

    @Test func quittingTellsOnceThatTheProxyGoesOn() throws {
        let name = "quit-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let on = SampleKernel.capture(desired: SampleKernel.tunOnly)
        #expect(on.actual.tun == true)
        var off = on
        (off.actual.tun, off.actual.systemProxy) = (false, false)
        #expect(!QuitNotice.isDue(capture: nil, asked: .user, defaults: defaults), "no kernel")
        #expect(!QuitNotice.isDue(capture: off, asked: .user, defaults: defaults))
        #expect(!QuitNotice.isDue(capture: on, asked: .system, defaults: defaults))
        #expect(!QuitNotice.isDue(capture: on, asked: .successor, defaults: defaults))
        #expect(QuitNotice.isDue(capture: on, asked: .user, defaults: defaults))
        #expect(!QuitNotice.isTold(.denied) && !QuitNotice.isTold(.notDetermined) && QuitNotice.isTold(.authorized))
        defaults.set(true, forKey: QuitNotice.toldKey)
        #expect(!QuitNotice.isDue(capture: on, asked: .user, defaults: defaults), "once")
    }

    @Test func loggingOutIsNoQuitOfTheUsers() {
        #expect(QuitNotice.Asked(nil) == .user)
        #expect(QuitNotice.Asked(event(kAEOpenApplication)) == .user)
        #expect(QuitNotice.Asked(event(kAEQuitApplication)) == .user)
        #expect(QuitNotice.Asked(event(kAEQuitApplication, reason: kAELogOut)) == .system)
    }

    @Test func thePromptSaysWhatThePasswordIsFor() {
        #expect(
            AppleScriptAdmin.script(#"echo "a\b""#, to: "更新系统服务")
                == #"do shell script "echo \"a\\b\"" with prompt "更新系统服务。" with administrator privileges"#)
    }
}
