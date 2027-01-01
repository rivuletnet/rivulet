#if os(macOS)
import RivuletControl
import RivuletKit
import SwiftUI

/// Use ComponentEditor's controls with persistent labels, also inside TLS and REALITY.
package struct NodeConnectionFields: View {
    let model: NodesModel
    let spec: Catalog.TypeSpec
    @Binding var edit: ComponentEditing
    let compact: Bool

    package init(model: NodesModel, spec: Catalog.TypeSpec, edit: Binding<ComponentEditing>, compact: Bool) {
        self.model = model
        self.spec = spec
        _edit = edit
        self.compact = compact
    }

    package var body: some View {
        let height: CGFloat = compact ? 44 : 52
        let destinations = model.referable(except: edit.name)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Text(L("名称")).foregroundStyle(.secondary).frame(width: 106, alignment: .leading)
                TextField(L("节点名称"), text: Binding(
                    get: { edit.name }, set: { edit.value["name"] = .string($0) }))
                    .textFieldStyle(.plain).font(.system(size: 14, weight: .medium))
                    .accessibilityLabel(L("节点名称"))
            }
            .frame(minHeight: height)
            entries(spec.primary, destinations: destinations, height: height, basic: true)
            if !spec.more.isEmpty {
                Divider()
                DisclosureGroup(L("高级设置")) {
                    entries(spec.more, destinations: destinations, height: height, basic: false)
                }
            }
        }
        .disclosureGroupStyle(ConnectionDisclosure(height: height))
        .padding(.horizontal, 20).padding(.vertical, 2)
    }

    private func entries(_ fields: [Catalog.Field], destinations: [String], height: CGFloat, basic: Bool) -> some View {
        ForEach(fields) { field in
            Divider()
            ConnectionField(
                catalog: model.catalog, field: field,
                value: Binding(get: { edit.value[field.name] }, set: { edit.value[field.name] = $0 }),
                referable: destinations, height: height,
                hint: field.name == spec.server ? "example.com:443" : (basic && !field.required ? L("选填") : nil))
        }
    }
}

private struct ConnectionField: View {
    let catalog: Catalog
    let field: Catalog.Field
    @Binding var value: JSONValue?
    let referable: [String]
    let height: CGFloat
    var hint: String?

    var body: some View {
        if case .nested(let children) = catalog.input(field) {
            DisclosureGroup(field.title) {
                ForEach(children) { child in
                    Divider()
                    ConnectionField(catalog: catalog, field: child, value: $value.member(child.name),
                                    referable: referable, height: height)
                        .padding(.leading, 16)
                }
            }
        } else {
            HStack(spacing: 10) {
                Text(field.title).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true).frame(width: 106, alignment: .leading)
                SchemaFieldRow(catalog: catalog, field: field, value: $value, referable: referable, placeholder: hint)
                    .labelsHidden().textFieldStyle(.plain)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityLabel(field.title)
            }
            .frame(minHeight: height)
            .help(field.description.replacingOccurrences(of: "`", with: ""))
        }
    }
}

private struct ConnectionDisclosure: DisclosureGroupStyle {
    let height: CGFloat
    @Environment(\.accessibilityReduceMotion) private var reducedMotion

    func makeBody(configuration: Configuration) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reducedMotion ? nil : .smooth(duration: 0.19)) {
                    configuration.isExpanded.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 10, weight: .semibold)).foregroundStyle(.secondary)
                        .rotationEffect(.degrees(configuration.isExpanded ? 90 : 0))
                    configuration.label.fontWeight(.medium)
                    Spacer()
                }
                .frame(minHeight: height).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(configuration.isExpanded ? L("已展开") : L("已收起"))
            if configuration.isExpanded { configuration.content.transition(.opacity) }
        }
    }
}
#endif
