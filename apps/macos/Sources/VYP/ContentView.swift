import SwiftUI
import UniformTypeIdentifiers
import QuickLook

final class DropState: ObservableObject {
    @Published var isDropTargeted = false
}

struct VisualEffectBackground: NSViewRepresentable {
    var material: NSVisualEffectView.Material = .hudWindow
    var blendingMode: NSVisualEffectView.BlendingMode = .behindWindow

    func makeNSView(context: Context) -> NSVisualEffectView {
        let v = NSVisualEffectView()
        v.material = material
        v.blendingMode = blendingMode
        v.state = .active
        DispatchQueue.main.async {
            if let win = v.window {
                win.isOpaque = false
                win.backgroundColor = .clear
            }
        }
        return v
    }

    func updateNSView(_ nsView: NSVisualEffectView, context: Context) {
        nsView.material = material
        nsView.blendingMode = blendingMode
    }
}

struct ContentView: View {
    @ObservedObject var vm: ArchiveViewModel
    @StateObject private var dropState = DropState()

    var body: some View {
        NavigationSplitView {
            SidebarView(vm: vm)
                .navigationSplitViewColumnWidth(min: 200, ideal: 224, max: 260)
        } detail: {
            VStack(spacing: 0) {
                if let result = vm.inspectResult, let url = vm.archiveURL {
                    ArchiveBrowserView(vm: vm, url: url, result: result)
                        .transition(.opacity.combined(with: .scale(scale: 0.99)))
                } else {
                    HomeWelcomeView(vm: vm)
                        .transition(.opacity)
                }

                Divider().opacity(0.28)
                StatusFooterView(vm: vm)
            }
            .background(Color.clear)
            .animation(.spring(duration: 0.28, bounce: 0.12), value: vm.archiveURL)
            .animation(.easeInOut(duration: 0.2), value: vm.isBusy)
        }
        .background(
            VisualEffectBackground(material: .hudWindow, blendingMode: .behindWindow)
                .ignoresSafeArea()
        )
        .toolbarBackground(.hidden, for: .windowToolbar)
        .navigationTitle(vm.archiveURL?.lastPathComponent ?? "VYP")
        .frame(minWidth: 880, minHeight: 560)
        .quickLookPreview($vm.quickLookURL)
        .onDrop(of: [.fileURL], isTargeted: $dropState.isDropTargeted) { providers in
            handleDrop(providers)
        }
        .overlay {
            if dropState.isDropTargeted {
                RoundedRectangle(cornerRadius: 16)
                    .strokeBorder(Color.accentColor, style: StrokeStyle(lineWidth: 2, dash: [8]))
                    .background(Color.accentColor.opacity(0.08).clipShape(RoundedRectangle(cornerRadius: 16)))
                    .padding(14)
                    .transition(.opacity)
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                if vm.archiveURL != nil {
                    Button {
                        vm.promptAddFiles(folders: false)
                    } label: {
                        Label("Add", systemImage: "plus")
                            .labelStyle(.titleAndIcon)
                    }
                    .help("Add files to archive")

                    Button {
                        vm.promptExtract(onlySelected: !vm.selectedEntryIDs.isEmpty)
                    } label: {
                        Label(
                            vm.selectedEntryIDs.isEmpty ? "Extract" : "Extract Selected",
                            systemImage: "arrow.down.circle"
                        )
                        .labelStyle(.titleAndIcon)
                    }
                    .help("Extract files (⌘E)")

                    Button {
                        vm.showQrSheet = true
                    } label: {
                        Label("Share", systemImage: "qrcode")
                            .labelStyle(.titleAndIcon)
                    }
                    .help("Share via Wi-Fi 1-QR or Offline QR")

                    Button {
                        vm.verifyCurrentArchive()
                    } label: {
                        Label("Verify", systemImage: "checkmark.shield")
                            .labelStyle(.titleAndIcon)
                    }
                    .help("Verify archive integrity")

                    Button {
                        vm.showInfoPopover.toggle()
                    } label: {
                        Label("Info", systemImage: "info.circle")
                            .labelStyle(.titleAndIcon)
                    }
                    .popover(isPresented: $vm.showInfoPopover, arrowEdge: .bottom) {
                        if let res = vm.inspectResult {
                            ArchiveInfoPopover(vm: vm, summary: res.summary)
                        }
                    }
                    .help("Archive details (⌘I)")

                    Menu {
                        Button("Add Folder…") {
                            vm.promptAddFiles(folders: true)
                        }
                        Button("Quick Look") {
                            vm.quickLookSelected()
                        }
                        .disabled(vm.selectedEntryIDs.isEmpty)
                        Divider()
                        Button("Recompress Ultra (Level 19)") {
                            vm.recompressCurrentArchive(level: 19)
                        }
                        Button("Protect / Change Encryption…") {
                            vm.showRekeySheet = true
                        }
                        Button("Export as .zip…") {
                            vm.promptExportZip()
                        }
                        Divider()
                        Button("Delete Selected", role: .destructive) {
                            vm.deleteSelected()
                        }
                        .disabled(vm.selectedEntryIDs.isEmpty)
                    } label: {
                        Label("More", systemImage: "ellipsis.circle")
                            .labelStyle(.iconOnly)
                    }
                    .help("More archive actions")
                }
            }
        }
        .sheet(isPresented: $vm.showCreateSheet) {
            CreateArchiveSheet(vm: vm)
        }
        .sheet(isPresented: $vm.showUnlockSheet) {
            UnlockSheet(vm: vm)
        }
        .sheet(isPresented: $vm.showQrSheet) {
            QrShareSheet(vm: vm)
        }
        .sheet(isPresented: $vm.showKeypairSheet) {
            KeypairSheet()
        }
        .sheet(isPresented: $vm.showRekeySheet) {
            RekeyArchiveSheet(vm: vm)
        }
        .sheet(isPresented: $vm.showUpdateSheet) {
            UpdateSheet(vm: vm)
        }
        .sheet(isPresented: $vm.showOnboarding) {
            OnboardingSheet(vm: vm)
        }
        .alert("Delete Selected Items?", isPresented: $vm.showDeleteConfirm) {
            Button("Delete", role: .destructive) { vm.deleteSelected() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Remove \(vm.selectedEntryIDs.count) selected item(s) from this archive?")
        }
        .alert("Notice", isPresented: Binding(
            get: { vm.errorMessage != nil },
            set: { if !$0 { vm.errorMessage = nil } }
        )) {
            Button("OK", role: .cancel) { vm.errorMessage = nil }
        } message: {
            Text(vm.errorMessage ?? "")
        }
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        var urls: [URL] = []
        let group = DispatchGroup()
        for provider in providers {
            if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                group.enter()
                provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                    defer { group.leave() }
                    if let data = item as? Data, let url = URL(dataRepresentation: data, relativeTo: nil) {
                        urls.append(url)
                    }
                }
            }
        }
        group.notify(queue: .main) {
            guard !urls.isEmpty else { return }
            if vm.archiveURL == nil {
                if let first = urls.first, urls.count == 1, first.pathExtension.lowercased() == "vyp" {
                    vm.openArchive(url: first)
                } else {
                    vm.pendingServiceURLs = urls
                    vm.showCreateSheet = true
                }
            } else {
                vm.addDiskURLs(urls)
            }
        }
        return true
    }
}

struct SidebarView: View {
    @ObservedObject var vm: ArchiveViewModel

    var body: some View {
        List {
            if vm.inspectResult != nil {
                Section("Contents") {
                    ForEach(SidebarFilter.allCases) { item in
                        Button {
                            withAnimation(.spring(duration: 0.22, bounce: 0.1)) {
                                vm.filter = item
                            }
                        } label: {
                            HStack(spacing: 10) {
                                Label(item.rawValue, systemImage: item.systemImage)
                                Spacer()
                                Text("\(vm.count(for: item))")
                                    .font(.caption.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .listRowBackground(
                            RoundedRectangle(cornerRadius: 8)
                                .fill(vm.filter == item ? Color.accentColor.opacity(0.18) : Color.clear)
                        )
                    }
                }
            }

            if !vm.recentURLs.isEmpty {
                Section("Recents") {
                    ForEach(vm.recentURLs, id: \.path) { url in
                        Button {
                            vm.openArchive(url: url)
                        } label: {
                            Label(url.lastPathComponent, systemImage: "archivebox")
                                .padding(.vertical, 3)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Section("Actions") {
                SidebarActionRow(title: "New Archive…", systemImage: "plus.rectangle.on.folder") {
                    vm.showCreateSheet = true
                }
                SidebarActionRow(title: "Open Archive…", systemImage: "folder") {
                    vm.promptOpenArchive()
                }
                SidebarActionRow(title: "Import .zip…", systemImage: "doc.zipper") {
                    vm.promptImportZip()
                }
                SidebarActionRow(title: "Import VYP2…", systemImage: "arrow.triangle.2.circlepath") {
                    vm.promptImportVyp2()
                }
                SidebarActionRow(title: "Recipient Keys…", systemImage: "key") {
                    vm.showKeypairSheet = true
                }
                SidebarActionRow(title: "Check Updates…", systemImage: "arrow.down.circle") {
                    vm.checkForUpdates()
                }
            }
        }
        .listStyle(.sidebar)
        .scrollContentBackground(.hidden)
        .background(
            VisualEffectBackground(material: .sidebar, blendingMode: .behindWindow)
                .ignoresSafeArea()
        )
    }
}

struct SidebarActionRow: View {
    let title: String
    let systemImage: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .symbolRenderingMode(.hierarchical)
                    .frame(width: 18, alignment: .center)
                Text(title)
                    .lineLimit(1)
                Spacer()
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

struct HomeWelcomeView: View {
    @ObservedObject var vm: ArchiveViewModel

    var body: some View {
        VStack(spacing: 24) {
            Spacer()
            if let logoURL = Bundle.main.url(forResource: "vyp_brand_master", withExtension: "png"),
               let nsImg = NSImage(contentsOf: logoURL) {
                Image(nsImage: nsImg)
                    .resizable()
                    .scaledToFit()
                    .frame(width: 76, height: 76)
                    .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .shadow(color: .black.opacity(0.25), radius: 10, y: 4)
            } else {
                Image(systemName: "lock.doc")
                    .font(.system(size: 52, weight: .ultraLight))
                    .foregroundStyle(.secondary)
            }

            VStack(spacing: 8) {
                Text("Drop an archive to open")
                    .font(.title2.weight(.medium))
                Text("Create an encrypted container or open an existing .vyp file.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }

            HStack(spacing: 14) {
                Button("New Archive") {
                    vm.showCreateSheet = true
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)

                Button("Open…") {
                    vm.promptOpenArchive()
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(36)
    }
}

struct NativeSearchField: NSViewRepresentable {
    @Binding var text: String
    var focusTrigger: Int

    func makeNSView(context: Context) -> NSSearchField {
        let sf = NSSearchField()
        sf.placeholderString = "Search"
        sf.delegate = context.coordinator
        return sf
    }

    func updateNSView(_ nsView: NSSearchField, context: Context) {
        if nsView.stringValue != text {
            nsView.stringValue = text
        }
        if context.coordinator.lastTrigger != focusTrigger {
            context.coordinator.lastTrigger = focusTrigger
            DispatchQueue.main.async {
                nsView.window?.makeFirstResponder(nsView)
            }
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    final class Coordinator: NSObject, NSSearchFieldDelegate {
        var parent: NativeSearchField
        var lastTrigger: Int = 0
        init(_ parent: NativeSearchField) {
            self.parent = parent
            self.lastTrigger = parent.focusTrigger
        }
        func controlTextDidChange(_ obj: Notification) {
            if let sf = obj.object as? NSSearchField {
                parent.text = sf.stringValue
            }
        }
    }
}

struct ArchiveBrowserView: View {
    @ObservedObject var vm: ArchiveViewModel
    let url: URL
    let result: FfiInspectResult

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: result.summary.encrypted ? "lock.fill" : "archivebox")
                    .foregroundStyle(result.summary.encrypted ? .green : .secondary)
                    .font(.body)

                Text(url.lastPathComponent)
                    .font(.headline)

                Text("• \(result.summary.entryCount) items • \(ByteCountFormatter.string(fromByteCount: Int64(result.summary.totalOriginalBytes), countStyle: .file))")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)

                Spacer()

                NativeSearchField(text: $vm.searchText, focusTrigger: vm.focusSearchTrigger)
                    .frame(width: 190, height: 24)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .background(.thinMaterial)

            Divider().opacity(0.35)

            Table(vm.filteredEntries, selection: $vm.selectedEntryIDs) {
                TableColumn("Name") { entry in
                    HStack(spacing: 10) {
                        Image(nsImage: vm.icon(for: entry))
                            .resizable()
                            .frame(width: 20, height: 20)
                        Text(entry.path)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    .padding(.vertical, 3)
                    .contentShape(Rectangle())
                    .onTapGesture(count: 2) {
                        if !entry.isDirectory {
                            vm.selectedEntryIDs = [entry.entryId]
                            vm.quickLookSelected()
                        }
                    }
                    .onDrag {
                        vm.dragItemProvider(for: entry)
                    }
                    .contextMenu {
                        if !entry.isDirectory {
                            Button("Quick Look") {
                                vm.selectedEntryIDs = [entry.entryId]
                                vm.quickLookSelected()
                            }
                        }
                        Button("Extract…") {
                            vm.selectedEntryIDs = [entry.entryId]
                            vm.promptExtract(onlySelected: true)
                        }
                        Divider()
                        Button("Delete", role: .destructive) {
                            vm.selectedEntryIDs = [entry.entryId]
                            vm.deleteSelected()
                        }
                    }
                }

                TableColumn("Original") { entry in
                    Text(entry.isDirectory ? "—" : ByteCountFormatter.string(fromByteCount: Int64(entry.originalSize), countStyle: .file))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                .width(min: 80, ideal: 95, max: 120)

                TableColumn("Stored") { entry in
                    Text(storedLabel(entry))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                .width(min: 105, ideal: 130, max: 160)

                TableColumn("Kind") { entry in
                    Text(entry.isDirectory ? "Folder" : (entry.compressed ? "Compressed" : "Stored"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .width(min: 75, ideal: 90, max: 105)
            }
            .scrollContentBackground(.hidden)
            .onDeleteCommand {
                if !vm.selectedEntryIDs.isEmpty {
                    vm.showDeleteConfirm = true
                }
            }
        }
    }

    private func storedLabel(_ entry: FfiEntrySummary) -> String {
        if entry.isDirectory { return "—" }
        let s = ByteCountFormatter.string(fromByteCount: Int64(entry.storedSize), countStyle: .file)
        if entry.originalSize > 0 && entry.storedSize < entry.originalSize {
            let pct = Int(round((1.0 - Double(entry.storedSize) / Double(entry.originalSize)) * 100))
            if pct > 0 {
                return "\(s) (-\(pct)%)"
            }
        }
        return s
    }
}

final class NoteDraftState: ObservableObject {
    @Published var noteDraft: String = ""
}

struct ArchiveInfoPopover: View {
    @ObservedObject var vm: ArchiveViewModel
    let summary: FfiArchiveSummary
    @StateObject private var st = NoteDraftState()

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Archive Details")
                .font(.headline)
            Divider()
            LabeledContent("Format", value: "VYP v\(summary.formatVersion)")
            LabeledContent("Encryption", value: summary.encrypted ? (summary.cipherSuite == .aes256Gcm ? "AES-256-GCM" : "XChaCha20-Poly1305") : "None")
            if summary.hasPasswordSlot {
                LabeledContent("Password KDF", value: "Argon2id")
            }
            if summary.recipientCount > 0 {
                LabeledContent("PQ Recipients", value: "ML-KEM-1024 + X25519 (\(summary.recipientCount))")
            }
            LabeledContent("Items", value: "\(summary.entryCount)")
            LabeledContent("Original", value: ByteCountFormatter.string(fromByteCount: Int64(summary.totalOriginalBytes), countStyle: .file))
            LabeledContent("Stored", value: ByteCountFormatter.string(fromByteCount: Int64(summary.totalStoredBytes), countStyle: .file))
            if summary.totalOriginalBytes > 0 {
                let saved = ByteCountFormatter.string(fromByteCount: Int64(summary.spaceSavedBytes), countStyle: .file)
                LabeledContent("Space Saved", value: "\(saved) (\(String(format: "%.1f", summary.spaceSavedPercent))%)")
                LabeledContent("Ratio", value: String(format: "%.2fx", summary.compressionRatio))
            }
            Divider()
            Text(summary.encrypted ? "Archive Note (Encrypted)" : "Archive Note")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            TextField("Optional note…", text: $st.noteDraft, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .lineLimit(2...4)
            HStack {
                Spacer()
                Button("Save Note") {
                    vm.saveArchiveNote(st.noteDraft)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
        }
        .font(.callout)
        .padding(16)
        .frame(width: 310)
        .onAppear {
            st.noteDraft = summary.note ?? ""
        }
    }
}

struct StatusFooterView: View {
    @ObservedObject var vm: ArchiveViewModel

    var body: some View {
        HStack(spacing: 12) {
            if vm.isBusy {
                if let frac = vm.progressFraction {
                    ProgressView(value: frac)
                        .frame(width: 160)
                    Text(vm.progressLabel)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Button("Cancel") {
                        vm.cancelCurrentOperation()
                    }
                    .buttonStyle(.link)
                    .font(.caption)
                } else {
                    ProgressView().controlSize(.small)
                    Text("Working…")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            } else {
                Text(vm.statusMessage)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            if vm.archiveURL != nil && !vm.isBusy {
                Button("Close Archive") {
                    withAnimation(.spring(duration: 0.25)) {
                        vm.closeArchive()
                    }
                }
                .buttonStyle(.link)
                .font(.caption)
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 9)
        .background(.thinMaterial)
    }
}
