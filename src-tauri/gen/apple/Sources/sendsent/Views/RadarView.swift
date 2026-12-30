import SwiftUI
import PhotosUI
import UniformTypeIdentifiers

/// AirDrop 式雷达:我居中,附近设备环绕;点选后在底部发送并设置加密/校验。
struct RadarView: View {
    let openTransfers: () -> Void
    @State private var preparing = false
    @EnvironmentObject var core: Core
    @Environment(\.colorScheme) private var scheme
    @State private var selected: Peer?
    @State private var showImporter = false
    @State private var showPhotoPicker = false
    @State private var photoItems: [PhotosPickerItem] = []
    @State private var showAdd = false
    @State private var secure = false
    @State private var verify = false
    @State private var pulse = false
    @State private var spin = false

    private var isDark: Bool { scheme == .dark }
    private var peers: [Peer] { core.visiblePeers }
    private var active: TransferProgress? {
        core.progress.values.sorted { $0.session_id < $1.session_id }.first
    }
    private var initial: String { String((core.identity?.name ?? "我").prefix(1)).uppercased() }
    private var subtitle: String {
        peers.isEmpty ? "正在同一局域网里寻找…" : "同一局域网 · 找到 \(peers.count) 台设备"
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            radar
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(AmbientBackground())
        .toolbar(.hidden, for: .navigationBar)
        .safeAreaInset(edge: .bottom, spacing: 0) { actionBar }
        .fileImporter(
            isPresented: $showImporter,
            allowedContentTypes: [.data, .image, .movie, .audio, .pdf, .text, .archive],
            allowsMultipleSelection: true
        ) { result in
            if case let .failure(error) = result {
                if (error as NSError).code != NSUserCancelledError { core.flash("无法读取所选文件") }
            } else if case let .success(urls) = result, !urls.isEmpty, let p = selected {
                core.send(peer: p, files: urls, secure: secure, verify: verify)
            }
        }
        .sheet(isPresented: $showAdd) { NavigationStack { AddDeviceView() } }
        .photosPicker(
            isPresented: $showPhotoPicker,
            selection: $photoItems,
            maxSelectionCount: 30,
            matching: .any(of: [.images, .videos])
        )
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            Task { await sendPhotos(items) }
        }
        .onAppear { pulse = true; spin = true }
        .onChange(of: peers) { _, new in
            if let s = selected {
                selected = new.first { $0.id == s.id }
                if selected == nil { core.flash("所选设备已离线") }
            }
        }
    }

    // MARK: 顶部

    private var header: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 6) {
                Text("附近").font(Type.display())
                Text(subtitle).font(Type.footnote()).foregroundStyle(.secondary)
            }
            Spacer()
            Button { showAdd = true } label: {
                Image(systemName: "plus")
                    .font(.system(size: 17, weight: .medium))
                    .foregroundStyle(.primary)
                    .frame(width: 40, height: 40)
                    .background(Circle().fill(Color.ssField))
                    .overlay(Circle().strokeBorder(Color.ssCardBorder, lineWidth: 0.5))
            }
            .accessibilityLabel("添加设备")
        }
        .padding(.horizontal, DS.Spacing.lg)
        .padding(.top, DS.Spacing.sm)
    }

    // MARK: 雷达

    private var radar: some View {
        GeometryReader { geo in
            let w = geo.size.width
            let h = geo.size.height
            let center = CGPoint(x: w / 2, y: h * 0.5)
            let radius = min(w, h) * 0.33

            if !peers.isEmpty && (peers.count > 4 || min(w, h) < 350) {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(peers) { peer in
                            Button {
                                selected = selected?.id == peer.id ? nil : peer
                            } label: {
                                HStack {
                                    PlatformAvatar(peer: peer, size: 42)
                                    Text(peer.name).lineLimit(2)
                                    Spacer()
                                    if selected?.id == peer.id {
                                        Image(systemName: "checkmark.circle.fill").foregroundStyle(.indigo)
                                    }
                                }
                                .padding(12)
                                .ssCard()
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(DS.Spacing.md)
                }
            } else {
                ZStack {
                    Color.clear
                        .contentShape(Rectangle())
                        .onTapGesture { withAnimation(DS.Anim.quick) { selected = nil } }

                    Circle()
                        .fill(RadialGradient(colors: [Color.indigo.opacity(isDark ? 0.28 : 0.13), .clear],
                                             center: .center, startRadius: 0, endRadius: radius * 1.5))
                        .frame(width: radius * 3, height: radius * 3)
                        .position(center)
                        .allowsHitTesting(false)

                    ring(radius * 1.34, dashed: false, center)
                    ring(radius * 1.02, dashed: true, center)
                    ring(radius * 0.70, dashed: false, center)

                    Circle()
                        .fill(AngularGradient(
                            gradient: Gradient(colors: [Color.indigo.opacity(isDark ? 0.14 : 0.10), .clear]),
                            center: .center, startAngle: .degrees(0), endAngle: .degrees(90)))
                        .frame(width: radius * 1.34 * 2, height: radius * 1.34 * 2)
                        .rotationEffect(.degrees(spin ? 360 : 0))
                        .animation(.linear(duration: 6).repeatForever(autoreverses: false), value: spin)
                        .position(center)
                        .allowsHitTesting(false)

                    pulseRings(center, radius * 0.70)

                    meNode.position(center)

                    ForEach(Array(peers.enumerated()), id: \.element.id) { idx, peer in
                        let a = angle(index: idx, count: peers.count)
                        peerNode(peer)
                            .position(x: center.x + CGFloat(cos(a)) * radius,
                                      y: center.y + CGFloat(sin(a)) * radius)
                    }
                }
            }
        }
    }

    private func ring(_ r: CGFloat, dashed: Bool, _ c: CGPoint) -> some View {
        Circle()
            .strokeBorder(Color.primary.opacity(isDark ? 0.09 : 0.12),
                          style: StrokeStyle(lineWidth: 1, dash: dashed ? [4, 6] : []))
            .frame(width: r * 2, height: r * 2)
            .position(c)
    }

    private func pulseRings(_ c: CGPoint, _ base: CGFloat) -> some View {
        ForEach(0..<3, id: \.self) { i in
            Circle()
                .stroke(Color.indigo.opacity(isDark ? 0.22 : 0.18), lineWidth: 1.5)
                .frame(width: base * 2, height: base * 2)
                .scaleEffect(pulse ? 2.0 : 0.62)
                .opacity(pulse ? 0 : 0.75)
                .animation(.easeOut(duration: 3.4).repeatForever(autoreverses: false).delay(Double(i) * 1.05),
                           value: pulse)
                .position(c)
        }
        .allowsHitTesting(false)
    }

    private var meNode: some View {
        VStack(spacing: 8) {
            ZStack {
                Circle().fill(Color.indigo.opacity(isDark ? 0.35 : 0.22)).frame(width: 78, height: 78).blur(radius: 20)
                Circle()
                    .fill(LinearGradient(colors: [Color(red: 0.65, green: 0.71, blue: 0.99), .indigo],
                                         startPoint: .topLeading, endPoint: .bottomTrailing))
                    .frame(width: 80, height: 80)
                    .overlay(Text(initial).font(.system(size: 30, weight: .semibold)).foregroundStyle(.white))
            }
            Text("我 · \(platformLabel(core.identity?.platform ?? "ios"))")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 10).padding(.vertical, 3)
                .background(Capsule().fill(Color.ssField))
        }
    }

    private func peerNode(_ peer: Peer) -> some View {
        let isSel = selected?.device_id == peer.device_id
        return Button {
            withAnimation(DS.Anim.bouncy) { selected = isSel ? nil : peer }
        } label: {
            VStack(spacing: 8) {
                ZStack {
                    Circle().fill(Color.indigo.opacity(isSel ? 0.16 : 0)).frame(width: 84, height: 84)
                    PlatformAvatar(peer: peer, size: isSel ? 66 : 58)
                        .shadow(color: isSel ? Color.indigo.opacity(0.35) : .black.opacity(isDark ? 0.12 : 0.10),
                                radius: isSel ? 14 : 5, y: 3)
                }
                .frame(height: 84)
                Text(peer.name)
                    .font(.system(size: 12, weight: isSel ? .semibold : .regular))
                    .foregroundStyle(isSel ? .primary : .secondary)
                    .lineLimit(1)
                    .frame(maxWidth: 100)
            }
        }
        .buttonStyle(.plain)
    }

    private func angle(index: Int, count: Int) -> Double {
        return -.pi / 2 + (2 * .pi) * Double(index) / Double(count)
    }

    // MARK: 底部操作

    private var actionBar: some View {
        VStack(spacing: DS.Spacing.sm) {
            if preparing {
                HStack { ProgressView(); Text("正在准备文件…").font(Type.callout()) }
            } else if let p = active {
                Button(action: openTransfers) { progressRow(p) }.buttonStyle(.plain)
            }

            if let p = selected {
                HStack(spacing: DS.Spacing.md) {
                    PlatformAvatar(peer: p, size: 46)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(p.name).font(Type.titleSmall()).lineLimit(1)
                        Text("\(platformLabel(p.platform)) · 已选择")
                            .font(Type.caption()).foregroundStyle(.secondary)
                    }
                    Spacer(minLength: DS.Spacing.xs)
                    Menu {
                        Button { showImporter = true } label: {
                            Label("从「文件」选择", systemImage: "folder")
                        }
                        Button { showPhotoPicker = true } label: {
                            Label("从相册选择", systemImage: "photo.on.rectangle")
                        }
                    } label: {
                        Label("发送文件", systemImage: "paperplane.fill")
                            .font(Type.calloutEm())
                            .foregroundStyle(.white)
                            .padding(.horizontal, DS.Spacing.md)
                            .frame(height: 40)
                            .background(Capsule().fill(Color.indigo))
                    }
                    .buttonStyle(.plain)
                    .disabled(preparing)
                }

                Divider().overlay(Color.ssHairline)

                HStack(spacing: DS.Spacing.sm) {
                    toggleChip("加密传输", "lock.fill", $secure)
                    toggleChip("SHA-256", "checkmark.shield.fill", $verify)
                }
            } else if peers.isEmpty {
                Button { showAdd = true } label: {
                    Label("扫码或输入 IP 添加设备", systemImage: "qrcode.viewfinder")
                        .frame(maxWidth: .infinity, minHeight: 32)
                }
                .buttonStyle(.bordered)
            } else {
                Text("点按设备选择，再次点按取消")
                    .font(Type.callout())
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, DS.Spacing.xs)
            }
        }
        .padding(.horizontal, DS.Spacing.md)
        .padding(.top, DS.Spacing.sm)
        .padding(.bottom, DS.Spacing.xs)
        .background(.bar)
        .overlay(alignment: .top) { Divider().overlay(Color.ssHairline) }
        .animation(DS.Anim.snappy, value: selected)
    }

    private func progressRow(_ p: TransferProgress) -> some View {
        HStack(spacing: DS.Spacing.sm) {
            if p.waiting { ProgressView() }
            Text("\(p.title) · \(p.peerName)").font(Type.calloutEm()).lineLimit(1)
            Spacer(minLength: 0)
            if !p.waiting {
                Text("\(Int(p.fraction * 100))%").font(Type.mono(12))
            }
            Image(systemName: "chevron.right").foregroundStyle(.secondary)
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
    }

    private func toggleChip(_ title: String, _ symbol: String, _ isOn: Binding<Bool>) -> some View {
        HStack(spacing: 6) {
            Image(systemName: symbol).font(.system(size: 12))
            Text(title).font(.system(size: 13, weight: .medium))
            Spacer(minLength: 4)
            MiniSwitch(isOn: isOn)
        }
        .foregroundStyle(isOn.wrappedValue ? Color.indigo : Color.secondary)
        .padding(.horizontal, 12)
        .frame(height: 44)
        .frame(maxWidth: .infinity)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(isOn.wrappedValue ? Color.indigo.opacity(0.14) : Color.ssCard))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous)
            .strokeBorder(isOn.wrappedValue ? Color.indigo.opacity(0.30) : Color.ssCardBorder, lineWidth: 0.5))
        .contentShape(Rectangle())
        .onTapGesture { withAnimation(DS.Anim.quick) { isOn.wrappedValue.toggle() } }
        .accessibilityRepresentation { Toggle(title, isOn: isOn) }
    }

    /// 相册选择 → 写入临时文件 → 发送(PhotosPicker 跨进程选择,不需要相册权限)。
    private func sendPhotos(_ items: [PhotosPickerItem]) async {
        guard let peer = selected else { photoItems = []; return }
        let secure = self.secure
        let verify = self.verify
        preparing = true
        defer { preparing = false; photoItems = [] }
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("sendsent-\(UUID())", isDirectory: true)
        let cleanup = { () -> Void in try? FileManager.default.removeItem(at: dir) }
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            var urls: [URL] = []
            for item in items {
                guard let data = try await item.loadTransferable(type: Data.self) else {
                    throw FFIError.message("所选照片或视频无法读取")
                }
                let ext = item.supportedContentTypes.first?.preferredFilenameExtension ?? "dat"
                let url = dir.appendingPathComponent("\(UUID().uuidString).\(ext)")
                try await Task.detached(priority: .userInitiated) { try data.write(to: url) }.value
                urls.append(url)
            }
            core.send(peer: peer, files: urls, secure: secure, verify: verify, cleanup: cleanup)
        } catch {
            cleanup()
            core.flash("文件准备失败，\(error.localizedDescription)")
        }
    }
}

// MARK: - 迷你开关

struct MiniSwitch: View {
    @Binding var isOn: Bool
    var body: some View {
        Capsule()
            .fill(isOn ? Color.indigo : Color.ssField)
            .frame(width: 38, height: 22)
            .overlay(alignment: isOn ? .trailing : .leading) {
                Circle().fill(.white)
                    .frame(width: 18, height: 18)
                    .padding(2)
                    .shadow(color: .black.opacity(0.3), radius: 1, y: 1)
            }
            .animation(DS.Anim.quick, value: isOn)
    }
}

// MARK: - 环境光背景

struct AmbientBackground: View {
    @Environment(\.colorScheme) private var scheme
    var body: some View {
        ZStack {
            Color.ssBg
            RadialGradient(colors: [Color.indigo.opacity(scheme == .dark ? 0.16 : 0.08), .clear],
                           center: .top, startRadius: 0, endRadius: 520)
        }
        .ignoresSafeArea()
    }
}
