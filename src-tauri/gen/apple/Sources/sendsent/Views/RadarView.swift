import SwiftUI
import PhotosUI
import UniformTypeIdentifiers

struct RadarView: View {
    let openTransfers: () -> Void
    let openProfile: () -> Void
    let openSettings: () -> Void
    let foreground: Bool
    @EnvironmentObject private var core: Core
    @Environment(\.colorScheme) private var scheme
    @Environment(\.scenePhase) private var phase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @AppStorage("sendSecure") private var secure = false
    @AppStorage("sendVerify") private var verify = false
    @State private var page = 0
    @State private var selectedID: String?
    @State private var showAdd = false
    @State private var showImporter = false
    @State private var showPhotoPicker = false
    @State private var preparing = false
    @State private var photoItems: [PhotosPickerItem] = []
    @State private var documents: [URL] = []

    private var peers: [Peer] { core.visiblePeers }
    private var selected: Peer? { peers.first { $0.id == selectedID } }
    private var count: Int { documents.count + photoItems.count }
    private var dark: Bool { scheme == .dark }
    private var scanning: Bool {
        foreground && phase == .active && !reduceMotion && !showAdd && !showPhotoPicker
            && !showImporter && core.requests.isEmpty
    }

    var body: some View {
        GeometryReader { geo in
            let compact = geo.size.height < 495 || typeSize.isAccessibilitySize
            ZStack {
                scenery
                VStack(spacing: 6) {
                    header
                    radar(compact: compact)
                    dock
                        .frame(maxWidth: 520)
                        .padding(.horizontal, 15).padding(.bottom, 12)
                }
            }
        }
        .sheet(isPresented: $showAdd) { NavigationStack { AddDeviceView() } }
        .fileImporter(isPresented: $showImporter, allowedContentTypes: [.data], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls):
                if !urls.isEmpty { photoItems = []; documents = urls }
            case .failure(let error):
                if (error as NSError).code != NSUserCancelledError { core.flash("无法读取所选文件") }
            }
        }
        .photosPicker(isPresented: $showPhotoPicker, selection: $photoItems,
                      maxSelectionCount: 30, matching: .any(of: [.images, .videos]))
        .onChange(of: photoItems) { _, items in if !items.isEmpty { documents = [] } }
        .onChange(of: peers.map(\.id)) { _, ids in
            page = min(page, max(0, ids.count - 1) / 4)
            if let selectedID, !ids.contains(selectedID) {
                self.selectedID = nil
                core.flash("所选设备已离线，请重新选择")
            }
        }
        .sensoryFeedback(.selection, trigger: selectedID)
        .animation(reduceMotion ? nil : DS.Anim.snappy, value: selectedID)
        .animation(reduceMotion ? nil : DS.Anim.snappy, value: count)
        .animation(reduceMotion ? nil : DS.Anim.snappy, value: core.progress.count)
    }

    private var scenery: some View {
        ZStack {
            LinearGradient(colors: dark ? [Color(red: 0.06, green: 0.13, blue: 0.26),
                                           Color(red: 0.18, green: 0.32, blue: 0.49)] :
                            [Color(red: 0.7, green: 0.85, blue: 1), Color(red: 0.95, green: 0.98, blue: 1), .white],
                           startPoint: .top, endPoint: .bottom)
            Image("alpine").resizable().opacity(dark ? 0.46 : 1)
        }
        .ignoresSafeArea().accessibilityHidden(true)
    }

    private var header: some View {
        HStack(spacing: 9) {
            Image("brand").resizable().frame(width: 30, height: 30).clipShape(RoundedRectangle(cornerRadius: 8))
            Text("SendSent").font(.system(size: 24, weight: .bold)).minimumScaleFactor(0.75).lineLimit(1)
            Spacer()
            Button { showAdd = true } label: {
                Image(systemName: "viewfinder").font(.title2).frame(width: 44, height: 44)
                    .background(.thinMaterial, in: Circle())
            }.accessibilityLabel("扫码或输入地址")
            Button(action: openSettings) {
                Image("avatar_snow").resizable().frame(width: 37, height: 37).clipShape(Circle())
                    .overlay(Circle().strokeBorder(.white.opacity(0.8)))
                    .overlay(alignment: .bottomTrailing) { online }
                    .frame(width: 44, height: 44)
            }.accessibilityLabel("本机设置")
        }
        .buttonStyle(.plain).padding(.horizontal, 19).padding(.top, 8)
    }

    private var online: some View {
        Circle().fill(core.ready ? Color.green : .gray).frame(width: 10, height: 10)
            .overlay(Circle().stroke(.white, lineWidth: 1.5))
    }

    private func radar(compact: Bool) -> some View {
        GeometryReader { geo in
            let pages = max(1, (peers.count + 3) / 4)
            let current = min(page, pages - 1)
            let visible = Array(peers.dropFirst(current * 4).prefix(4))
            let w = geo.size.width
            let h = geo.size.height
            let center = CGPoint(x: w / 2, y: h * 0.62)
            let radius = min(w * 0.95, h * 0.69)
            ZStack {
                RadarBackdrop(radius: radius, scanning: scanning)
                    .position(center).allowsHitTesting(false)
                if compact || h < 380 {
                    ScrollView {
                        LazyVStack(spacing: 8) {
                            if peers.isEmpty { Text("正在搜索附近设备…").padding() }
                            ForEach(peers) { peer in
                                Button { choose(peer) } label: {
                                    HStack {
                                        gadget(peer.platform, size: 40)
                                        Text(peer.name).lineLimit(2)
                                        Spacer()
                                        if let p = task(peer) { Text(p.title).font(.caption) }
                                        if peer.id == selectedID { Image(systemName: "checkmark.circle.fill") }
                                    }
                                    .padding(10).background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18))
                                }
                            }
                            Button("我的设备与二维码", action: openProfile).buttonStyle(.bordered)
                        }.padding(16)
                    }.buttonStyle(.plain)
                } else {
                    HStack {
                        if pages > 1 {
                            Button("上一组", systemImage: "chevron.left") { page = current - 1 }
                                .labelStyle(.iconOnly).disabled(current == 0).frame(width: 44, height: 44)
                            Text("附近设备 \(current + 1) / \(pages)")
                            Button("下一组", systemImage: "chevron.right") { page = current + 1 }
                                .labelStyle(.iconOnly).disabled(current + 1 >= pages).frame(width: 44, height: 44)
                        } else {
                            Text(peers.isEmpty ? "正在搜索同一局域网的设备…" :
                                count > 0 ? "轻点接收设备" : "轻点附近设备发送")
                        }
                    }.font(.subheadline).foregroundStyle(.secondary)
                        .position(x: w / 2, y: 17)
                    if peers.isEmpty {
                        Button("找不到设备？") { showAdd = true }
                            .font(.callout).buttonStyle(.bordered).buttonBorderShape(.capsule)
                            .position(x: w / 2, y: h * 0.29)
                    }
                    ForEach(Array(visible.enumerated()), id: \.element.id) { index, peer in
                        let point = point(index, total: visible.count, width: w, height: h)
                        let p = task(peer)
                        if let p, p.state == "transferring", scanning {
                            TransferPulse(start: p.receiving ? point : center, end: p.receiving ? center : point)
                        }
                        peerButton(peer, progress: p, width: min(w * 0.32, 146))
                            .position(point)
                            .transition(reduceMotion ? .opacity : .scale.combined(with: .opacity))
                    }
                    Button(action: openProfile) {
                        gadget("ios", size: 53)
                            .frame(width: 66, height: 66)
                            .background(.thickMaterial, in: Circle())
                            .background(Circle().fill(.white.opacity(0.3)).padding(-7))
                            .overlay(alignment: .top) {
                                HStack(spacing: 6) {
                                    online
                                    Text(core.identity?.name ?? "iPhone").font(.subheadline.weight(.semibold))
                                        .lineLimit(1)
                                }
                                .padding(.vertical, 5).padding(.horizontal, 12)
                                .background(.regularMaterial, in: Capsule())
                                .frame(width: min(w * 0.72, 280)).offset(y: 80)
                            }
                    }.buttonStyle(.plain).position(center).accessibilityLabel("本机与二维码")
                }
            }.animation(reduceMotion ? nil : DS.Anim.smooth, value: visible.map(\.id))
        }
    }

    private func point(_ index: Int, total: Int, width: CGFloat, height: CGFloat) -> CGPoint {
        let positions: [[CGPoint]] = [
            [], [.init(x: 0.5, y: 0.25)],
            [.init(x: 0.25, y: 0.31), .init(x: 0.75, y: 0.31)],
            [.init(x: 0.5, y: 0.19), .init(x: 0.19, y: 0.43), .init(x: 0.81, y: 0.43)],
            [.init(x: 0.27, y: 0.19), .init(x: 0.73, y: 0.19),
             .init(x: 0.17, y: 0.45), .init(x: 0.83, y: 0.45)]
        ]
        let p = positions[total][index]
        return CGPoint(x: width / 2 + (p.x - 0.5) * min(width, 700), y: height * p.y)
    }

    private func task(_ peer: Peer) -> TransferProgress? {
        core.progress.values.first { $0.peerID == peer.id }
    }

    private func choose(_ peer: Peer) {
        if preparing { return }
        if task(peer) != nil { openTransfers(); return }
        selectedID = peer.id == selectedID ? nil : peer.id
    }

    @ViewBuilder private func gadget(_ platform: String, size: CGFloat) -> some View {
        if ["ios", "macos", "android", "windows", "linux"].contains(platform) {
            Image("peer_" + platform).resizable().scaledToFit().frame(width: size, height: size)
                .shadow(color: .black.opacity(0.16), radius: 3, y: 3)
        } else { Image(systemName: "display").font(.title) }
    }

    private func peerButton(_ peer: Peer, progress: TransferProgress?, width: CGFloat) -> some View {
        let chosen = selectedID == peer.id
        return Button { choose(peer) } label: {
            gadget(peer.platform, size: 57)
                .frame(width: 74, height: 74)
                .background(.thinMaterial, in: Circle())
                .overlay(Circle().strokeBorder(chosen ? .blue : .white.opacity(0.54), lineWidth: chosen ? 2 : 1))
                .shadow(color: .black.opacity(0.09), radius: 12, y: 6)
                .overlay {
                    if let p = progress, p.waiting {
                        ProgressView().padding(6).background(.regularMaterial, in: Circle()).offset(x: 24, y: 24)
                    } else if let p = progress {
                        Circle().trim(from: 0, to: p.fraction)
                            .stroke(.blue, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                            .rotationEffect(.degrees(-90))
                    }
                }
                .overlay(alignment: .bottomTrailing) {
                    if chosen { Image(systemName: "checkmark.circle.fill").font(.title2).foregroundStyle(.white, .blue) }
                }
                .scaleEffect(chosen && !reduceMotion ? 1.06 : 1)
                .overlay(alignment: .top) {
                    VStack(spacing: 1) {
                        Text(peer.name).font(.footnote.weight(.semibold)).lineLimit(1)
                        if let p = progress {
                            Text(p.state == "transferring" ? "\(Int(p.fraction * 100))%" : p.title)
                                .font(.caption2.bold()).foregroundStyle(.blue)
                        }
                    }.frame(width: width).offset(y: 81)
                }
                .frame(width: width, height: 112)
                .contentShape(Rectangle())
        }.buttonStyle(.plain)
    }

    @ViewBuilder private var dock: some View {
        if preparing {
            HStack { ProgressView(); Text("正在准备文件…") }.padding().background(.regularMaterial, in: Capsule())
        } else if count > 0 {
            HStack(spacing: 8) {
                Button("取消", systemImage: "xmark.circle.fill") { documents = []; photoItems = []; selectedID = nil }
                    .labelStyle(.iconOnly).font(.title2).frame(width: 40, height: 44)
                VStack(alignment: .leading) {
                    Text(selected?.name ?? "选择接收设备").font(.headline).lineLimit(1)
                    Text(count == 1 ? documents.first?.lastPathComponent ?? "1 项媒体" : "已选 \(count) 项")
                        .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer()
                Button("发送", action: send).buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
                    .disabled(selected == nil)
            }.padding(10).background(.regularMaterial, in: RoundedRectangle(cornerRadius: 26))
        } else if let p = core.progress.values.first, selected == nil {
            Button(action: openTransfers) {
                HStack {
                    if p.waiting { ProgressView() } else { ProgressView(value: p.fraction).frame(width: 66) }
                    Text(core.progress.count > 1 ? "\(core.progress.count) 项传输" : "\(p.title) · \(p.peerName)")
                        .lineLimit(1)
                    Spacer()
                    Image(systemName: "chevron.right")
                }.font(.callout.weight(.medium)).padding().background(.regularMaterial, in: Capsule())
            }.buttonStyle(.plain)
        } else {
            HStack(spacing: 4) {
                if selected == nil {
                    Button(action: openTransfers) { Label("传输记录", systemImage: "clock.arrow.circlepath") }
                        .buttonStyle(.plain).padding(.horizontal, 12).frame(minHeight: 46)
                    Menu {
                        Button("照片和视频", systemImage: "photo.on.rectangle") { showPhotoPicker = true }
                        Button("浏览文件", systemImage: "folder") { showImporter = true }
                    } label: { Label("选择文件", systemImage: "plus").frame(minHeight: 30) }
                        .buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
                } else {
                    Button("取消", systemImage: "xmark") { selectedID = nil }
                        .labelStyle(.iconOnly).frame(width: 40, height: 44)
                    Button("照片", systemImage: "photo") { showPhotoPicker = true }.frame(minHeight: 44)
                    Button("文件", systemImage: "folder") { showImporter = true }
                        .buttonStyle(.borderedProminent).buttonBorderShape(.capsule).padding(.leading, 12)
                }
            }.font(.callout.weight(.semibold)).padding(6).background(.regularMaterial, in: Capsule())
                .shadow(color: .black.opacity(0.16), radius: 12, y: 5)
        }
    }

    private func send() {
        guard let peer = selected else { return }
        if !documents.isEmpty {
            core.send(peer: peer, files: documents, secure: secure, verify: verify)
            documents = []
            selectedID = nil
        } else {
            preparing = true
            Task { await sendPhotos(photoItems) }
        }
    }
    private func sendPhotos(_ items: [PhotosPickerItem]) async {
        guard let peer = selected else { preparing = false; return }
        let secure = self.secure
        let verify = self.verify
        preparing = true
        defer { preparing = false; photoItems = []; selectedID = nil }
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
            guard selected?.id == peer.id else {
                cleanup()
                core.flash("设备已离线，未发送文件")
                return
            }
            core.send(peer: peer, files: urls, secure: secure, verify: verify, cleanup: cleanup)
        } catch {
            cleanup()
            core.flash("文件准备失败，\(error.localizedDescription)")
        }
    }
}


private struct TransferPulse: View {
    let start: CGPoint
    let end: CGPoint
    @State private var moving = false
    var body: some View {
        Circle().fill(.blue).frame(width: 7, height: 7)
            .background(Circle().fill(.blue.opacity(0.18)).padding(-5))
            .position(moving ? end : start).allowsHitTesting(false)
            .onAppear { withAnimation(.easeInOut(duration: 1.65).repeatForever(autoreverses: false)) { moving = true } }
    }
}

private struct RadarBackdrop: View {
    let radius: CGFloat
    let scanning: Bool
    @State private var spinning = false

    var body: some View {
        ZStack {
            ForEach(1...5, id: \.self) { index in
                Circle().stroke(.blue.opacity(0.21 - Double(index) * 0.022), lineWidth: 1)
                    .frame(width: radius * CGFloat(index) * 0.4)
            }
            if scanning {
                Circle().fill(AngularGradient(stops: [.init(color: .clear, location: 0.77),
                                                     .init(color: .blue.opacity(0.12), location: 1)], center: .center))
                    .rotationEffect(.degrees(spinning ? 360 : 0))
                    .onAppear {
                        spinning = false
                        withAnimation(.linear(duration: 11).repeatForever(autoreverses: false)) { spinning = true }
                    }
            }
        }.frame(width: radius * 2, height: radius * 2).accessibilityHidden(true)
    }
}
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
