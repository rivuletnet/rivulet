import RivuletControl
import RivuletKit
import SwiftUI

extension DevicesModel {
    /// The switch that lets `device` do this.
    package func switched(_ permission: Permission, _ device: LinkedDevice) -> Binding<Bool> {
        Binding(get: { self.allows(permission, device) }, set: { self.allow(permission, device.id, $0) })
    }
}
