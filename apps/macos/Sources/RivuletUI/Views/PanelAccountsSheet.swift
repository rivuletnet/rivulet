import RivuletControl
import SwiftUI

/// The account editor keeps the exact device snapshot behind each edit, including
/// while the user confirms removal or the bundled kernel prepares a password.
public struct PanelAccountsSheet: View {
    let store: KernelStore
    @Environment(\.dismiss) private var dismiss
    @State private var adding: Bool
    @State private var username = ""
    @State private var password = ""
    @State private var level = "read_only"
    @State private var hashing = false
    @State private var submitting = false
    @State private var failure: String?
    @State private var removal: Removal?
    @State private var discarding = false
    @FocusState private var naming: Bool

    private struct Removal {
        let name: String
        let remaining: [JSONValue]
        let snapshot: PanelBindings
    }

    public init(store: KernelStore) {
        self.store = store
        _adding = State(initialValue: DeviceShape.accounts(store.device?.settings ?? .null) == 0)
    }

    private var kernel: String? { store.service?.env.offlineKernel }
    private var busy: Bool { hashing || store.deviceBusy }
    private var dirty: Bool { adding && (!username.isEmpty || !password.isEmpty || level != "read_only") }

    public var body: some View {
        let settings = store.device?.settings ?? .null
        let list = DeviceShape.accountList(settings)
        let snapshot = PanelBindings(store: store, settings: settings)
        VStack(spacing: 0) {
            HStack {
                Image(systemName: adding ? "person.badge.plus" : "person.2")
                    .font(.system(size: 19, weight: .medium)).foregroundStyle(Theme.accentText).accessibilityHidden(true)
                Text(adding ? L("添加账户") : L("面板账户")).font(.system(size: 16, weight: .semibold))
                if !adding { Text(list.count.formatted(.number.locale(RivuletLanguage.current.locale))).foregroundStyle(Theme.t3).monospacedDigit() }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                if !adding {
                    Button(L("添加账户"), systemImage: "plus") { compose(true) }
                        .buttonStyle(.borderless).disabled(busy || !store.status.isOpen)
                }
            }
            .padding(.horizontal, 20).frame(height: 58)
            Divider()
            Group {
                if adding {
                    Form {
                        Section {
                            TextField(L("用户名"), text: $username).focused($naming)
                                .textContentType(.username).autocorrectionDisabled()
                            SecureField(L("密码"), text: $password).textContentType(.newPassword)
                        }
                        Section {
                            levelPicker(L("权限"), selection: $level)
                        }
                    }
                    .formStyle(.grouped)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if list.isEmpty {
                    ContentUnavailableView(L("暂无账户"), systemImage: "person.crop.circle")
                } else {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(Array(list.enumerated()), id: \.offset) { i, account in
                                if i != 0 { Divider().padding(.leading, 30) }
                                row(account, at: i, in: list, snapshot: snapshot)
                            }
                        }
                        .padding(.horizontal, 20).padding(.vertical, 6)
                    }
                }
            }
            .background(Theme.raised)
            .disabled(busy || !store.status.isOpen)
            Divider()
            HStack(spacing: 10) {
                if let error = failure ?? store.deviceError {
                    Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.danger)
                        .font(.callout).lineLimit(2).help(error)
                } else if adding && kernel == nil {
                    Text(L("找不到内核，无法生成密码哈希")).font(.callout).foregroundStyle(Theme.t3)
                } else if adding && !username.isEmpty {
                    if !DeviceShape.validUsername(username) {
                        Text(L("1–64 位英文字母、数字或 . _ - @")).font(.callout).foregroundStyle(Theme.t3)
                    } else if list.contains(where: { $0["username"]?.stringValue == username }) {
                        Text(L("用户名已存在")).font(.callout).foregroundStyle(Theme.danger)
                    }
                }
                Spacer(minLength: 0)
                if adding {
                    Button(L("取消")) {
                        if dirty { discarding = true } else { cancel(list.isEmpty) }
                    }
                        .keyboardShortcut(.cancelAction)
                    Button(L("添加")) { add(to: list, snapshot: snapshot) }
                        .keyboardShortcut(.defaultAction).disabled(!canAdd(list))
                } else {
                    Button(L("完成")) { dismiss() }.keyboardShortcut(.defaultAction)
                }
            }
            .padding(.horizontal, 16).frame(height: 54).disabled(busy)
        }
        .frame(width: 482, height: 346)
        .interactiveDismissDisabled(busy || dirty)
        .confirmationDialog(L("放弃新账户？"), isPresented: $discarding, titleVisibility: .visible) {
            Button(L("放弃更改"), role: .destructive) { cancel(list.isEmpty) }
            Button(L("继续编辑"), role: .cancel) {}
        }
        .onAppear { naming = adding }
        .onChange(of: submitting && !store.deviceBusy) { _, submitted in
            guard submitted else { return }
            submitting = false
            if store.deviceError == nil { compose(false) }
        }
        .confirmationDialog(L("删除账户「%@」？", removal?.name ?? ""), isPresented: Binding(
            get: { removal != nil }, set: { if !$0 { removal = nil } }
        ), titleVisibility: .visible, presenting: removal) { request in
            Button(L("删除"), role: .destructive) { save(request.remaining, snapshot: request.snapshot) }
            Button(L("取消"), role: .cancel) {}
        }
    }

    private func row(_ account: JSONValue, at i: Int, in list: [JSONValue], snapshot: PanelBindings) -> some View {
        let name = account["username"]?.stringValue ?? "—"
        return HStack(spacing: 10) {
            Image(systemName: "person.crop.circle").foregroundStyle(Theme.t3).font(.system(size: 17)).frame(width: 20)
            Text(name).lineLimit(1).truncationMode(.middle).help(name)
            Spacer(minLength: 0)
            levelPicker(name, selection: Binding(
                get: { account["level"]?.stringValue ?? "read_only" },
                set: { new in
                    var next = list
                    next[i] = DeviceShape.account(account, level: new)
                    save(next, snapshot: snapshot)
                }))
                .labelsHidden().frame(width: 112)
            Button {
                var next = list
                next.remove(at: i)
                removal = Removal(name: name, remaining: next, snapshot: snapshot)
            } label: {
                Image(systemName: "minus.circle").foregroundStyle(Theme.t3)
                    .frame(width: 24, height: 24).contentShape(Rectangle())
            }
            .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
            .help(L("删除账户 %@", name)).accessibilityLabel(L("删除账户 %@", name))
        }
        .frame(height: 43)
    }

    private func levelPicker(_ title: String, selection: Binding<String>) -> some View {
        Picker(title, selection: selection) {
            ForEach(DeviceShape.accountLevels, id: \.level) { Text($0.title).tag($0.level) }
        }
    }

    private func cancel(_ empty: Bool) {
        compose(false)
        if empty { dismiss() }
    }

    private func compose(_ on: Bool) {
        username = ""
        password = ""
        level = "read_only"
        failure = nil
        adding = on
        naming = on
    }

    private func canAdd(_ list: [JSONValue]) -> Bool {
        kernel != nil && store.status.isOpen && !busy && !password.isEmpty && DeviceShape.validUsername(username)
            && !list.contains { $0["username"]?.stringValue == username }
    }

    private func save(_ accounts: [JSONValue], snapshot: PanelBindings) {
        failure = snapshot.replaceAccounts(accounts) ? nil : L("面板设置已变化，请核对后重试")
    }

    private func add(to list: [JSONValue], snapshot: PanelBindings) {
        guard let kernel, canAdd(list) else { return }
        hashing = true
        failure = nil
        let name = username, access = level, secret = password
        Task {
            let result = await ServiceEnvironment.hashPassword(secret, kernel: kernel)
            hashing = false
            switch result {
            case .success(let hash):
                password = ""
                save(list + [DeviceShape.account(username: name, hash: hash, level: access)], snapshot: snapshot)
                submitting = failure == nil
            case .failure(let f):
                failure = f.message
            }
        }
    }
}
