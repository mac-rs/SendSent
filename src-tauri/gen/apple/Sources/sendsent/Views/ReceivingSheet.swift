import SwiftUI

/// 接收请求:底部弹出的玻璃卡。
struct ReceivingSheet: View {
    let request: TransferRequest
    @EnvironmentObject var core: Core
    @State private var error: String?
    @State private var ready = false

    private func respond(_ accept: Bool) {
        do { try core.respond(id: request.id, accept: accept) }
        catch { self.error = error.localizedDescription }
    }

    var body: some View {
        VStack(spacing: DS.Spacing.md) {
            HStack(spacing: DS.Spacing.md) {
                PlatformAvatar(peer: request.sender, size: 56)
                VStack(alignment: .leading, spacing: 3) {
                    Text(request.sender.name).font(Type.title()).lineLimit(1)
                    Text(core.requests.count > 1 ? "想发送文件给你 · 还有 \(core.requests.count - 1) 个请求" : "想发送文件给你").font(Type.callout()).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                Image(systemName: "arrow.down.circle.fill")
                    .font(.system(size: 30))
                    .foregroundStyle(LinearGradient(colors: [.green, .mint], startPoint: .top, endPoint: .bottom))
            }

            VStack(spacing: DS.Spacing.sm) {
                HStack {
                    Label("\(request.manifest.files.count) 项", systemImage: "doc.on.doc")
                        .font(Type.calloutEm())
                    Spacer()
                    Text(prettySize(request.manifest.total_size)).font(Type.calloutEm())
                }
                Divider()
                ScrollView {
                    LazyVStack(spacing: 10) {
                        ForEach(request.manifest.files.indices, id: \.self) { index in
                            let file = request.manifest.files[index]
                            HStack {
                                Image(systemName: file.kind == "Dir" ? "folder" : fileSymbol(file.name))
                                    .font(Type.caption()).foregroundStyle(.tint)
                                Text(file.rel_path).font(.subheadline)
                                Spacer()
                                Text(file.kind == "Dir" ? "文件夹" : prettySize(file.size))
                                    .font(Type.mono(11)).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
                .frame(maxHeight: min(240, CGFloat(max(1, request.manifest.files.count)) * 40))
            }
            .padding(DS.Spacing.md)
            .ssCard(DS.Radius.md)

            if let error { Text(error).font(.caption).foregroundStyle(.red) }
            HStack(spacing: DS.Spacing.sm) {
                Button(role: .destructive, action: { respond(false) }) {
                    Label("拒绝", systemImage: "xmark")
                        .frame(maxWidth: .infinity, minHeight: DS.minTap)
                }
                .buttonStyle(.bordered)
                .buttonBorderShape(.roundedRectangle(radius: DS.Radius.md))
                .controlSize(.large)

                Button(action: { respond(true) }) {
                    Label("接受", systemImage: "checkmark")
                        .frame(maxWidth: .infinity, minHeight: DS.minTap)
                }
                .buttonStyle(.borderedProminent)
                .buttonBorderShape(.roundedRectangle(radius: DS.Radius.md))
                .controlSize(.large)
                .tint(.indigo)
            }
            .disabled(!ready || core.requests.first?.id != request.id)
        }
        .task(id: request.id) {
            // Avoid applying a double tap to the next request while cards are changing.
            do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
            ready = true
        }
        .padding(.horizontal, DS.Spacing.lg)
        .padding(.vertical, DS.Spacing.lg)
    }
}
