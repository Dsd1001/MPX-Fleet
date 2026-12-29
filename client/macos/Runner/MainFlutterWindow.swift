import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    let windowFrame = self.frame
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)

    RegisterGeneratedPlugins(registry: flutterViewController)

    super.awakeFromNib()
  }
  // Hidden once it has loaded, because Flutter does not start for a window
  // that never appears. The app shows it, unless started with --hidden.
  private var hiddenAtLaunch = false
  override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
    super.order(place, relativeTo: otherWin)
    if !hiddenAtLaunch {
      hiddenAtLaunch = true
      setIsVisible(false)
    }
  }
}
