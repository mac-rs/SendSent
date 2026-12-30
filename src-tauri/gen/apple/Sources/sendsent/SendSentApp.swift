import SwiftUI

@main
struct SendSentApp: App {
    @StateObject private var core = Core.shared
    @AppStorage("appTheme") private var themeRaw = AppTheme.system.rawValue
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var sel = RootView.initialTab

    private static var initialTab: Int {
        if let s = ProcessInfo.processInfo.environment["SS_TAB"], let v = Int(s), (0...3).contains(v) { return v }
        return 0
    }

    var body: some View {
        ZStack {
            RadarView(openTransfers: { sel = 1 }, openProfile: { sel = 2 }, openSettings: { sel = 3 }, foreground: sel == 0)
                .allowsHitTesting(sel == 0)
                .accessibilityHidden(sel != 0)
            if sel != 0 {
                Group {
                    switch sel {
                    case 1: TransfersView { sel = 0 }
                    case 2: ProfileView(close: { sel = 0 }, settings: { sel = 3 })
                    default: SettingsView(close: { sel = 0 }, profile: { sel = 2 })
                    }
                }
                .background(Color(uiColor: .systemBackground))
                .transition(reduceMotion ? .opacity : .move(edge: .bottom))
            }
        }
        .animation(reduceMotion ? nil : DS.Anim.snappy, value: sel)
        .tint(.blue)
        .sensoryFeedback(.selection, trigger: sel)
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
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                    .allowsHitTesting(false)
            }
        }
        .animation(.easeInOut(duration: 0.2), value: core.toast)
        .overlay(alignment: .bottom) {
            if let request = core.requests.first {
                Color.black.opacity(0.32).ignoresSafeArea().transition(.opacity)
                ReceivingSheet(request: request)
                    .frame(maxWidth: 540)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 26))
                    .padding(12)
                    .accessibilityAddTraits(.isModal)
                    .transition(reduceMotion ? .opacity : .asymmetric(
                        insertion: .move(edge: .bottom).combined(with: .opacity),
                        removal: .opacity))
                    .id(request.id)
            }
        }
        .animation(reduceMotion ? .easeOut(duration: 0.15) : DS.Anim.snappy, value: core.requests.first?.id)
    }
}
