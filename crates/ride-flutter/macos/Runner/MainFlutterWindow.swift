import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  private var windowChannel: FlutterMethodChannel?

  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    let windowFrame = self.frame
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)

    RegisterGeneratedPlugins(registry: flutterViewController)

    windowChannel = FlutterMethodChannel(
      name: "ride/window",
      binaryMessenger: flutterViewController.engine.binaryMessenger
    )
    // The lights reappear while the exit transition runs; tell the bar before
    // that happens so it can mask them straight away.
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(fullscreenWillExit),
      name: NSWindow.willExitFullScreenNotification,
      object: self
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(fullscreenDidExit),
      name: NSWindow.didExitFullScreenNotification,
      object: self
    )
    NotificationCenter.default.addObserver(
      self,
      selector: #selector(fullscreenWillEnter),
      name: NSWindow.willEnterFullScreenNotification,
      object: self
    )

    super.awakeFromNib()
  }

  @objc private func fullscreenWillExit(_ notification: Notification) {
    windowChannel?.invokeMethod("fullscreenWillExit", arguments: nil)
  }

  @objc private func fullscreenDidExit(_ notification: Notification) {
    windowChannel?.invokeMethod("fullscreenDidExit", arguments: nil)
  }

  @objc private func fullscreenWillEnter(_ notification: Notification) {
    windowChannel?.invokeMethod("fullscreenWillEnter", arguments: nil)
  }
}
