import RivuletControl
import RivuletKit
import RivuletViews
import SwiftUI

/// What the command line switch is for, shown and not told: one exchange with an agent, the
/// change it leaves to take back, and things to say to it.
public struct CommandIntro: View {
    @State private var copied: String?

    public init() {}

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            said("ask")
            answered("finding", by: "rivulet why github.com")
            said("agree")
            answered("done", by: "rivulet groups select proxy osaka")
            change
            Divider().padding(.vertical, 4)
            Text(words("try")).font(.system(size: 12)).foregroundStyle(Theme.t3)
            VStack(spacing: 2) {
                ForEach(["try_1", "try_2", "try_3"], id: \.self) { sentence(words($0)) }
            }
            .padding(.horizontal, -8)
        }
        .font(.system(size: 13))
        .padding(16)
        .frame(width: 376)
    }

    private func words(_ key: String) -> String { TextTable.text(.message, "command_intro_\(key)") }

    private func said(_ key: String) -> some View {
        Text(words(key))
            .padding(.horizontal, 11).padding(.vertical, 6)
            .background(Theme.accent.opacity(0.14), in: .rect(cornerRadius: 13))
            .frame(maxWidth: .infinity, alignment: .trailing)
    }

    private func answered(_ key: String, by line: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 5) {
                Image(systemName: "terminal")
                Text(line).font(.system(size: 11.5, design: .monospaced))
            }
            .font(.system(size: 11)).foregroundStyle(Theme.t3)
            Text(words(key)).fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }

    /// The notice the app gives of what an agent did.
    private var change: some View {
        HStack(spacing: 8) {
            Image(systemName: "pencil.circle.fill").foregroundStyle(Theme.t3)
            Text("\(TextTable.text(.word, "agent.claude-code")) \(words("change"))").lineLimit(1)
            Spacer(minLength: 4)
            Text(L("撤销")).foregroundStyle(Theme.accentText)
        }
        .font(.system(size: 12))
        .padding(.horizontal, 11).frame(height: 32)
        .background(Theme.fill, in: .rect(cornerRadius: 9))
        .accessibilityElement(children: .combine)
    }

    private func sentence(_ text: String) -> some View {
        Button {
            copy([text])
            copied = text
        } label: {
            HStack {
                Text(text)
                Spacer(minLength: 8)
                Image(systemName: copied == text ? "checkmark" : "doc.on.doc")
                    .font(.system(size: 11)).foregroundStyle(copied == text ? Theme.accentText : Theme.t3)
            }
            .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(OverviewButtonStyle(horizontalInset: 0))
        .help(L("拷贝"))
    }
}
