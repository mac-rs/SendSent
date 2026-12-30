import SwiftUI
import AVFoundation

struct AddDeviceView: View {
    @EnvironmentObject var core: Core
    @Environment(\.dismiss) private var dismiss
    @State private var addr = ""
    @State private var showScan = false
    @State private var scanned: String?
    @State private var message: String?

    private func submit(_ input: String) {
        do {
            try ffiAddPeer(input)
            dismiss()
            core.flash("已添加设备")
        } catch {
            message = error.localizedDescription
        }
    }

    var body: some View {
        Form {
            Section {
                TextField("192.168.1.5:52225", text: $addr)
                    .keyboardType(.URL)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                    .onChange(of: addr) { message = nil }
                    .onSubmit { submit(addr) }
                if let message { Text(message).font(.footnote).foregroundStyle(.red) }
                Button("添加") { submit(addr) }
                    .disabled(addr.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } header: {
                Text("IP 地址")
            } footer: {
                Text("可省略端口，默认使用 52225。")
            }
            Section {
                Button {
                    Task {
                        if await AVCaptureDevice.requestAccess(for: .video) {
                            showScan = true
                            message = nil
                        } else {
                            message = "相机权限未开启，可在系统设置中允许访问，或输入 IP 地址。"
                        }
                    }
                } label: {
                    Label("扫码添加", systemImage: "qrcode.viewfinder")
                }
            }
        }
        .navigationTitle("添加设备")
        .toolbar { ToolbarItem(placement: .cancellationAction) { Button("关闭") { dismiss() } } }
        .sheet(isPresented: $showScan, onDismiss: {
            if let scanned {
                self.scanned = nil
                submit(scanned)
            }
        }) {
            NavigationStack {
                ScanView { payload in
                    scanned = payload
                    showScan = false
                }
                .navigationTitle("扫描二维码")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("取消") { showScan = false } } }
            }
        }
    }
}
