import SwiftUI
import AppKit
import Combine

enum CompressionPreset: Int32, CaseIterable, Identifiable {
    case fast = 1
    case balanced = 3
    case high = 9
    case ultra = 19

    var id: Int32 { rawValue }

    var label: String {
        switch self {
        case .fast: return "Fast"
        case .balanced: return "Balanced"
        case .high: return "High"
        case .ultra: return "Ultra (Smallest)"
        }
    }
}

final class CreateSheetState: ObservableObject {
    @Published var encrypt = true
    @Published var cipher: FfiCipherSuite = .xChaCha20Poly1305
    @Published var password = ""
    @Published var recipientPK = ""
    @Published var preset: CompressionPreset = .balanced
}

struct CreateArchiveSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var st = CreateSheetState()

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("New Archive")
                .font(.title2.weight(.semibold))
            if !vm.pendingServiceURLs.isEmpty {
                Text("Compressing \(vm.pendingServiceURLs.count) selected item(s) from Finder")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            Form {
                Toggle("Encrypt Archive", isOn: $st.encrypt)

                if st.encrypt {
                    Picker("Cipher Suite", selection: $st.cipher) {
                        Text("XChaCha20-Poly1305 (Recommended)").tag(FfiCipherSuite.xChaCha20Poly1305)
                        Text("AES-256-GCM").tag(FfiCipherSuite.aes256Gcm)
                    }

                    SecureField("Password", text: $st.password)
                    TextField("Recipient Public Key (optional, vyp3pk1:…)", text: $st.recipientPK)
                }

                Picker("Compression", selection: $st.preset) {
                    ForEach(CompressionPreset.allCases) { p in
                        Text(p.label).tag(p)
                    }
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) {
                    vm.pendingServiceURLs.removeAll()
                    dismiss()
                }
                Button("Create…") {
                    let panel = NSSavePanel()
                    panel.title = "Create VYP Archive"
                    panel.nameFieldStringValue = "Archive.vyp"
                    if panel.runModal() == .OK, let url = panel.url {
                        let recs = st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                            ? []
                            : [st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines)]
                        vm.createNewArchive(
                            at: url,
                            cipher: st.encrypt ? st.cipher : .none,
                            password: st.encrypt ? st.password : nil,
                            recipientKeys: recs,
                            compressionLevel: st.preset.rawValue
                        )
                        dismiss()
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(st.encrypt && st.password.isEmpty && st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(24)
        .frame(width: 480)
    }
}

final class UnlockSheetState: ObservableObject {
    @Published var password = ""
    @Published var secretKey = ""
}

struct UnlockSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var st = UnlockSheetState()

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Unlock Archive")
                .font(.title3.weight(.semibold))
            if let url = vm.pendingUnlockURL {
                Text(url.lastPathComponent)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            SecureField("Password", text: $st.password)
                .textFieldStyle(.roundedBorder)
            TextField("Or Recipient Secret Key (vyp3sk1:…)", text: $st.secretKey)
                .textFieldStyle(.roundedBorder)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) {
                    vm.pendingServiceURLs.removeAll()
                    dismiss()
                }
                Button("Unlock") {
                    if let url = vm.pendingUnlockURL {
                        vm.openArchive(
                            url: url,
                            password: st.password.isEmpty ? nil : st.password,
                            secretKey: st.secretKey.isEmpty ? nil : st.secretKey
                        )
                    }
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
                .disabled(st.password.isEmpty && st.secretKey.isEmpty)
            }
        }
        .padding(24)
        .frame(width: 420)
    }
}

final class QrSheetState: ObservableObject {
    @Published var lanServer: FfiLocalTransferServer?
    @Published var downloadCount: UInt64 = 0
    @Published var bytesSent: UInt64 = 0
    @Published var remainingSecs: UInt64 = 0
    @Published var qrError: String?
}

struct QrShareSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var st = QrSheetState()

    let pollTimer = Timer.publish(every: 0.8, on: .main, in: .common).autoconnect()

    var body: some View {
        VStack(spacing: 18) {
            Text("Share via Wi-Fi QR")
                .font(.title3.weight(.semibold))
                .onAppear { startLan() }
                .onDisappear { st.lanServer?.stop() }

            if let srv = st.lanServer {
                QrMatrixView(width: Int(srv.qrWidth()), modules: Array(srv.qrModules()))
                    .frame(width: 240, height: 240)
                    .padding(14)
                    .background(Color.white)
                    .clipShape(RoundedRectangle(cornerRadius: 14))

                Text("Scan with your phone camera (opens Web Portal) or VYP Android app on the same Wi-Fi.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)

                Text(srv.url())
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)

                HStack(spacing: 12) {
                    Button("Copy Link") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(srv.url(), forType: .string)
                    }
                    if st.downloadCount > 0 || st.bytesSent > 0 {
                        Label(
                            "Downloads: \(st.downloadCount) • \(ByteCountFormatter.string(fromByteCount: Int64(st.bytesSent), countStyle: .file))",
                            systemImage: "checkmark.circle.fill"
                        )
                        .foregroundStyle(.green)
                        .font(.callout)
                    } else {
                        Text("Active • Expires in \(max(1, st.remainingSecs / 60))m")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                }
            } else if let err = st.qrError {
                Text(err).foregroundStyle(.red)
            } else {
                ProgressView("Starting local Wi-Fi transfer…")
            }

            HStack {
                Spacer()
                Button("Done") {
                    st.lanServer?.stop()
                    dismiss()
                }
            }
        }
        .padding(24)
        .frame(width: 460)
        .onReceive(pollTimer) { _ in
            if let srv = st.lanServer {
                st.downloadCount = srv.downloadCount()
                st.bytesSent = srv.bytesSent()
                st.remainingSecs = srv.remainingSecs()
            }
        }
    }

    private func startLan() {
        guard let url = vm.archiveURL, st.lanServer == nil else { return }
        Task.detached {
            do {
                let srv = try FfiLocalTransferServer.start(archivePath: url.path)
                await MainActor.run { st.lanServer = srv }
            } catch {
                await MainActor.run { st.qrError = error.localizedDescription }
            }
        }
    }
}

struct QrMatrixView: View {
    let width: Int
    let modules: [UInt8]

    var body: some View {
        Canvas { context, size in
            guard width > 0 else { return }
            let cell = min(size.width, size.height) / CGFloat(width)
            for r in 0..<width {
                for c in 0..<width {
                    let idx = r * width + c
                    if idx < modules.count && modules[idx] == 1 {
                        let rect = CGRect(
                            x: CGFloat(c) * cell,
                            y: CGFloat(r) * cell,
                            width: ceil(cell),
                            height: ceil(cell)
                        )
                        context.fill(Path(rect), with: .color(.black))
                    }
                }
            }
        }
    }
}

final class KeypairSheetState: ObservableObject {
    @Published var keypair: FfiHybridKeypair?
}

struct KeypairSheet: View {
    @Environment(\.dismiss) private var dismiss
    @StateObject private var st = KeypairSheetState()

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Hybrid Post-Quantum Recipient Keys")
                .font(.title3.weight(.semibold))
            Text("X25519 + NIST FIPS 203 ML-KEM-1024")
                .font(.caption)
                .foregroundStyle(.secondary)

            if let kp = st.keypair {
                GroupBox("Public Key (Share with senders)") {
                    Text(kp.publicKey)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .lineLimit(3)
                }
                GroupBox("Secret Key (Keep private)") {
                    Text(kp.secretKey)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .lineLimit(3)
                }
                HStack {
                    Button("Copy Public Key") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(kp.publicKey, forType: .string)
                    }
                    Button("Copy Secret Key") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(kp.secretKey, forType: .string)
                    }
                }
            }

            HStack {
                Button("Generate New Keypair") {
                    st.keypair = try? generateRecipientKeypair()
                }
                .buttonStyle(.borderedProminent)
                Spacer()
                Button("Done") { dismiss() }
            }
        }
        .padding(24)
        .frame(width: 520)
        .onAppear {
            if st.keypair == nil {
                st.keypair = try? generateRecipientKeypair()
            }
        }
    }
}

struct PreferencesView: View {
    @ObservedObject var vm: ArchiveViewModel

    var body: some View {
        Form {
            Picker(
                "Default Compression",
                selection: Binding(
                    get: { CompressionPreset(rawValue: vm.defaultCompressionLevel) ?? .balanced },
                    set: { vm.defaultCompressionLevel = $0.rawValue }
                )
            ) {
                ForEach(CompressionPreset.allCases) { p in
                    Text(p.label).tag(p)
                }
            }
            Picker(
                "Existing File Policy",
                selection: Binding(
                    get: { vm.defaultOverwritePolicy },
                    set: { vm.defaultOverwritePolicy = $0 }
                )
            ) {
                Text("Fail (Protect existing files)").tag(FfiOverwritePolicy.fail)
                Text("Skip existing files").tag(FfiOverwritePolicy.skip)
                Text("Overwrite existing files").tag(FfiOverwritePolicy.overwrite)
            }
        }
        .formStyle(.grouped)
        .frame(width: 440, height: 180)
        .padding(20)
    }
}

struct RekeyArchiveSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var st = CreateSheetState()

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Protect / Change Encryption")
                .font(.title2.weight(.semibold))

            Form {
                Toggle("Encrypt Archive", isOn: $st.encrypt)

                if st.encrypt {
                    Picker("Cipher Suite", selection: $st.cipher) {
                        Text("XChaCha20-Poly1305 (Recommended)").tag(FfiCipherSuite.xChaCha20Poly1305)
                        Text("AES-256-GCM").tag(FfiCipherSuite.aes256Gcm)
                    }
                    SecureField("New Password", text: $st.password)
                    TextField("Recipient Public Key (optional, vyp3pk1:…)", text: $st.recipientPK)
                }

                Picker("Compression", selection: $st.preset) {
                    ForEach(CompressionPreset.allCases) { p in
                        Text(p.label).tag(p)
                    }
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                Button("Apply") {
                    let recs = st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        ? []
                        : [st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines)]
                    vm.rekeyCurrentArchive(
                        cipher: st.encrypt ? st.cipher : .none,
                        password: st.encrypt ? st.password : nil,
                        recipientKeys: recs,
                        compressionLevel: st.preset.rawValue
                    )
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
                .disabled(st.encrypt && st.password.isEmpty && st.recipientPK.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(24)
        .frame(width: 480)
    }
}

struct UpdateSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Software Update")
                .font(.title3.weight(.semibold))
            Text(vm.updateStatus)
                .font(.body)
            if !vm.updateNotes.isEmpty {
                ScrollView {
                    Text(vm.updateNotes)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 160)
            }
            HStack {
                Spacer()
                Button("Close") { dismiss() }
                if vm.updateDownloadURL != nil {
                    Button("Download Update") {
                        vm.downloadAndOpenUpdate()
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .padding(24)
        .frame(width: 440)
    }
}

final class OnboardingState: ObservableObject {
    @Published var step: Int = 0
}

struct OnboardingSheet: View {
    @ObservedObject var vm: ArchiveViewModel
    @StateObject private var state = OnboardingState()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dismiss) private var dismiss

    private var totalSteps: Int { vm.githubStarDismissed ? 2 : 3 }

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: 18) {
                if state.step == 0 {
                    welcomePage
                } else if state.step == 1 {
                    permissionsPage
                } else {
                    githubStarPage
                }
            }
            .padding(28)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.22), value: state.step)

            Divider().opacity(0.25)

            HStack {
                HStack(spacing: 6) {
                    ForEach(0..<totalSteps, id: \.self) { idx in
                        Circle()
                            .fill(idx == state.step ? Color.accentColor : Color.secondary.opacity(0.3))
                            .frame(width: 7, height: 7)
                    }
                }
                Spacer()
                if state.step > 0 {
                    Button("Back") {
                        state.step -= 1
                    }
                }
                if state.step < totalSteps - 1 {
                    Button("Continue") {
                        state.step += 1
                    }
                    .buttonStyle(.borderedProminent)
                } else if state.step == 1 {
                    Button("Get Started") {
                        vm.completeOnboarding(dismissStar: false)
                        dismiss()
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 14)
        }
        .frame(width: 520, height: 430)
    }

    private var welcomePage: some View {
        VStack(spacing: 16) {
            if let icon = NSApp.applicationIconImage {
                Image(nsImage: icon)
                    .resizable()
                    .interpolation(.high)
                    .frame(width: 76, height: 76)
                    .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .shadow(color: .black.opacity(0.22), radius: 10, y: 4)
            }
            Text("Welcome to VYP")
                .font(.title2.weight(.semibold))
            Text("A private place to pack, protect, store and share your files.")
                .font(.body)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)

            VStack(alignment: .leading, spacing: 12) {
                onboardingRow(icon: "doc.zipper", title: "How it works", detail: "Select files, create a VYP archive, optionally protect it with a password, and open or share it whenever needed.")
                onboardingRow(icon: "lock.shield", title: "Private by design", detail: "Your files stay on your device. VYP does not require an account or cloud upload.")
                onboardingRow(icon: "qrcode", title: "Effortless sharing", detail: "Share archives between devices using QR codes and local connections.")
            }
            .padding(.top, 6)
        }
    }

    private var permissionsPage: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Permissions & Setup")
                .font(.title2.weight(.semibold))
            Text("VYP only asks for access when you use a feature. Optional permissions never block core archiving.")
                .font(.callout)
                .foregroundStyle(.secondary)

            VStack(alignment: .leading, spacing: 12) {
                onboardingRow(icon: "folder", title: "Files & Folders (As Needed)", detail: "Granted automatically when you pick files in Open/Save dialogs or drop them into VYP.")
                onboardingRow(icon: "wifi", title: "Local Network (Optional)", detail: "Needed only when sharing or receiving archives over Wi-Fi QR codes. Manage anytime in System Settings → Privacy & Security → Local Network.")
                onboardingRow(icon: "cursorarrow.click.2", title: "Finder Quick Action (Optional)", detail: "Right-click files in Finder → Services → Compress to VYP. Enable in System Settings → Keyboard → Keyboard Shortcuts → Services if hidden.")
            }
            .padding(.top, 4)

            Button("Open Privacy Settings…") {
                if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy") {
                    NSWorkspace.shared.open(url)
                }
            }
            .buttonStyle(.link)
            .padding(.top, 4)
        }
    }

    private var githubStarPage: some View {
        VStack(spacing: 16) {
            Image(systemName: "star.circle.fill")
                .font(.system(size: 52))
                .foregroundStyle(.yellow)
                .padding(.top, 12)

            Text("Support VYP")
                .font(.title2.weight(.semibold))

            Text("If you find VYP useful, consider giving the project a star on GitHub. It really helps the project grow.")
                .font(.body)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 400)

            HStack(spacing: 12) {
                Button("Maybe Later") {
                    vm.completeOnboarding(dismissStar: true)
                    dismiss()
                }
                Button {
                    if let url = URL(string: "https://github.com/bharadwajsanket/vyp-archiver") {
                        NSWorkspace.shared.open(url)
                    }
                    vm.completeOnboarding(dismissStar: true)
                    dismiss()
                } label: {
                    Label("Star on GitHub", systemImage: "star.fill")
                }
                .buttonStyle(.borderedProminent)
            }
            .padding(.top, 8)
        }
    }

    private func onboardingRow(icon: String, title: String, detail: String) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: icon)
                .font(.title3)
                .foregroundStyle(Color.accentColor)
                .frame(width: 26, height: 26)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.subheadline.weight(.semibold))
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}
