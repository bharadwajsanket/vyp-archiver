import Foundation
import SwiftUI
import AppKit
import QuickLookUI
import UniformTypeIdentifiers

extension FfiEntrySummary: Identifiable {
    public var id: UInt64 { entryId }

    var fileExtension: String {
        (path as NSString).pathExtension.lowercased()
    }

    var displayName: String {
        (path as NSString).lastPathComponent
    }
}

enum SidebarFilter: String, CaseIterable, Identifiable {
    case all = "All Files"
    case images = "Images"
    case media = "Media"
    case documents = "Documents"
    case folders = "Folders"

    var id: String { rawValue }

    var systemImage: String {
        switch self {
        case .all: return "tray.full"
        case .images: return "photo"
        case .media: return "play.rectangle"
        case .documents: return "doc.text"
        case .folders: return "folder"
        }
    }

    func matches(_ entry: FfiEntrySummary) -> Bool {
        switch self {
        case .all: return true
        case .folders: return entry.isDirectory
        case .images:
            return !entry.isDirectory && ["jpg", "jpeg", "png", "heic", "webp", "gif", "svg", "tiff"].contains(entry.fileExtension)
        case .media:
            return !entry.isDirectory && ["mov", "mp4", "m4v", "mkv", "avi", "mp3", "m4a", "opus", "wav", "flac"].contains(entry.fileExtension)
        case .documents:
            return !entry.isDirectory && ["pdf", "txt", "md", "rtf", "doc", "docx", "csv", "json", "xml", "swift", "rs", "kt"].contains(entry.fileExtension)
        }
    }
}

private final class ProgressBridge: VypProgressListener, @unchecked Sendable {
    let onUpdate: @Sendable (UInt64, UInt64, String) -> Void
    init(_ onUpdate: @escaping @Sendable (UInt64, UInt64, String) -> Void) {
        self.onUpdate = onUpdate
    }
    func onProgress(completed: UInt64, total: UInt64, label: String) {
        onUpdate(completed, total, label)
    }
}

@MainActor
final class ArchiveViewModel: ObservableObject {
    @Published var archiveURL: URL?
    @Published var inspectResult: FfiInspectResult?
    @Published var selectedEntryIDs: Set<UInt64> = []
    @Published var filter: SidebarFilter = .all
    @Published var searchText: String = ""
    @Published var recentURLs: [URL] = []

    @Published var isBusy: Bool = false
    @Published var progressFraction: Double? = nil
    @Published var progressLabel: String = ""
    @Published var statusMessage: String = "Ready"
    @Published var errorMessage: String?

    @Published var activePassword: String?
    @Published var activeSecretKey: String?

    // Sheets & Popovers
    @Published var showCreateSheet: Bool = false
    @Published var showUnlockSheet: Bool = false
    @Published var pendingUnlockURL: URL?
    @Published var showQrSheet: Bool = false
    @Published var showKeypairSheet: Bool = false
    @Published var showInfoPopover: Bool = false
    @Published var showRekeySheet: Bool = false
    @Published var showDeleteConfirm: Bool = false
    @Published var focusSearchTrigger: Int = 0
    @Published var showUpdateSheet: Bool = false
    @Published var showOnboarding: Bool = false
    @Published var updateStatus: String = ""
    @Published var updateNotes: String = ""
    @Published var updateDownloadURL: URL? = nil
    @Published var latestVersionTag: String = ""
    @Published var showPreviewSheet: Bool = false
    @Published var previewTitle: String = ""
    @Published var previewBytes: Data = Data()
    @Published var quickLookURL: URL? = nil
    @Published var pendingServiceURLs: [URL] = []

    private var activeCancelToken: VypCancelToken?
    private var tempDirs: [URL] = []

    init() {
        loadRecents()
        if !UserDefaults.standard.bool(forKey: "vyp.onboardingCompleted") {
            showOnboarding = true
        }
    }

    var githubStarDismissed: Bool {
        get { UserDefaults.standard.bool(forKey: "vyp.githubStarDismissed") }
        set { UserDefaults.standard.set(newValue, forKey: "vyp.githubStarDismissed") }
    }

    func completeOnboarding(dismissStar: Bool) {
        UserDefaults.standard.set(true, forKey: "vyp.onboardingCompleted")
        if dismissStar {
            UserDefaults.standard.set(true, forKey: "vyp.githubStarDismissed")
        }
        showOnboarding = false
    }

    deinit {
        for dir in tempDirs {
            try? FileManager.default.removeItem(at: dir)
        }
    }

    func cleanupTempFiles() {
        for dir in tempDirs {
            try? FileManager.default.removeItem(at: dir)
        }
        tempDirs.removeAll()
        quickLookURL = nil
    }

    var defaultCompressionLevel: Int32 {
        get {
            let v = UserDefaults.standard.integer(forKey: "vyp.compressionLevel")
            return v == 0 ? 3 : Int32(v)
        }
        set { UserDefaults.standard.set(Int(newValue), forKey: "vyp.compressionLevel") }
    }

    var defaultOverwritePolicy: FfiOverwritePolicy {
        get {
            let raw = UserDefaults.standard.string(forKey: "vyp.overwrite") ?? "fail"
            switch raw {
            case "skip": return .skip
            case "overwrite": return .overwrite
            default: return .fail
            }
        }
        set {
            let raw: String
            switch newValue {
            case .fail: raw = "fail"
            case .skip: raw = "skip"
            case .overwrite: raw = "overwrite"
            }
            UserDefaults.standard.set(raw, forKey: "vyp.overwrite")
        }
    }

    var entries: [FfiEntrySummary] {
        inspectResult?.entries ?? []
    }

    var filteredEntries: [FfiEntrySummary] {
        entries.filter { entry in
            filter.matches(entry) && (searchText.isEmpty || entry.path.localizedCaseInsensitiveContains(searchText))
        }
    }

    var selectedEntryPaths: [String] {
        entries.filter { selectedEntryIDs.contains($0.entryId) }.map(\.path)
    }

    func count(for f: SidebarFilter) -> Int {
        entries.filter { f.matches($0) }.count
    }

    func icon(for entry: FfiEntrySummary) -> NSImage {
        if entry.isDirectory {
            return NSWorkspace.shared.icon(for: .folder)
        }
        let ext = entry.fileExtension
        if ext.isEmpty {
            return NSWorkspace.shared.icon(for: .data)
        }
        return NSWorkspace.shared.icon(for: UTType(filenameExtension: ext) ?? .data)
    }

    func cancelCurrentOperation() {
        activeCancelToken?.cancel()
        statusMessage = "Cancelling…"
    }

    private func loadRecents() {
        let paths = UserDefaults.standard.stringArray(forKey: "vyp.recentPaths") ?? []
        recentURLs = paths.map { URL(fileURLWithPath: $0) }.filter { FileManager.default.fileExists(atPath: $0.path) }
    }

    private func recordRecent(_ url: URL) {
        var list = recentURLs.filter { $0.path != url.path }
        list.insert(url, at: 0)
        if list.count > 6 { list = Array(list.prefix(6)) }
        recentURLs = list
        UserDefaults.standard.set(list.map(\.path), forKey: "vyp.recentPaths")
    }

    func closeArchive() {
        cleanupTempFiles()
        archiveURL = nil
        inspectResult = nil
        activePassword = nil
        activeSecretKey = nil
        selectedEntryIDs.removeAll()
        filter = .all
        searchText = ""
        statusMessage = "Ready"
    }

    func openArchive(url: URL, password: String? = nil, secretKey: String? = nil) {
        isBusy = true
        progressFraction = nil
        errorMessage = nil
        let path = url.path
        Task.detached {
            do {
                let res = try inspectArchive(archivePath: path, password: password, secretKey: secretKey)
                await MainActor.run {
                    self.archiveURL = url
                    self.inspectResult = res
                    self.activePassword = password
                    self.activeSecretKey = secretKey
                    self.selectedEntryIDs.removeAll()
                    self.recordRecent(url)
                    self.statusMessage = "\(res.summary.entryCount) items • \(ByteCountFormatter.string(fromByteCount: Int64(res.summary.totalOriginalBytes), countStyle: .file))"
                    self.isBusy = false
                }
            } catch let err as VypFfiError {
                await MainActor.run {
                    self.isBusy = false
                    if case .Auth = err {
                        self.pendingUnlockURL = url
                        self.showUnlockSheet = true
                    } else {
                        self.errorMessage = err.localizedDescription
                    }
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func refresh() {
        guard let url = archiveURL else { return }
        openArchive(url: url, password: activePassword, secretKey: activeSecretKey)
    }

    func createNewArchive(
        at url: URL,
        cipher: FfiCipherSuite,
        password: String?,
        recipientKeys: [String],
        compressionLevel: Int32
    ) {
        isBusy = true
        errorMessage = nil
        let pw = (password?.isEmpty == true) ? nil : password
        let cfg = FfiCreateConfig(
            cipherSuite: cipher,
            password: pw,
            recipientPublicKeys: recipientKeys,
            compressionLevel: compressionLevel
        )
        let serviceURLs = self.pendingServiceURLs
        self.pendingServiceURLs = []
        let token = VypCancelToken()
        if !serviceURLs.isEmpty {
            self.activeCancelToken = token
            self.progressFraction = 0
            self.progressLabel = "Compressing \(serviceURLs.count) item(s)…"
        }
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Compressing \(label) (\(done)/\(total))"
            }
        }
        Task.detached {
            do {
                try createArchive(archivePath: url.path, config: cfg)
                if !serviceURLs.isEmpty {
                    try addPathsWithProgress(
                        archivePath: url.path,
                        diskPaths: serviceURLs.map(\.path),
                        password: pw,
                        secretKey: nil,
                        compressionLevel: compressionLevel,
                        cancelToken: token,
                        listener: bridge
                    )
                }
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.openArchive(url: url, password: pw, secretKey: nil)
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func addDiskURLs(_ urls: [URL]) {
        guard let archURL = archiveURL else {
            if let first = urls.first, first.pathExtension.lowercased() == "vyp" {
                openArchive(url: first)
            }
            return
        }
        isBusy = true
        progressFraction = 0
        progressLabel = "Preparing…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Adding \(label) (\(done)/\(total))"
            }
        }
        let paths = urls.map(\.path)
        let pw = activePassword
        let sk = activeSecretKey
        let level = defaultCompressionLevel
        Task.detached {
            do {
                try addPathsWithProgress(
                    archivePath: archURL.path,
                    diskPaths: paths,
                    password: pw,
                    secretKey: sk,
                    compressionLevel: level,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = "Added \(paths.count) item(s)"
                    self.refresh()
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func extract(to destDir: URL, onlySelected: Bool) {
        guard let archURL = archiveURL else { return }
        let selection = onlySelected ? selectedEntryPaths : nil
        if onlySelected && (selection?.isEmpty ?? true) { return }
        isBusy = true
        progressFraction = 0
        progressLabel = "Extracting…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Extracting \(label) (\(done)/\(total))"
            }
        }
        let pw = activePassword
        let sk = activeSecretKey
        let policy = defaultOverwritePolicy
        Task.detached {
            do {
                let extracted = try extractArchiveWithProgress(
                    archivePath: archURL.path,
                    destDir: destDir.path,
                    selectedPaths: selection,
                    password: pw,
                    secretKey: sk,
                    overwrite: policy,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = "Extracted \(extracted.count) item(s) to \(destDir.lastPathComponent)"
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func deleteSelected() {
        guard let archURL = archiveURL else { return }
        let paths = selectedEntryPaths
        guard !paths.isEmpty else { return }
        isBusy = true
        errorMessage = nil
        let pw = activePassword
        let sk = activeSecretKey
        Task.detached {
            do {
                let removed = try deleteArchiveEntries(
                    archivePath: archURL.path,
                    entryPaths: paths,
                    password: pw,
                    secretKey: sk
                )
                await MainActor.run {
                    self.isBusy = false
                    self.statusMessage = "Removed \(removed) item(s)"
                    self.refresh()
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func verifyCurrentArchive() {
        guard let archURL = archiveURL else { return }
        isBusy = true
        progressFraction = 0
        progressLabel = "Verifying…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Verifying \(label) (\(done)/\(total))"
            }
        }
        let pw = activePassword
        let sk = activeSecretKey
        Task.detached {
            do {
                let report = try verifyArchiveWithProgress(
                    archivePath: archURL.path,
                    password: pw,
                    secretKey: sk,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = report.ok ? "All \(report.checkedEntries) files verified" : report.message
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func quickLookSelected() {
        guard let entry = entries.first(where: { selectedEntryIDs.contains($0.entryId) }),
              !entry.isDirectory,
              let archURL = archiveURL else { return }
        isBusy = true
        let pw = activePassword
        let sk = activeSecretKey
        Task.detached {
            do {
                let tempRoot = FileManager.default.temporaryDirectory
                    .appendingPathComponent("vyp_ql_\(UUID().uuidString)", isDirectory: true)
                let paths = try extractArchive(
                    archivePath: archURL.path,
                    destDir: tempRoot.path,
                    selectedPaths: [entry.path],
                    password: pw,
                    secretKey: sk,
                    overwrite: .overwrite
                )
                await MainActor.run {
                    self.isBusy = false
                    self.tempDirs.append(tempRoot)
                    if let first = paths.first {
                        self.quickLookURL = URL(fileURLWithPath: first)
                    }
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func dragItemProvider(for entry: FfiEntrySummary) -> NSItemProvider {
        let provider = NSItemProvider()
        guard let archURL = archiveURL, !entry.isDirectory else { return provider }
        let pw = activePassword
        let sk = activeSecretKey
        provider.registerFileRepresentation(forTypeIdentifier: UTType.data.identifier, fileOptions: [], visibility: .all) { completion in
            Task.detached {
                do {
                    let tempRoot = FileManager.default.temporaryDirectory
                        .appendingPathComponent("vyp_drag_\(UUID().uuidString)", isDirectory: true)
                    let paths = try extractArchive(
                        archivePath: archURL.path,
                        destDir: tempRoot.path,
                        selectedPaths: [entry.path],
                        password: pw,
                        secretKey: sk,
                        overwrite: .overwrite
                    )
                    if let first = paths.first {
                        completion(URL(fileURLWithPath: first), false, nil)
                    } else {
                        completion(nil, false, nil)
                    }
                } catch {
                    completion(nil, false, error)
                }
            }
            return nil
        }
        return provider
    }

    func importLegacyVyp2(sourceURL: URL, destURL: URL) {
        isBusy = true
        errorMessage = nil
        let cfg = FfiCreateConfig(
            cipherSuite: .none,
            password: nil,
            recipientPublicKeys: [],
            compressionLevel: defaultCompressionLevel
        )
        Task.detached {
            do {
                let count = try importVyp2(vyp2Path: sourceURL.path, vyp3DestPath: destURL.path, config: cfg)
                await MainActor.run {
                    self.isBusy = false
                    self.statusMessage = "Imported \(count) VYP2 entries"
                    self.openArchive(url: destURL)
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    // MARK: - Native Panels

    func promptOpenArchive() {
        let panel = NSOpenPanel()
        panel.title = "Open Archive"
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        if panel.runModal() == .OK, let url = panel.url {
            openArchive(url: url)
        }
    }

    func promptAddFiles(folders: Bool) {
        let panel = NSOpenPanel()
        panel.title = folders ? "Add Folders" : "Add Files"
        panel.allowsMultipleSelection = true
        panel.canChooseFiles = !folders
        panel.canChooseDirectories = folders
        if panel.runModal() == .OK {
            addDiskURLs(panel.urls)
        }
    }

    func promptExtract(onlySelected: Bool) {
        let panel = NSOpenPanel()
        panel.title = "Choose Extraction Folder"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        if panel.runModal() == .OK, let dir = panel.url {
            extract(to: dir, onlySelected: onlySelected)
        }
    }

    func promptImportVyp2() {
        let openPanel = NSOpenPanel()
        openPanel.title = "Select Legacy VYP2 Archive"
        openPanel.allowsMultipleSelection = false
        guard openPanel.runModal() == .OK, let src = openPanel.url else { return }

        let savePanel = NSSavePanel()
        savePanel.title = "Save Converted Archive"
        savePanel.nameFieldStringValue = src.deletingPathExtension().lastPathComponent + "_v3.vyp"
        guard savePanel.runModal() == .OK, let dst = savePanel.url else { return }
        importLegacyVyp2(sourceURL: src, destURL: dst)
    }

    func recompressCurrentArchive(level: Int32) {
        guard let archURL = archiveURL else { return }
        isBusy = true
        progressFraction = 0
        progressLabel = "Recompressing…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Recompressing \(label) (\(done)/\(total))"
            }
        }
        let pw = activePassword
        let sk = activeSecretKey
        Task.detached {
            do {
                try recompressArchiveWithProgress(
                    archivePath: archURL.path,
                    password: pw,
                    secretKey: sk,
                    compressionLevel: level,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = "Recompressed archive (Level \(level))"
                    self.refresh()
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func promptExportZip() {
        guard let archURL = archiveURL else { return }
        let savePanel = NSSavePanel()
        savePanel.title = "Export as ZIP"
        savePanel.nameFieldStringValue = archURL.deletingPathExtension().lastPathComponent + ".zip"
        guard savePanel.runModal() == .OK, let dst = savePanel.url else { return }

        isBusy = true
        progressFraction = 0
        progressLabel = "Exporting ZIP…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Exporting \(label) (\(done)/\(total))"
            }
        }
        let pw = activePassword
        let sk = activeSecretKey
        Task.detached {
            do {
                let count = try exportToZipWithProgress(
                    archivePath: archURL.path,
                    zipDestPath: dst.path,
                    password: pw,
                    secretKey: sk,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = "Exported \(count) item(s) to \(dst.lastPathComponent)"
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func saveArchiveNote(_ note: String) {
        guard let archURL = archiveURL else { return }
        isBusy = true
        let pw = activePassword
        let sk = activeSecretKey
        let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
        Task.detached {
            do {
                try setArchiveNote(
                    archivePath: archURL.path,
                    password: pw,
                    secretKey: sk,
                    note: trimmed.isEmpty ? nil : trimmed
                )
                await MainActor.run {
                    self.isBusy = false
                    self.statusMessage = trimmed.isEmpty ? "Archive note cleared" : "Archive note saved"
                    self.refresh()
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func rekeyCurrentArchive(
        cipher: FfiCipherSuite,
        password: String?,
        recipientKeys: [String],
        compressionLevel: Int32
    ) {
        guard let archURL = archiveURL else { return }
        isBusy = true
        progressFraction = 0
        progressLabel = "Updating encryption…"
        errorMessage = nil
        let token = VypCancelToken()
        activeCancelToken = token
        let bridge = ProgressBridge { done, total, label in
            Task { @MainActor in
                self.progressFraction = total > 0 ? Double(done) / Double(total) : nil
                self.progressLabel = "Updating \(label) (\(done)/\(total))"
            }
        }
        let curPw = activePassword
        let curSk = activeSecretKey
        let newPw = (password?.isEmpty == true) ? nil : password
        let cfg = FfiCreateConfig(
            cipherSuite: cipher,
            password: newPw,
            recipientPublicKeys: recipientKeys,
            compressionLevel: compressionLevel
        )
        Task.detached {
            do {
                try rekeyArchiveWithProgress(
                    archivePath: archURL.path,
                    currentPassword: curPw,
                    currentSecretKey: curSk,
                    newConfig: cfg,
                    cancelToken: token,
                    listener: bridge
                )
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.statusMessage = cipher == .none ? "Encryption removed" : "Encryption updated"
                    self.openArchive(url: archURL, password: newPw, secretKey: nil)
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.progressFraction = nil
                    self.activeCancelToken = nil
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }

    func checkForUpdates() {
        updateStatus = "Checking GitHub Releases…"
        updateNotes = ""
        updateDownloadURL = nil
        latestVersionTag = ""
        showUpdateSheet = true
        Task.detached {
            do {
                let apiURL = URL(string: "https://api.github.com/repos/bharadwajsanket/vyp-archiver/releases/latest")!
                var req = URLRequest(url: apiURL)
                req.setValue("VYP-macOS/3.5.4", forHTTPHeaderField: "User-Agent")
                let (data, resp) = try await URLSession.shared.data(for: req)
                if let http = resp as? HTTPURLResponse, http.statusCode == 404 {
                    await MainActor.run {
                        self.updateStatus = "No GitHub releases published yet (current: v3.5.4)."
                    }
                    return
                }
                guard let json = try JSONSerialization.jsonObject(with: data) as? [String: Any],
                      let tag = json["tag_name"] as? String else {
                    await MainActor.run { self.updateStatus = "Could not parse release metadata." }
                    return
                }
                let body = (json["body"] as? String) ?? ""
                let assets = (json["assets"] as? [[String: Any]]) ?? []
                let dmgAsset = assets.first { ($0["name"] as? String)?.hasSuffix(".dmg") == true }
                let dlStr = dmgAsset?["browser_download_url"] as? String
                await MainActor.run {
                    self.latestVersionTag = tag
                    self.updateNotes = body
                    self.updateDownloadURL = dlStr.flatMap { URL(string: $0) }
                    if tag.trimmingCharacters(in: CharacterSet(charactersIn: "vV")) == "3.5.4" {
                        self.updateStatus = "You are up to date (v3.5.4)."
                    } else {
                        self.updateStatus = "Update available: \(tag)"
                    }
                }
            } catch {
                await MainActor.run {
                    self.updateStatus = "Update check failed: \(error.localizedDescription)"
                }
            }
        }
    }

    func downloadAndOpenUpdate() {
        guard let url = updateDownloadURL else { return }
        updateStatus = "Downloading \(url.lastPathComponent)…"
        Task.detached {
            do {
                let (tmp, _) = try await URLSession.shared.download(from: url)
                let dst = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first!
                    .appendingPathComponent(url.lastPathComponent)
                try? FileManager.default.removeItem(at: dst)
                try FileManager.default.moveItem(at: tmp, to: dst)
                await MainActor.run {
                    self.updateStatus = "Downloaded to Downloads. Opening installer…"
                    NSWorkspace.shared.open(dst)
                }
            } catch {
                await MainActor.run {
                    self.updateStatus = "Download failed: \(error.localizedDescription)"
                }
            }
        }
    }

    func promptImportZip() {
        let openPanel = NSOpenPanel()
        openPanel.title = "Select ZIP Archive"
        openPanel.allowsMultipleSelection = false
        guard openPanel.runModal() == .OK, let src = openPanel.url else { return }

        let savePanel = NSSavePanel()
        savePanel.title = "Save as VYP Archive"
        savePanel.nameFieldStringValue = src.deletingPathExtension().lastPathComponent + ".vyp"
        guard savePanel.runModal() == .OK, let dst = savePanel.url else { return }

        isBusy = true
        errorMessage = nil
        let cfg = FfiCreateConfig(
            cipherSuite: .none,
            password: nil,
            recipientPublicKeys: [],
            compressionLevel: defaultCompressionLevel
        )
        Task.detached {
            do {
                let count = try importZip(zipPath: src.path, vypDestPath: dst.path, config: cfg)
                await MainActor.run {
                    self.isBusy = false
                    self.statusMessage = "Imported \(count) item(s) from ZIP"
                    self.openArchive(url: dst)
                }
            } catch {
                await MainActor.run {
                    self.isBusy = false
                    self.errorMessage = error.localizedDescription
                }
            }
        }
    }
}
