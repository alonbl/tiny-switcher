import Foundation
import ServiceManagement

@MainActor
protocol LoginItemManaging: AnyObject {
  var status: SMAppService.Status { get }
  func register() throws
  func unregister() throws
  func openSettings()
}

extension LoginItemManaging {
  func disable() throws {
    switch status {
    // mainApp reports notFound when no login-item record has ever existed.
    case .notRegistered, .notFound: return
    case .enabled, .requiresApproval: try unregister()
    @unknown default: throw UiError("macOS returned an unknown login-item state.")
    }
    guard status == .notRegistered || status == .notFound else {
      throw UiError("macOS has not disabled launch at login.")
    }
  }
}

@MainActor
final class LoginItem: LoginItemManaging {
  var status: SMAppService.Status { SMAppService.mainApp.status }
  func register() throws { try SMAppService.mainApp.register() }
  func unregister() throws { try SMAppService.mainApp.unregister() }
  func openSettings() { SMAppService.openSystemSettingsLoginItems() }
}
