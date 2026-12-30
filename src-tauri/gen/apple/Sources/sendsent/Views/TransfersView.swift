import SwiftUI
import QuickLook

struct TransfersView: View {
    let startSend: () -> Void
    @EnvironmentObject var core: Core
    @State private var query = ""
    @State private var searching = false
    @FocusState private var searchFocused: Bool
    @State private var detail: HistoryRecord?
    @State private var clearAll = false
    @State private var dir: DirFilter = .all
    @State private var status: StatusFilter = .all

    private var isFiltering: Bool { dir != .all || status != .all || !query.isEmpty }

    private var active: [TransferProgress] {
        core.progress.values.filter { task in
            status == .all && (dir == .all || (dir == .received) == task.receiving)
                && (query.isEmpty || task.peerName.localizedCaseInsensitiveContains(query))
        }.sorted { $0.session_id < $1.session_id }
    }

    private var filtered: [HistoryRecord] {
        core.history.filter { r in
            let dirOK: Bool
            switch dir {
            case .all: dirOK = true
            case .sent: dirOK = r.direction == "send"
            case .received: dirOK = r.direction != "send"
            }
            guard dirOK else { return false }
            if !query.isEmpty && !r.peer_name.localizedCaseInsensitiveContains(query)
                && !r.files.contains(where: { $0.rel_path.localizedCaseInsensitiveContains(query) }) { return false }
            switch status {
            case .all: return true
            case .done: return r.status == "completed"
            case .failed: return r.status == "failed"
            case .rejected: return r.status == "rejected"
            case .cancelled: return r.status == "cancelled"
            }
        }
    }

    private var subtitle: String {
        if filtered.isEmpty {
            return isFiltering ? "没有符合条件的记录" : "还没有传输记录"
        }
        let total = filtered.reduce(0) { $0 + $1.bytes_done }
        let prefix = status != .all ? status.label : (query.isEmpty ? dir.label : "搜索结果")
        return "\(prefix) · \(filtered.count) 项 · \(prettySize(total))"
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: DS.Spacing.lg) {
                header

                if searching {
                    HStack {
                        Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                        TextField("搜索文件或设备", text: $query)
                            .focused($searchFocused).autocorrectionDisabled()
                            .onAppear { searchFocused = true }
                        Button("取消") { query = ""; searching = false }
                    }
                    .padding(12).ssCard()
                }
                Picker("传输方向", selection: $dir) {
                    ForEach(DirFilter.allCases) { Text($0.label).tag($0) }
                }
                .pickerStyle(.segmented)
                if status != .all { filterChip }

                if !active.isEmpty {
                    VStack(spacing: DS.Spacing.sm) {
                        ForEach(active) { ActiveCard(p: $0) }
                    }
                }

                if filtered.isEmpty && active.isEmpty {
                    EmptyStateView(
                        icon: isFiltering ? "line.3.horizontal.decrease.circle" : "arrow.left.arrow.right",
                        title: isFiltering ? "没有符合条件的记录" : "还没有传输",
                        subtitle: isFiltering ? "换个筛选条件试试" : "去「附近」选择设备并发送文件"
                    )
                    Button(isFiltering ? "重置筛选" : "选择设备发送文件") {
                        if isFiltering { dir = .all; status = .all; query = "" }
                        else { startSend() }
                    }
                    .buttonStyle(.borderedProminent)
                    .frame(maxWidth: .infinity)
                }

                ForEach(groups, id: \.0) { group in
                    VStack(alignment: .leading, spacing: DS.Spacing.sm) {
                        HStack {
                            Text(group.0).font(.system(size: 12, weight: .semibold)).foregroundStyle(.secondary)
                            Spacer()
                            Text("\(group.1.count) 项").font(Type.caption()).foregroundStyle(.tertiary)
                        }
                        VStack(spacing: 0) {
                            ForEach(Array(group.1.enumerated()), id: \.element.id) { idx, r in
                                Button { searchFocused = false; detail = r } label: {
                                    HistoryRow(record: r).contentShape(Rectangle())
                                }
                                    .buttonStyle(.plain)
                                    .contextMenu {
                                        Button(role: .destructive) { core.deleteHistory(r.session_id) } label: {
                                            Label("删除记录", systemImage: "trash")
                                        }
                                    }
                                if idx < group.1.count - 1 {
                                    Divider().overlay(Color.ssHairline).padding(.leading, 62)
                                }
                            }
                        }
                        .ssCard()
                    }
                }
            }
            .padding(.horizontal, DS.Spacing.md)
            .padding(.top, DS.Spacing.sm)
            .padding(.bottom, DS.Spacing.xl)
        }
        .alert("清空全部传输记录？", isPresented: $clearAll) {
            Button("取消", role: .cancel) {}
            Button("清空", role: .destructive) { core.clearHistory() }
        } message: {
            Text("此操作无法撤销，已接收的文件会保留。")
        }
        .sheet(item: $detail) { record in
            TransferDetails(record: record)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(AmbientBackground())
        .scrollIndicators(.hidden)
        .toolbar(.hidden, for: .navigationBar)
    }

    private var header: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 6) {
                Text("传输").font(Type.display())
                Text(subtitle).font(Type.footnote()).foregroundStyle(.secondary)
            }
            Spacer()
            Button(action: startSend) {
                Image(systemName: "paperplane").frame(width: 40, height: 40)
                    .background(Circle().fill(Color.ssField))
            }
            .accessibilityLabel("选择设备发送文件")
            Button { searching.toggle(); query = "" } label: {
                Image(systemName: "magnifyingglass").frame(width: 40, height: 40)
                    .background(Circle().fill(Color.ssField))
            }
            .accessibilityLabel("搜索传输记录")
            Menu {
                Picker("状态", selection: $status) {
                    ForEach(StatusFilter.allCases) { Text($0.label).tag($0) }
                }
                Divider()
                Button("清空全部记录", systemImage: "trash", role: .destructive) { clearAll = true }
            } label: {
                Image(systemName: "line.3.horizontal.decrease.circle")
                    .font(.system(size: 16, weight: .medium))
                    .foregroundStyle(isFiltering ? Color.indigo : Color.primary)
                    .frame(width: 40, height: 40)
                    .background(Circle().fill(isFiltering ? Color.indigo.opacity(0.14) : Color.ssField))
                    .overlay(Circle().strokeBorder(isFiltering ? Color.indigo.opacity(0.30) : Color.ssCardBorder, lineWidth: 0.5))
            }
        }
        .padding(.top, DS.Spacing.sm)
    }

    private var filterChip: some View {
        HStack(spacing: 6) {
            Image(systemName: "line.3.horizontal.decrease")
            Text(status.label)
            Button {
                withAnimation(DS.Anim.snappy) { status = .all }
            } label: {
                Image(systemName: "xmark")
            }
        }
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(Color.indigo)
        .padding(.horizontal, 10)
        .frame(height: 28)
        .background(Capsule().fill(Color.indigo.opacity(0.14)))
        .overlay(Capsule().strokeBorder(Color.indigo.opacity(0.30), lineWidth: 0.5))
    }

    // MARK: 分天

    private var groups: [(String, [HistoryRecord])] {
        let cal = Calendar.current
        var order: [String] = []
        var map: [String: [HistoryRecord]] = [:]
        for r in filtered {
            let d = Date(timeIntervalSince1970: Double(r.ended_at_ms) / 1000)
            let key: String
            if cal.isDateInToday(d) { key = "今天" }
            else if cal.isDateInYesterday(d) { key = "昨天" }
            else { let f = DateFormatter(); f.dateFormat = "M月d日"; key = f.string(from: d) }
            if map[key] == nil { order.append(key) }
            map[key, default: []].append(r)
        }
        return order.map { ($0, map[$0] ?? []) }
    }
}

// MARK: - 筛选

private enum DirFilter: String, CaseIterable, Identifiable {
    case all, sent, received
    var id: String { rawValue }
    var label: String {
        switch self {
        case .all: return "全部"
        case .sent: return "发送"
        case .received: return "接收"
        }
    }
}

private enum StatusFilter: String, CaseIterable, Identifiable {
    case all, done, failed, rejected, cancelled
    var id: String { rawValue }
    var label: String {
        switch self {
        case .all: return "全部"
        case .done: return "完成"
        case .failed: return "失败"
        case .rejected: return "已拒绝"
        case .cancelled: return "已取消"
        }
    }
}

// MARK: - 进行中卡片

private struct ActiveCard: View {
    let p: TransferProgress
    @State private var expanded = false
    var body: some View {
        VStack(spacing: DS.Spacing.md) {
            HStack(spacing: DS.Spacing.md) {
                Group {
                    if p.waiting {
                        ProgressView().tint(.white).scaleEffect(1.3)
                    } else {
                        ZStack {
                            Circle().stroke(Color.white.opacity(0.15), lineWidth: 3)
                            Circle()
                                .trim(from: 0, to: p.fraction)
                                .stroke(Color.white, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                                .rotationEffect(.degrees(-90))
                                .animation(.linear(duration: 0.2), value: p.fraction)
                            Text("\(Int(p.fraction * 100))%").font(.caption.bold())
                        }
                    }
                }
                .frame(width: 54, height: 54)

                VStack(alignment: .leading, spacing: 5) {
                    Label(p.title, systemImage: p.receiving ? "arrow.down.left" : "arrow.up.right")
                        .font(Type.titleSmall())
                    Text(p.peerName).font(Type.callout()).lineLimit(1)
                    if p.state == "awaiting_accept" {
                        Text("\(p.files_total) 个文件 · \(prettySize(p.bytes_total))")
                            .font(Type.caption())
                    } else if !p.waiting {
                        let speed = p.speed_bps > 0 ? " · \(prettySize(p.speed_bps))/s" : ""
                        Text("\(prettySize(p.bytes_done)) / \(prettySize(p.bytes_total))\(speed)")
                            .font(Type.caption()).monospacedDigit()
                    }
                }
                Spacer(minLength: 0)
            }
            if !p.waiting { ProgressView(value: p.fraction).tint(.white) }
            if expanded {
                HStack {
                    Text(p.receiving ? "接收" : "发送")
                    Text(p.state == "connecting" ? "正在准备文件" : "共 \(p.files_total) 个文件")
                    Spacer()
                    if p.speed_bps > 0 && p.bytes_total > p.bytes_done {
                        let seconds = (p.bytes_total - p.bytes_done) / p.speed_bps
                        Text(seconds >= 60 ? "约剩 \(seconds / 60) 分钟" : "约剩 \(max(1, seconds)) 秒")
                    }
                }.font(.footnote)
            }
            Button { withAnimation { expanded.toggle() } } label: {
                Label(expanded ? "收起" : "任务详情", systemImage: expanded ? "chevron.up" : "chevron.down")
                    .font(.footnote.bold()).frame(maxWidth: .infinity, minHeight: 30)
            }.buttonStyle(.plain)
        }
        .foregroundStyle(.white)
        .padding(DS.Spacing.md)
        .background(
            RoundedRectangle(cornerRadius: DS.Radius.xl, style: .continuous)
                .fill(LinearGradient(colors: [Color.indigo.opacity(0.9), Color.indigo.opacity(0.65)],
                                     startPoint: .top, endPoint: .bottom))
        )
        .overlay(
            RoundedRectangle(cornerRadius: DS.Radius.xl, style: .continuous)
                .strokeBorder(Color.white.opacity(0.12), lineWidth: 0.5)
        )
    }
}

// MARK: - 历史行

private struct HistoryRow: View {
    let record: HistoryRecord
    private var isOut: Bool { record.direction == "send" }
    private var title: String {
        guard let first = record.files.first?.name else { return "—" }
        return record.files.count > 1 ? "\(first) 等 \(record.files.count) 项" : first
    }
    private var ext: String { (record.files.first?.name as NSString? ?? "").pathExtension.lowercased() }

    var body: some View {
        HStack(spacing: DS.Spacing.md) {
            let tint = Color.fileTint(ext)
            ZStack {
                RoundedRectangle(cornerRadius: 12, style: .continuous).fill(tint.bg)
                Image(systemName: fileSymbol(record.files.first?.name ?? ""))
                    .font(.system(size: 18)).foregroundStyle(tint.fg)
            }
            .frame(width: 42, height: 42)

            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(Type.titleSmall()).lineLimit(1).truncationMode(.middle)
                HStack(spacing: 4) {
                    Image(systemName: isOut ? "arrow.up.right" : "arrow.down.left")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(isOut ? Color.indigo : Color.green)
                    Text(isOut ? "发送给 \(record.peer_name)" : "来自 \(record.peer_name)")
                    Text("·")
                    Text(prettySize(record.bytes_done))
                }
                .font(Type.caption()).foregroundStyle(.secondary).lineLimit(1)
            }

            Spacer(minLength: DS.Spacing.xs)

            VStack(alignment: .trailing, spacing: 4) {
                Image(systemName: statusIcon(record.status))
                    .font(.system(size: 15)).foregroundStyle(statusColor(record.status))
                    .accessibilityLabel(record.resultLabel)
                Text(formatRelative(record.ended_at_ms)).font(Type.caption()).foregroundStyle(.tertiary)
            }
            Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary)
        }
        .padding(.horizontal, DS.Spacing.md)
        .padding(.vertical, 12)
    }
}

private extension HistoryRecord {
    var resultLabel: String {
        switch status {
        case "completed": return "已完成"
        case "rejected": return "已拒绝"
        case "cancelled": return "已取消"
        default: return "失败"
        }
    }
}

private extension HistoryFile {
    func localURL(in directory: URL) -> URL? {
        let root = directory.resolvingSymlinksInPath()
        let file = root.appendingPathComponent(rel_path).standardizedFileURL.resolvingSymlinksInPath()
        guard file.path.hasPrefix(root.path + "/"),
              let values = try? file.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
              values.isRegularFile == true,
              let bytes = values.fileSize, UInt64(bytes) == size else { return nil }
        return file
    }
}

private struct TransferDetails: View {
    @EnvironmentObject private var core: Core
    @Environment(\.dismiss) private var dismiss
    let record: HistoryRecord
    @State private var folder: FolderAccess?
    @State private var preview: URL?
    @State private var deleting = false
    private var available: Bool {
        record.has_local_paths == true && record.direction == "recv" && record.status == "completed"
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    LabeledContent(record.direction == "send" ? "发送给" : "来自", value: record.peer_name)
                    LabeledContent("状态", value: record.resultLabel)
                    LabeledContent("传输大小", value: prettySize(record.bytes_done))
                    LabeledContent("结束时间", value: Date(timeIntervalSince1970: Double(record.ended_at_ms) / 1000).formatted())
                    if let error = record.error { Text(error).foregroundStyle(.red) }
                }
                Section("\(record.files.count) 个文件") {
                    ForEach(record.files.indices, id: \.self) { index in
                        let file = record.files[index]
                        if available {
                            if let root = folder?.url, let url = file.localURL(in: root) {
                                HStack {
                                    Button { preview = url } label: {
                                        Label(file.rel_path, systemImage: fileSymbol(file.name))
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                    }
                                    .buttonStyle(.borderless)
                                    Text(prettySize(file.size)).font(.caption).foregroundStyle(.secondary)
                                    ShareLink(item: url) {
                                        Image(systemName: "square.and.arrow.up").frame(width: 44, height: 44)
                                    }.buttonStyle(.borderless).accessibilityLabel("分享文件")
                                }
                            } else {
                                LabeledContent(file.rel_path, value: "文件不可用")
                            }
                        } else {
                            LabeledContent(file.rel_path, value: prettySize(file.size))
                        }
                    }
                }
                Button("删除这条记录", role: .destructive) { deleting = true }
            }
            .onAppear { if available { folder = try? core.accessFolder(record.save_dir) } }
            .quickLookPreview($preview)
            .navigationTitle("传输详情")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("关闭") { dismiss() } }
            .alert("删除这条记录？", isPresented: $deleting) {
                Button("取消", role: .cancel) {}
                Button("删除记录", role: .destructive) { core.deleteHistory(record.id); dismiss() }
            } message: { Text("已接收的文件会保留。") }
        }
    }
}
