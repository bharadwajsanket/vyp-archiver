import SwiftUI
import AppKit

final class VypAppDelegate: NSObject, NSApplicationDelegate {
    weak var viewModel: ArchiveViewModel?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.servicesProvider = self
        NSUpdateDynamicServices()
    }

    func applicationWillTerminate(_ notification: Notification) {
        Task { @MainActor in
            viewModel?.cleanupTempFiles()
        }
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        guard let first = urls.first else { return }
        Task { @MainActor in
            viewModel?.openArchive(url: first)
        }
    }

    @objc func compressToVyp(
        _ pboard: NSPasteboard,
        userData: String?,
        error: AutoreleasingUnsafeMutablePointer<NSString?>
    ) {
        guard let items = pboard.readObjects(forClasses: [NSURL.self], options: nil) as? [URL],
              !items.isEmpty else {
            return
        }
        Task { @MainActor in
            NSApp.activate(ignoringOtherApps: true)
            viewModel?.pendingServiceURLs = items
            viewModel?.showCreateSheet = true
        }
    }
}

@main
struct VYPApp: App {
    @NSApplicationDelegateAdaptor(VypAppDelegate.self) private var appDelegate
    @StateObject private var vm = ArchiveViewModel()

    var body: some Scene {
        Window("VYP", id: "main") {
            ContentView(vm: vm)
                .onAppear {
                    appDelegate.viewModel = vm
                }
                .onOpenURL { url in
                    vm.openArchive(url: url)
                }
        }
        .windowStyle(.automatic)
        .windowToolbarStyle(.unified(showsTitle: true))
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Archive…") {
                    vm.showCreateSheet = true
                }
                .keyboardShortcut("n", modifiers: .command)

                Button("Open Archive…") {
                    vm.promptOpenArchive()
                }
                .keyboardShortcut("o", modifiers: .command)
            }

            CommandMenu("Archive") {
                Button("Add Files…") {
                    vm.promptAddFiles(folders: false)
                }
                .keyboardShortcut("a", modifiers: [.command, .shift])
                .disabled(vm.archiveURL == nil)

                Button("Extract All…") {
                    vm.promptExtract(onlySelected: false)
                }
                .keyboardShortcut("e", modifiers: .command)
                .disabled(vm.archiveURL == nil)

                Button("Quick Look") {
                    vm.quickLookSelected()
                }
                .keyboardShortcut(.space, modifiers: [])
                .disabled(vm.selectedEntryIDs.isEmpty)

                Button("Archive Details") {
                    vm.showInfoPopover.toggle()
                }
                .keyboardShortcut("i", modifiers: .command)
                .disabled(vm.archiveURL == nil)

                Button("Verify Integrity") {
                    vm.verifyCurrentArchive()
                }
                .keyboardShortcut("v", modifiers: [.command, .shift])
                .disabled(vm.archiveURL == nil)

                Button("Find in Archive") {
                    vm.focusSearchTrigger += 1
                }
                .keyboardShortcut("f", modifiers: .command)
                .disabled(vm.archiveURL == nil)

                Button("Select All Items") {
                    vm.selectedEntryIDs = Set(vm.filteredEntries.map(\.entryId))
                }
                .keyboardShortcut("a", modifiers: .command)
                .disabled(vm.archiveURL == nil)

                Divider()

                Button("QR Share / Receive…") {
                    vm.showQrSheet = true
                }
                .keyboardShortcut("q", modifiers: [.command, .shift])

                Button("Import Legacy VYP2…") {
                    vm.promptImportVyp2()
                }

                Button("Recipient Keys…") {
                    vm.showKeypairSheet = true
                }
            }

            CommandGroup(replacing: .help) {
                Button("VYP Welcome Guide…") {
                    vm.showOnboarding = true
                }
            }
        }

        Settings {
            PreferencesView(vm: vm)
        }
    }
}
