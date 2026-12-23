// kino-dock-tile: draws the app icon picked in Settings on kino's place in the Dock while kino is
// closed. macOS loads this plug-in (NSDockTilePlugIn in packaging/Info.plist) into its own Dock
// helper for as long as kino is kept in the Dock; while kino runs, the app draws its own icon.
// The app file has the icon too, but the Dock can keep showing an old one until it restarts.
//
// The pick is the text "AppIcon" in the app's own preferences: the name of a picture in
// Contents/Resources/app-icons. crates/kino-platform/src/dock_icon.rs writes it.

import AppKit

@objc(KinoDockTile)
final class KinoDockTile: NSObject, NSDockTilePlugIn {
    private var tile: NSDockTile?

    /// The Dock calls this with the tile when it loads the plug-in, and with nil when it is done.
    func setDockTile(_ dockTile: NSDockTile?) {
        let center = DistributedNotificationCenter.default()
        center.removeObserver(self)
        tile = dockTile
        guard dockTile != nil, let app = appBundle, let id = app.bundleIdentifier else { return }
        center.addObserver(
            self, selector: #selector(pickChanged), name: Notification.Name("\(id).app-icon"),
            object: nil, suspensionBehavior: .deliverImmediately)
        draw()
    }

    @objc private func pickChanged(_: Notification) {
        DispatchQueue.main.async { self.draw() }
    }

    /// kino.app/Contents/PlugIns/kino-dock-tile.docktileplugin
    private var appBundle: Bundle? {
        var app = Bundle(for: KinoDockTile.self).bundleURL
        for _ in 0..<3 { app.deleteLastPathComponent() }
        return Bundle(url: app)
    }

    private func draw() {
        guard let tile else { return }
        // No picture means the icon of the app file, which is the default one.
        tile.contentView = picture().map { image in
            let view = NSImageView(frame: NSRect(origin: .zero, size: tile.size))
            view.imageScaling = .scaleProportionallyUpOrDown
            view.image = image
            return view
        }
        tile.display()
    }

    private func picture() -> NSImage? {
        guard let app = appBundle, let id = app.bundleIdentifier as CFString? else { return nil }
        CFPreferencesAppSynchronize(id)
        guard let pick = CFPreferencesCopyAppValue("AppIcon" as CFString, id) as? String,
            pick != "countdown",
            pick.allSatisfy({ $0.isASCII && ($0.isLetter || $0 == "-") }),
            let folder = app.resourceURL
        else { return nil }
        return NSImage(contentsOf: folder.appendingPathComponent("app-icons/\(pick).webp"))
    }
}
