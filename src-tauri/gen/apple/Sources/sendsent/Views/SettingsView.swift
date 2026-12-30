import SwiftUI
import UniformTypeIdentifiers

struct SettingsView: View {
    let close: () -> Void
    let profile: () -> Void
    @AppStorage("sendSecure") private var secure = false
    @AppStorage("sendVerify") private var verify = false
    @EnvironmentObject var core: Core
    @AppStorage("appTheme") private var themeRaw = AppTheme.system.rawValue
    @State private var name = ""
    @State private var conns = 16
    @State private var chunkKb = 1024
    @State private var splitMb = 8
    @State private var zerocopy = true
    @State private var choosingFolder = false
    @State private var loaded = false

    var body: some View {
        NavigationStack {
            List {
                Section("本机") {
                    HStack {
                        Text("显示名称")
                        Spacer()
                        TextField("名称", text: $name)
                            .multilineTextAlignment(.trailing)
                            .foregroundStyle(.secondary)
                            .onSubmit { core.rename(name) }
                    }
                    Button("我的二维码", systemImage: "qrcode", action: profile)
                    LabeledContent("端口", value: "\(core.port)")
                }

                Section("外观") {
                    Picker("主题", selection: $themeRaw) {
                        ForEach(AppTheme.allCases) { Text($0.label).tag($0.rawValue) }
                    }
                    .pickerStyle(.segmented)
                }

                Section {
                    Button { choosingFolder = true } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "folder.fill").foregroundStyle(.indigo)
                            VStack(alignment: .leading, spacing: 4) {
                                Text("文件保存位置").foregroundStyle(.primary)
                                Text(core.folderLabel).font(.footnote).foregroundStyle(.secondary)
                                    .lineLimit(2).truncationMode(.middle)
                            }
                            Spacer()
                            Text("更改").font(.callout)
                        }
                        .contentShape(Rectangle())
                    }
                    if core.chosenPath != nil {
                        Button("恢复默认保存位置") { try? core.chooseFolder(nil) }
                    }
                    Toggle("加密传输", isOn: $secure)
                    Toggle("SHA-256 校验", isOn: $verify)
                    Stepper(value: $conns, in: 1...32) {
                        numRow("并发连接数", "\(conns)")
                    }
                    Stepper(value: $chunkKb, in: 64...4096, step: 64) {
                        numRow("数据块", "\(chunkKb) KB")
                    }
                    Stepper(value: $splitMb, in: 1...1024) {
                        numRow("分片阈值", "\(splitMb) MB")
                    }
                    Toggle(isOn: $zerocopy) {
                        Text("零拷贝传输")
                    }
                } header: {
                    Text("传输")
                } footer: {
                    Text("更改保存位置只影响之后接收的文件，已有文件不会移动。并发连接越多，资源占用越高。零拷贝仅用于明文传输。")
                }

                Section("关于") {
                    LabeledContent("版本", value: "0.1.0")
                    LabeledContent("技术栈", value: "Rust + SwiftUI")
                }
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .background(AmbientBackground())
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle("设置")
            .toolbar { ToolbarItem(placement: .topBarLeading) { Button("完成", action: close) } }
            .navigationBarTitleDisplayMode(.large)
            .fileImporter(isPresented: $choosingFolder, allowedContentTypes: [.folder]) { result in
                do { try core.chooseFolder(result.get()) }
                catch where (error as NSError).code == NSUserCancelledError {}
                catch { core.flash("无法更改保存位置，" + error.localizedDescription) }
            }
            .onAppear(perform: load)
            .onChange(of: conns) { _, _ in save() }
            .onChange(of: chunkKb) { _, _ in save() }
            .onChange(of: splitMb) { _, _ in save() }
            .onChange(of: zerocopy) { _, _ in save() }
        }
    }

    private func numRow(_ title: String, _ value: String) -> some View {
        HStack {
            Text(title)
            Spacer()
            Text(value).foregroundStyle(.secondary).monospacedDigit()
        }
    }

    private func load() {
        name = core.identity?.name ?? ""
        if let c = try? ffiConfig() {
            conns = Int(c.conns); chunkKb = Int(c.chunk_size / 1024); splitMb = Int(c.split_threshold / 1_048_576)
            zerocopy = c.zerocopy ?? true
        }
        DispatchQueue.main.async { loaded = true }
    }

    private func save() {
        guard loaded else { return }
        core.setConfig(conns: UInt32(conns), chunkKb: UInt64(chunkKb), splitMb: UInt64(splitMb), zerocopy: zerocopy)
    }
}
