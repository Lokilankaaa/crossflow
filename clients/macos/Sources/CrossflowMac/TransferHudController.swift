import AppKit
import SwiftUI

/// Non-activating floating progress HUD anchored at the bottom-right corner of the
/// active screen. Visible even when the Crossflow main window is closed, and NEVER
/// steals keyboard focus from Finder, Desktop, or chat apps during in-place Cmd+V paste.
@MainActor
final class TransferHudController {
    private var panel: NSPanel?
    private var hideWorkItem: DispatchWorkItem?
    private var lastFinishedKey: String?
    private var isVisible = false
    private let state = TransferHudState()

    func update(
        _ xfer: TransferStatusInfo?,
        onCancel: @escaping @MainActor () -> Void,
        onOpenFolder: @escaping @MainActor (String) -> Void
    ) {
        state.onCancel = onCancel
        state.onOpenFolder = onOpenFolder

        guard let xfer else {
            state.transfer = nil
            lastFinishedKey = nil
            hide()
            return
        }

        let isActive = xfer.state == "active"
        let key = "\(xfer.direction)|\(xfer.state)|\(xfer.purpose ?? "")|\(xfer.name)|\(xfer.filesTotal)|\(xfer.bytesTotal)|\(xfer.error ?? "")"

        if !isActive && key == lastFinishedKey && !isVisible {
            return
        }

        state.transfer = xfer
        ensurePanel()

        if isActive {
            lastFinishedKey = nil
            hideWorkItem?.cancel()
            hideWorkItem = nil
            showNoActivate()
        } else {
            let isNewFinish = key != lastFinishedKey
            lastFinishedKey = key
            if isNewFinish {
                showNoActivate()
                hideWorkItem?.cancel()
                let delay: TimeInterval = xfer.state == "failed" ? 3.8 : 2.4
                let work = DispatchWorkItem { [weak self] in
                    self?.hide()
                }
                hideWorkItem = work
                DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
            }
        }
    }

    func hide() {
        hideWorkItem?.cancel()
        hideWorkItem = nil
        panel?.orderOut(nil)
        isVisible = false
    }

    private func ensurePanel() {
        if panel != nil { return }
        let p = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 336, height: 80),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        p.isFloatingPanel = true
        p.level = .floating
        p.hidesOnDeactivate = false
        p.backgroundColor = .clear
        p.isOpaque = false
        p.hasShadow = true
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        p.contentView = NSHostingView(rootView: TransferHudView(state: state))
        panel = p
    }

    private func showNoActivate() {
        guard let panel else { return }
        let screen = NSScreen.main ?? NSScreen.screens.first
        let visibleFrame = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let width: CGFloat = 336
        let height: CGFloat = 80
        let margin: CGFloat = 18
        let frame = NSRect(
            x: visibleFrame.maxX - width - margin,
            y: visibleFrame.minY + margin,
            width: width,
            height: height
        )
        panel.setFrame(frame, display: true)
        panel.orderFrontRegardless()
        isVisible = true
    }
}

@MainActor
@Observable
private final class TransferHudState {
    var transfer: TransferStatusInfo?
    var onCancel: (@MainActor () -> Void)?
    var onOpenFolder: (@MainActor (String) -> Void)?
}

private struct TransferHudView: View {
    let state: TransferHudState

    var body: some View {
        if let xfer = state.transfer {
            let isPaste = (xfer.purpose ?? "") == "paste"
            let pct = xfer.bytesTotal > 0
                ? min(1.0, Double(xfer.bytesDone) / Double(xfer.bytesTotal))
                : (xfer.state == "completed" ? 1.0 : 0.0)
            let accent: Color = {
                switch xfer.state {
                case "completed": return .green
                case "failed": return .red
                case "cancelled": return .secondary
                default: return .accentColor
                }
            }()

            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 5) {
                    Text(hudTitle(xfer, isPaste: isPaste))
                        .font(.system(size: 12.5, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)

                    ProgressView(value: pct)
                        .progressViewStyle(.linear)
                        .tint(accent)

                    Text(hudDetail(xfer, isPaste: isPaste, pct: pct))
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                if xfer.state == "active" {
                    Button("取消") {
                        state.onCancel?()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                } else if xfer.state == "completed", let dir = xfer.savedDir, !dir.isEmpty {
                    Button("打开") {
                        state.onOpenFolder?(dir)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .frame(width: 336, height: 80)
            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .stroke(Color.primary.opacity(0.12), lineWidth: 1)
            )
        }
    }

    private func hudTitle(_ xfer: TransferStatusInfo, isPaste: Bool) -> String {
        switch xfer.state {
        case "active":
            let prefix = xfer.direction == "sending" ? "正在发送：" : (isPaste ? "正在粘贴：" : "正在接收：")
            return prefix + xfer.name
        case "completed":
            if xfer.direction == "sending" { return "已发送：\(xfer.name)" }
            return isPaste ? "已粘贴：\(xfer.name)" : "已接收：\(xfer.name)"
        case "cancelled":
            return "已取消：\(xfer.name)"
        default:
            return "传输失败：\(xfer.name)"
        }
    }

    private func hudDetail(_ xfer: TransferStatusInfo, isPaste: Bool, pct: Double) -> String {
        let speed = (xfer.bytesPerSec ?? 0) > 0 ? " · \(formatHudBytes(xfer.bytesPerSec ?? 0))/s" : ""
        let files = xfer.filesTotal > 1 ? "（\(xfer.filesDone)/\(xfer.filesTotal)）" : ""
        switch xfer.state {
        case "active":
            return "\(formatHudBytes(xfer.bytesDone)) / \(formatHudBytes(xfer.bytesTotal)) · \(Int(pct * 100))%\(speed)\(files)"
        case "completed":
            if xfer.direction == "sending" {
                return "\(formatHudBytes(xfer.bytesTotal)) · 已发送完成"
            }
            if isPaste {
                return "\(formatHudBytes(xfer.bytesTotal)) · 已粘贴到当前位置"
            }
            return "已保存至 \(xfer.savedDir ?? "接收目录")"
        case "cancelled":
            return "已清理临时缓存"
        default:
            return xfer.error ?? "请检查网络后重试"
        }
    }

    private func formatHudBytes(_ bytes: UInt64) -> String {
        let b = Double(bytes)
        if bytes >= 1024 * 1024 * 1024 { return String(format: "%.2f GB", b / (1024 * 1024 * 1024)) }
        if bytes >= 1024 * 1024 { return String(format: "%.1f MB", b / (1024 * 1024)) }
        if bytes >= 1024 { return String(format: "%.1f KB", b / 1024) }
        return "\(bytes) B"
    }
}
