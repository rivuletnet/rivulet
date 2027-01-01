import RivuletControl
import RivuletKit
import SwiftUI

extension View {
    /// Asks before a change makes a provider's configuration the user's own
    /// (``KernelStore/requestTakeover(then:)``): what the user is doing, what it means for the rest, then 改 or 取消.
    /// The window has it once. A `sheet` that makes changes has its own, as nothing can be asked
    /// underneath it.
    public func takeoverConfirmation(store: KernelStore, sheet: Bool = false) -> some View {
        modifier(TakeoverConfirmation(store: store, sheet: sheet))
    }
}

struct TakeoverConfirmation: ViewModifier {
    let store: KernelStore
    let sheet: Bool
    @State private var id = UUID()

    private var asks: Bool { store.takeoverRequest != nil && store.takeoverSheet == (sheet ? id : nil) }

    func body(content: Content) -> some View {
        content.alert(
            store.takeoverRequest?.title ?? "",
            isPresented: Binding(get: { asks }, set: { if !$0 && asks { store.takeoverRequest = nil } }),
            presenting: store.takeoverRequest
        ) { _ in
            Button(L("改")) { store.confirmTakeover() }
            Button(L("取消"), role: .cancel) { store.takeoverRequest = nil }
        } message: {
            Text($0.consequence)
        }
        .onAppear { if sheet { store.takeoverSheet = id } }
        .onDisappear { if store.takeoverSheet == id { store.takeoverSheet = nil } }
    }
}

extension View {
    /// Asks before a configuration follows its provider again, which drops what was changed.
    public func handBackConfirmation(_ asking: Binding<Bool>, store: KernelStore?) -> some View {
        alert(TextTable.text(.message, "follow_again_title"), isPresented: asking) {
            Button(L("改回"), role: .destructive) { store?.handBack() }
            Button(L("取消"), role: .cancel) {}
        } message: {
            Text(TextTable.text(.message, "follow_again_drops"))
        }
    }
}

/// Who the configuration belongs to: `订阅 · 示例机场` or `自定义`.
public enum Ownership {
    public static func host(_ url: String) -> String {
        ConfigText.providerHost(url)
    }

    @MainActor
    public static func label(_ store: KernelStore) -> String {
        store.managed.map { "\(TextTable.text(.message, "profile_provider")) · \(ConfigText.provider($0))" }
            ?? TextTable.text(.message, "profile_own")
    }

    @MainActor
    public static func object(_ store: KernelStore) -> AppObject {
        store.isManaged ? .subscription : .config
    }

    /// The provider's format: `Clash`, `sing-box`.
    public static func format(_ f: ConfigImportFormat?) -> String? {
        switch f {
        case .rivulet?: "Rivulet"
        case .clash?: "Clash"
        case .singBox?: "sing-box"
        case .surge?: "Surge"
        case .unknown(let raw)?: raw
        case nil: nil
        }
    }
}
