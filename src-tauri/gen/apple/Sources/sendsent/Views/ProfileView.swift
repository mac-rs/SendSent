import SwiftUI
import UIKit

/// 极简「我的」:大号设备名 + 二维码海报 + 细线信息区。
struct ProfileView: View {
    let close: () -> Void
    let settings: () -> Void
    @EnvironmentObject var core: Core
    @State private var qr: UIImage?
    @State private var enlarged = false
    @State private var unavailable = false

    private var name: String { core.identity?.name ?? "未命名" }
    private var platform: String { platformLabel(core.identity?.platform ?? "ios") }

    var body: some View {
        NavigationStack {
            profile.navigationTitle("我的设备")
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) { Button("完成", action: close) }
                    ToolbarItem(placement: .topBarTrailing) { Button("设置", systemImage: "gearshape", action: settings) }
                }
        }
    }

    private var profile: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(name).font(.title2.bold()).lineLimit(1).minimumScaleFactor(0.7)
                    HStack(spacing: 8) {
                        Text(platform)
                        Text("·").foregroundStyle(.tertiary)
                        Text("端口 \(core.port)")
                    }
                    .font(Type.footnote()).foregroundStyle(.secondary)
                }
                .padding(.top, DS.Spacing.sm)

                qrHero
                    .padding(.top, DS.Spacing.xl)

                VStack(alignment: .leading, spacing: 0) {
                    sectionTitle("本机地址")
                    ForEach(core.addresses) { a in
                        infoRow(a.ip + ":" + String(core.port), mono: true, trailing: a.interface)
                    }
                    if core.addresses.isEmpty {
                        infoRow("未发现可用的局域网地址", mono: false, trailing: "")
                    }

                    sectionTitle("关于").padding(.top, DS.Spacing.xl)
                    infoRow("设备 ID", trailing: String((core.identity?.device_id ?? "—").prefix(17)))
                    infoRow("版本", trailing: "0.1.0")
                }
                .padding(.top, DS.Spacing.xl)
            }
            .padding(.horizontal, DS.Spacing.lg)
            .padding(.bottom, DS.Spacing.xl)
        }
        .background(AmbientBackground())
        .scrollIndicators(.hidden)
        .task(id: [name] + core.addresses.map(\.ip)) { await loadQr() }
        .sheet(isPresented: $enlarged) {
            if let qr {
                NavigationStack {
                    Image(uiImage: qr).interpolation(.none).resizable().scaledToFit()
                        .padding(18).background(.white, in: RoundedRectangle(cornerRadius: 22))
                        .padding()
                        .navigationTitle(name)
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("完成") { enlarged = false }
                            }
                        }
                }
                .presentationDetents([.medium, .large])
                .presentationDragIndicator(.visible)
            }
        }
        .onChange(of: core.requests.first?.id) { _, id in
            if id != nil { enlarged = false }
        }
    }

    private var qrHero: some View {
        VStack(spacing: DS.Spacing.md) {
            ZStack {
                Circle()
                    .fill(RadialGradient(colors: [Color.indigo.opacity(0.32), .clear],
                                         center: .center, startRadius: 0, endRadius: 180))
                    .frame(maxWidth: 320, maxHeight: 320).aspectRatio(1, contentMode: .fit)
                Group {
                    if let qr {
                        Button { enlarged = true } label: {
                            Image(uiImage: qr).interpolation(.none).resizable().scaledToFit()
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("放大设备二维码")
                    } else if unavailable {
                        Text("二维码不可用").foregroundStyle(.black)
                    } else {
                        ProgressView()
                    }
                }
                .frame(width: 184, height: 184)
                .padding(16)
                .background(.white, in: RoundedRectangle(cornerRadius: 30, style: .continuous))
                .shadow(color: .black.opacity(0.45), radius: 30, y: 16)
            }
            .frame(maxWidth: .infinity)
            Text("点按放大，让对方用 SendSent 扫码连接")
                .font(Type.caption()).foregroundStyle(.secondary)
        }
    }

    private func sectionTitle(_ t: String) -> some View {
        Text(t)
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(.secondary)
            .padding(.bottom, 4)
    }

    private func infoRow(_ value: String, mono: Bool = false, trailing: String) -> some View {
        HStack {
            Text(value)
                .font(mono ? Type.mono(14) : Type.callout())
                .foregroundStyle(mono ? .primary : .secondary)
                .lineLimit(1).truncationMode(.middle)
                .textSelection(.enabled)
            Spacer(minLength: DS.Spacing.sm)
            if !trailing.isEmpty {
                Text(trailing).font(Type.caption()).foregroundStyle(.tertiary)
            }
        }
        .frame(height: 46)
        .overlay(alignment: .top) { Color.ssHairline.frame(height: 0.5) }
    }

    private func loadQr() async {
        unavailable = false
        let data = await Task.detached(priority: .userInitiated) {
            guard let b64 = try? ffiQr(size: 1024) else { return Data?.none }
            return Data(base64Encoded: b64)
        }.value
        guard !Task.isCancelled else { return }
        qr = data.flatMap { UIImage(data: $0) }
        unavailable = qr == nil
    }
}
