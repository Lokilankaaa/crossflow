import AppKit
import SwiftUI

/// Interactive multi-display layout canvas with edge snapping and live focus highlight.
struct SessionLayoutView: View {
    let layout: SharedLayout
    let focusScreenID: String?
    let routeEnabled: Bool
    let sourceName: String
    let localDeviceID: String?
    var localName: String = "这台 Mac"
    var deviceNames: [String: String] = [:]
    var screenNumbers: [String: Int] = [:]
    var layoutScaleMode: String = "physical_size"
    var editable: Bool = false
    var onCommitLayout: ((SharedLayout) -> Void)? = nil

    @ViewState private var draggingID: String?
    @ViewState private var dragX: Double = 0
    @ViewState private var dragY: Double = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("屏幕排列画布", systemImage: "rectangle.3.group").fontWeight(.medium)
                Spacer()
                Text(routeEnabled ? "共享中 · 可直接拖动调整" : "已暂停 · 可拖动调整")
                    .font(.system(size: Theme.captionSize))
                    .foregroundStyle(Theme.secondary)
            }
            GeometryReader { area in
                let screens = layout.screens
                let left = screens.map(\.x).min() ?? 0
                let top = screens.map(\.y).min() ?? 0
                let right = screens.map { $0.x + $0.width }.max() ?? 1
                let bottom = screens.map { $0.y + $0.height }.max() ?? 1
                let pad: Double = 28
                let scale = max(0.000001, min((area.size.width - pad * 2) / max(1, right - left),
                                              (area.size.height - pad * 2) / max(1, bottom - top)))
                let originX = (area.size.width - (right - left) * scale) / 2
                let originY = (area.size.height - (bottom - top) * scale) / 2

                ZStack(alignment: .topLeading) {
                    // Subtle dotted grid background matching Windows Quiet White canvas
                    Canvas { ctx, size in
                        let dotColor = Theme.border
                        var x: CGFloat = 20
                        while x < size.width {
                            var y: CGFloat = 20
                            while y < size.height {
                                ctx.fill(Path(ellipseIn: CGRect(x: x, y: y, width: 2, height: 2)), with: .color(dotColor))
                                y += 28
                            }
                            x += 28
                        }
                    }

                    let deviceOrder = screens.reduce(into: [String]()) { acc, s in
                        if !acc.contains(s.deviceID) { acc.append(s.deviceID) }
                    }
                    ForEach(screens) { screen in
                        let isDragging = draggingID == screen.id
                        let currentX = isDragging ? dragX : screen.x
                        let currentY = isDragging ? dragY : screen.y
                        let focused = routeEnabled && focusScreenID == screen.id
                        let local = screen.deviceID == localDeviceID
                        let ordinal = screens.prefix(while: { $0.id != screen.id })
                            .filter { $0.deviceID == screen.deviceID }.count + 1
                        let devIdx = deviceOrder.firstIndex(of: screen.deviceID) ?? 0
                        let accentColor: Color = {
                            if local { return Theme.accent }
                            switch devIdx % 6 {
                            case 0: return Theme.accent
                            case 1: return Color(red: 13/255, green: 148/255, blue: 136/255)
                            case 2: return Color(red: 124/255, green: 58/255, blue: 237/255)
                            case 3: return Color(red: 217/255, green: 119/255, blue: 6/255)
                            case 4: return Color(red: 219/255, green: 39/255, blue: 119/255)
                            default: return Color(red: 8/255, green: 145/255, blue: 178/255)
                            }
                        }()
                        let displayName: String = {
                            if local { return localName }
                            if let exact = deviceNames[screen.deviceID] { return exact }
                            if let pref = deviceNames.first(where: { screen.deviceID.hasPrefix($0.key) || $0.key.hasPrefix(screen.deviceID) })?.value {
                                return pref
                            }
                            return sourceName
                        }()
                        let deviceScreenCount = screens.filter { $0.deviceID == screen.deviceID }.count
                        let globalNum = screenNumbers[screen.id] ?? 0
                        let tileTitle = deviceScreenCount > 1 ? "\(displayName) · 屏 \(ordinal)" : displayName
                        let tileW = max(24, screen.width * scale)
                        let tileH = max(24, screen.height * scale)
                        let smallTile = tileH <= 96 || tileW <= 140
                        let badgeH: CGFloat = smallTile ? 20 : 24
                        let topInset: CGFloat = (globalNum > 0 && tileH < 128) ? badgeH + 6 : 6

                        RoundedRectangle(cornerRadius: 9)
                            .fill(accentColor.opacity(focused ? 0.18 : isDragging ? 0.14 : 0.08))
                            .overlay(
                                RoundedRectangle(cornerRadius: 9)
                                    .stroke(accentColor, lineWidth: focused ? 3 : isDragging ? 2 : 1.2)
                            )
                            .overlay(alignment: .topLeading) {
                                if globalNum > 0 {
                                    Text("#\(globalNum)")
                                        .font(.system(size: smallTile ? 11 : 12.5, weight: .bold))
                                        .foregroundStyle(.white)
                                        .padding(.horizontal, smallTile ? 6 : 8)
                                        .frame(minWidth: badgeH, minHeight: badgeH)
                                        .background(accentColor, in: Capsule())
                                        .overlay(Capsule().stroke(Color.white, lineWidth: 1.5))
                                        .padding(smallTile ? 5 : 7)
                                }
                            }
                            .overlay {
                                ViewThatFits {
                                    VStack(spacing: 4) {
                                        Image(systemName: local ? "laptopcomputer" : "display")
                                            .foregroundStyle(accentColor)
                                        Text(tileTitle)
                                            .font(.system(size: 13, weight: .semibold))
                                            .lineLimit(1)
                                        Text(screenMetricText(screen))
                                            .font(.caption2)
                                            .foregroundStyle(Theme.secondary)
                                        if focused {
                                            Text("键鼠焦点")
                                                .font(.caption2.weight(.semibold))
                                                .foregroundStyle(accentColor)
                                        }
                                    }
                                    .padding(.top, topInset)
                                    .padding(.horizontal, 6)
                                    .padding(.bottom, 6)
                                    VStack(spacing: 2) {
                                        Text(tileTitle)
                                            .font(.system(size: 11.5, weight: .semibold))
                                            .lineLimit(1)
                                        Text(screenMetricText(screen))
                                            .font(.system(size: 10))
                                            .foregroundStyle(Theme.secondary)
                                    }
                                    .padding(.top, topInset)
                                    .padding(.horizontal, 4)
                                    .padding(.bottom, 4)
                                    Text(globalNum > 0 ? "#\(globalNum)" : "屏 \(ordinal)")
                                        .font(.caption2.weight(.semibold))
                                }
                            }
                            .frame(width: tileW, height: tileH)
                            .offset(x: originX + (currentX - left) * scale,
                                    y: originY + (currentY - top) * scale)
                            .zIndex(isDragging ? 10 : focused ? 5 : 1)
                            .gesture(
                                DragGesture(minimumDistance: 2, coordinateSpace: .named("layoutCanvas"))
                                    .onChanged { value in
                                        guard editable else { return }
                                        let rawX = screen.x + Double(value.translation.width) / scale
                                        let rawY = screen.y + Double(value.translation.height) / scale
                                        let (sx, sy) = snapPosition(for: screen, x: rawX, y: rawY, scale: scale)
                                        draggingID = screen.id
                                        dragX = sx.rounded()
                                        dragY = sy.rounded()
                                    }
                                    .onEnded { value in
                                        guard editable else { return }
                                        let rawX = screen.x + Double(value.translation.width) / scale
                                        let rawY = screen.y + Double(value.translation.height) / scale
                                        let (sx, sy) = snapPosition(for: screen, x: rawX, y: rawY, scale: scale)
                                        draggingID = nil
                                        let proposed = SharedScreen(
                                            id: screen.id,
                                            deviceID: screen.deviceID,
                                            nativeID: screen.nativeID,
                                            x: sx.rounded(),
                                            y: sy.rounded(),
                                            width: screen.width,
                                            height: screen.height
                                        )
                                        let resolved = resolveNonOverlappingDrop(proposed)
                                        guard resolved.x != screen.x || resolved.y != screen.y else { return }
                                        let updatedScreens = screens.map { item -> SharedScreen in
                                            item.id == screen.id ? resolved : item
                                        }
                                        let updated = SharedLayout(
                                            sourceDeviceID: layout.sourceDeviceID,
                                            receiverDeviceID: layout.receiverDeviceID,
                                            screens: updatedScreens
                                        )
                                        onCommitLayout?(updated)
                                    }
                            )
                            .accessibilityElement(children: .ignore)
                            .accessibilityLabel("\(displayName)，屏幕 \(ordinal)，\(focused ? "当前键鼠焦点" : "非焦点屏幕")")
                    }
                }
                .coordinateSpace(name: "layoutCanvas")
                .background(Theme.background, in: RoundedRectangle(cornerRadius: 8))
                .clipped()
            }
            .frame(minHeight: 220)

            Text(editable ? "拖动屏幕自由摆放或贴合边缘，松手后自动同步到全部设备（按住 Option 关闭磁吸）。" : "全部设备屏幕已同步。")
                .font(.system(size: Theme.captionSize))
                .foregroundStyle(Theme.secondary)
        }
        .padding(18)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Theme.border, lineWidth: 1))
        .accessibilityIdentifier("session-layout")
    }

    private func screenMetricText(_ screen: SharedScreen) -> String {
        if layoutScaleMode == "physical_size" {
            let inches = hypot(screen.width, screen.height) / 25.4
            return String(format: "%.1f\" · %.0f×%.0f mm", inches, screen.width, screen.height)
        }
        return "\(Int(screen.width)) × \(Int(screen.height))"
    }

    private func overlaps(_ a: SharedScreen, _ b: SharedScreen) -> Bool {
        a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
    }

    private func resolveNonOverlappingDrop(_ candidate: SharedScreen) -> SharedScreen {
        let others = layout.screens.filter { $0.id != candidate.id }
        if !others.contains(where: { overlaps(candidate, $0) }) { return candidate }
        var best: SharedScreen? = nil
        var bestDistSq = Double.infinity
        for o in others {
            let options = [
                SharedScreen(id: candidate.id, deviceID: candidate.deviceID, nativeID: candidate.nativeID, x: (o.x - candidate.width).rounded(), y: candidate.y, width: candidate.width, height: candidate.height),
                SharedScreen(id: candidate.id, deviceID: candidate.deviceID, nativeID: candidate.nativeID, x: (o.x + o.width).rounded(), y: candidate.y, width: candidate.width, height: candidate.height),
                SharedScreen(id: candidate.id, deviceID: candidate.deviceID, nativeID: candidate.nativeID, x: candidate.x, y: (o.y - candidate.height).rounded(), width: candidate.width, height: candidate.height),
                SharedScreen(id: candidate.id, deviceID: candidate.deviceID, nativeID: candidate.nativeID, x: candidate.x, y: (o.y + o.height).rounded(), width: candidate.width, height: candidate.height),
            ]
            for opt in options where !others.contains(where: { overlaps(opt, $0) }) {
                let dx = opt.x - candidate.x
                let dy = opt.y - candidate.y
                let d2 = dx * dx + dy * dy
                if d2 < bestDistSq {
                    bestDistSq = d2
                    best = opt
                }
            }
        }
        return best ?? candidate
    }

    private func snapPosition(for target: SharedScreen, x rawX: Double, y rawY: Double, scale: Double) -> (Double, Double) {
        if NSEvent.modifierFlags.contains(.option) {
            return (rawX, rawY)
        }
        let safeScale = max(scale, 0.0001)
        let contactSnap = 10.0 / safeScale
        let alignSnap = 6.0 / safeScale
        let nearBand = 14.0 / safeScale

        var bestX = rawX
        var bestXDist = Double.infinity
        var bestY = rawY
        var bestYDist = Double.infinity

        let others = layout.screens.filter { $0.id != target.id }
        for other in others {
            let yAdjacent = rawY < other.y + other.height + nearBand && rawY + target.height > other.y - nearBand
            let xAdjacent = rawX < other.x + other.width + nearBand && rawX + target.width > other.x - nearBand
            if yAdjacent {
                for edge in [other.x - target.width, other.x + other.width] {
                    let d = abs(rawX - edge)
                    if d < contactSnap && d < bestXDist { bestXDist = d; bestX = edge }
                }
            }
            if xAdjacent {
                for edge in [other.y - target.height, other.y + other.height] {
                    let d = abs(rawY - edge)
                    if d < contactSnap && d < bestYDist { bestYDist = d; bestY = edge }
                }
            }
        }

        for other in others {
            let touchingHoriz = abs(bestX + target.width - other.x) <= nearBand
                || abs(bestX - (other.x + other.width)) <= nearBand
            let touchingVert = abs(bestY + target.height - other.y) <= nearBand
                || abs(bestY - (other.y + other.height)) <= nearBand
            if touchingVert {
                for edge in [other.x, other.x + other.width - target.width] {
                    let d = abs(rawX - edge)
                    if d < alignSnap && d < bestXDist { bestXDist = d; bestX = edge }
                }
            }
            if touchingHoriz {
                for edge in [other.y, other.y + other.height - target.height] {
                    let d = abs(rawY - edge)
                    if d < alignSnap && d < bestYDist { bestYDist = d; bestY = edge }
                }
            }
        }

        return (bestX, bestY)
    }
}
