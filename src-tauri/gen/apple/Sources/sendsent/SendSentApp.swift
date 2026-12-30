import SwiftUI

@main
struct SendSentApp: App {
    @StateObject private var core = Core.shared
    @AppStorage("appTheme") private var themeRaw = AppTheme.dark.rawValue
    @Environment(\.scenePhase) private var scenePhase

    init() {
        if let t = ProcessInfo.processInfo.environment["SS_THEME"], AppTheme(rawValue: t) != nil {
            UserDefaults.standard.set(t, forKey: "appTheme")
        }
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(core)
                .preferredColorScheme(AppTheme(rawValue: themeRaw)?.colorScheme)
                // iOS 进后台会停掉 Bonjour 广播;回前台时重新注册,否则要重启才能被再次发现。
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active { core.reactivate() }
                }
        }
    }
}

func prettySize(_ b: UInt64) -> String {
    let f = Double(b)
    if f >= 1_073_741_824 { return String(format: "%.2f GB", f / 1_073_741_824) }
    if f >= 1_048_576 { return String(format: "%.1f MB", f / 1_048_576) }
    if f >= 1024 { return String(format: "%.0f KB", f / 1024) }
    return "\(b) B"
}

struct RootView: View {
    @EnvironmentObject var core: Core
    @State private var sel = RootView.initialTab

    private static var initialTab: Int {
        if let s = ProcessInfo.processInfo.environment["SS_TAB"], let v = Int(s), (0...3).contains(v) { return v }
        return 0
    }

    var body: some View {
        TabView(selection: $sel) {
            RadarView { sel = 1 }
                .tabItem { Label("附近", systemImage: "dot.radiowaves.left.and.right") }.tag(0)
            TransfersView { sel = 0 }.badge(core.progress.count)
                .tabItem { Label("传输", systemImage: "arrow.left.arrow.right") }.tag(1)
            ProfileView()
                .tabItem { Label("我的", systemImage: "person.crop.circle") }.tag(2)
            SettingsView()
                .tabItem { Label("设置", systemImage: "gearshape") }.tag(3)
        }
        .tint(.indigo)
        .disabled(!core.requests.isEmpty)
        .accessibilityHidden(!core.requests.isEmpty)
        .overlay(alignment: .top) {
            if let message = core.toast {
                Text(message)
                    .font(.callout.weight(.medium))
                    .multilineTextAlignment(.center)
                    .lineLimit(4)
                    .padding(.horizontal, 18).padding(.vertical, 12)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18))
                    .shadow(color: .black.opacity(0.14), radius: 10, y: 4)
                    .padding()
                    .transition(.move(edge: .top).combined(with: .opacity))
                    .allowsHitTesting(false)
            }
        }
        .animation(.easeInOut(duration: 0.2), value: core.toast)
        .overlay(alignment: .bottom) {
            if let request = core.requests.first {
                Color.black.opacity(0.4).ignoresSafeArea()
                ReceivingSheet(request: request)
                    .id(request.id)
                    .frame(maxWidth: 540)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 26))
                    .padding(12)
                    .accessibilityAddTraits(.isModal)
            }
        }
    }
}
