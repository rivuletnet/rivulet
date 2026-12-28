import SwiftUI

#if os(macOS)
/// The system's color panel, telling one receiver of each color chosen in it.
@MainActor
final class SystemColorPicker: NSObject {
    static let shared = SystemColorPicker()
    private var chosen: (Color) -> Void = { _ in }

    /// Shows the panel at a color.
    func open(at color: Color, _ chosen: @escaping (Color) -> Void) {
        follow(at: color, chosen)
        NSColorPanel.shared.orderFront(nil)
    }

    /// Listens to the panel from a color on.
    func follow(at color: Color, _ chosen: @escaping (Color) -> Void) {
        let panel = NSColorPanel.shared
        // Setting the color tells the target: it is not a choice.
        panel.setTarget(nil)
        panel.showsAlpha = false
        panel.isContinuous = true
        panel.color = NSColor(color)
        self.chosen = chosen
        panel.setTarget(self)
        panel.setAction(#selector(choose))
    }

    func close() {
        guard NSColorPanel.sharedColorPanelExists else { return }
        NSColorPanel.shared.setTarget(nil)
        NSColorPanel.shared.close()
    }

    @objc func choose(_ panel: NSColorPanel) { chosen(Color(nsColor: panel.color)) }
}
#else
/// The system's color sheet, telling of each color chosen in it.
struct SystemColorPicker: UIViewControllerRepresentable {
    let color: Color
    let chosen: (Color) -> Void
    @Environment(\.dismiss) private var dismiss

    func makeUIViewController(context: Context) -> UIColorPickerViewController {
        let picker = UIColorPickerViewController()
        picker.supportsAlpha = false
        picker.selectedColor = UIColor(color)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIColorPickerViewController, context: Context) {
        context.coordinator.sheet = self
    }

    func makeCoordinator() -> Coordinator { Coordinator(sheet: self) }

    final class Coordinator: NSObject, UIColorPickerViewControllerDelegate {
        var sheet: SystemColorPicker

        init(sheet: SystemColorPicker) {
            self.sheet = sheet
        }

        func colorPickerViewController(_: UIColorPickerViewController, didSelect color: UIColor, continuously _: Bool) {
            sheet.chosen(Color(uiColor: color))
        }

        func colorPickerViewControllerDidFinish(_: UIColorPickerViewController) { sheet.dismiss() }
    }
}
#endif
