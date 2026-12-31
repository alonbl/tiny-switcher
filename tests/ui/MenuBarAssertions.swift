import AppKit
import ServiceManagement

extension SwitcherUI {
  func testPermissionReset() throws {
    var sent: [Data] = []
    var response = NSApplication.ModalResponse.alertFirstButtonReturn
    var confirmations = 0
    let bar = MenuBarController(
      capture: FixtureCapture(), loginItem: FixtureLoginItem(), pasteboard: .general,
      openURL: { _ in false }, output: ResponseOutput(write: { sent.append($0) }),
      confirmReset: { alert in
        confirmations += 1
        guard alert.buttons.count == 2, alert.buttons[0].keyEquivalent == "\r",
          !alert.buttons[0].hasDestructiveAction, alert.buttons[1].hasDestructiveAction,
          alert.buttons[1].keyEquivalent.isEmpty
        else { return .abort }
        return response
      }, onNotice: { _ in })
    guard let menu = bar.status.menu,
      let item = menu.item(withTitle: "Remove All Permissions...")
    else { throw UiError("Permission reset is missing from the menu") }
    menu.performActionForItem(at: menu.index(of: item))
    guard confirmations == 1, sent.isEmpty, bar.notice.isHidden else {
      throw UiError("Cancelling permission removal changed the app")
    }
    response = .alertSecondButtonReturn
    menu.performActionForItem(at: menu.index(of: item))
    guard confirmations == 2, sent == [Data("RESET_PERMISSIONS\n".utf8)] else {
      throw UiError("Permission removal did not require explicit confirmation")
    }
  }

  func testProjectPage() throws {
    var opened: [URL] = []
    var succeeds = true
    let ui = SwitcherUI(
      capture: FixtureCapture(),
      openURL: { url in
        opened.append(url)
        return succeeds
      })
    guard let menu = ui.menuBar.status.menu,
      let item = menu.item(withTitle: "Project on GitHub..."), item.isEnabled
    else { throw UiError("Project page is not available in the menu") }
    menu.performActionForItem(at: menu.index(of: item))
    guard opened.map(\.absoluteString) == ["https://github.com/alonbl/tiny-switcher"] else {
      throw UiError("Project menu action did not open the repository URL")
    }
    succeeds = false
    menu.performActionForItem(at: menu.index(of: item))
    guard ui.menuBar.notice.toolTip == "Cannot open the GitHub project page." else {
      throw UiError("Project page failure was not reported")
    }
  }

  func testStatusTooltipLifecycle() throws {
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { _ in })
    defer { ui.overlay.hide() }
    guard let button = ui.menuBar.status.button else {
      throw UiError("Menu-bar button is missing")
    }
    let entry = Entry(
      pid: getpid(), windowID: 1, title: "Fixture", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    let message = "Fixture focus confirmation failed"
    for generation: UInt64 in 1...2 {
      for command in [
        Message.prepare(mode: .allWindows, selected: 0, entries: [entry], generation: generation),
        .show(mode: .allWindows, selected: 0, entries: [entry], generation: generation),
      ] {
        ui.receive(command)
        guard button.toolTip == nil, ui.menuBar.notice.isHidden else {
          throw UiError("Preparing or showing the switcher armed a menu-bar tooltip")
        }
      }
      for command in [Message.notice(message), .error(message)] {
        ui.receive(command)
        guard button.toolTip == nil, !ui.menuBar.notice.isHidden,
          ui.menuBar.notice.title == message, ui.menuBar.notice.toolTip == message
        else {
          throw UiError("Notice created a menu-bar tooltip or lost its menu message")
        }
      }
      guard !ui.overlay.panel.isVisible else { throw UiError("Error left the overlay visible") }
      ui.receive(.hide)
      guard button.toolTip == nil, ui.menuBar.notice.isHidden,
        button.accessibilityLabel() == "tiny-switcher"
      else {
        throw UiError("Dismissal armed a tooltip or lost the accessible menu-bar name")
      }
    }
  }

  func testCopyVersionInformation() async throws {
    let pasteboard = NSPasteboard.withUniqueName()
    defer { pasteboard.releaseGlobally() }
    guard pasteboard.setString("<p>Previous clipboard contents</p>", forType: .html) else {
      throw UiError("Cannot prepare the version clipboard fixture")
    }
    let ui = SwitcherUI(capture: FixtureCapture(), pasteboard: pasteboard)
    guard let menu = ui.menuBar.status.menu,
      let item = menu.item(withTitle: ui.menuBar.versionDescription), item.isEnabled,
      item.image != nil, menu.item(withTitle: "Copy Version Information") == nil,
      ui.menuBar.notice.isHidden
    else { throw UiError("Version row is not the copy action with an inline icon") }
    menu.performActionForItem(at: menu.index(of: item))
    guard pasteboard.string(forType: .string) == menu.items.first?.title,
      pasteboard.string(forType: .html) == nil,
      ui.menuBar.notice.toolTip == "Version information copied.", !ui.menuBar.notice.isHidden
    else { throw UiError("Menu action did not copy the displayed version as plain text") }
    guard let firstDismissal = ui.menuBar.noticeDismissalTask else {
      throw UiError("Copy confirmation has no timeout")
    }
    menu.performActionForItem(at: menu.index(of: item))
    await firstDismissal.value
    guard !ui.menuBar.notice.isHidden, let dismissal = ui.menuBar.noticeDismissalTask else {
      throw UiError("An earlier copy timeout cleared a newer confirmation")
    }
    await dismissal.value
    guard ui.menuBar.notice.isHidden, ui.menuBar.notice.toolTip == nil,
      ui.menuBar.status.button?.toolTip == nil,
      pasteboard.string(forType: .string) == ui.menuBar.versionDescription
    else { throw UiError("Copy confirmation did not expire or cleared the copied text") }
    menu.performActionForItem(at: menu.index(of: item))
    guard let retiredDismissal = ui.menuBar.noticeDismissalTask else {
      throw UiError("Repeated copy confirmation has no timeout")
    }
    ui.menuBar.showNotice("Fixture permission notice")
    await retiredDismissal.value
    guard !ui.menuBar.notice.isHidden, ui.menuBar.notice.toolTip == "Fixture permission notice"
    else {
      throw UiError("Copy timeout cleared a newer permission notice")
    }
    ui.overlay.hide()
  }

  func testPermissionMenu() throws {
    guard menuBar.inputPermission.isHidden else {
      throw UiError("Input Monitoring is shown before the core reports it is required")
    }
    for (control, listen, required) in [
      (false, false, false), (true, false, true), (true, true, false), (false, false, false),
    ] {
      receive(
        .permissions(
          accessibility: control, listenAccess: listen, inputMonitoringRequired: required))
      receive(.hide)
      guard menuBar.controlPermission.state == (control ? .on : .off),
        menuBar.inputPermission.state == (listen ? .on : .off),
        menuBar.inputPermission.isHidden == !(required || listen), !overlay.panel.isVisible
      else {
        throw UiError("Permission checkmarks or Input Monitoring visibility are stale")
      }
    }
    do {
      _ = try JSONDecoder().decode(
        Message.self, from: Data(#"{"command":"permissions"}"#.utf8))
      throw UiError("Missing permission state accepted")
    } catch DecodingError.keyNotFound {
    }
  }

  func testPreviewPermissionRequest() async throws {
    let fixture = FixtureCapture()
    fixture.allowed = false
    var settings: [URL] = []
    var openedBeforeRequestCompleted = false
    let ui = SwitcherUI(
      capture: fixture,
      openURL: { url in
        openedBeforeRequestCompleted =
          openedBeforeRequestCompleted || !fixture.accessRequestCompleted
        settings.append(url)
        return true
      }, responseOutput: { _ in })
    ui.menuBar.enablePreviews()
    ui.menuBar.enablePreviews()
    await ui.menuBar.previewPermissionTask?.value
    guard fixture.accessRequests == 1, settings.count == 1,
      settings[0].query == "Privacy_ScreenCapture", !openedBeforeRequestCompleted,
      ui.menuBar.notice.toolTip?.contains("then restart") == true
    else { throw UiError("Preview settings opened before a single completed access request") }

    fixture.accessRequestFails = true
    ui.menuBar.enablePreviews()
    await ui.menuBar.previewPermissionTask?.value
    guard settings.count == 2, !openedBeforeRequestCompleted,
      ui.menuBar.notice.toolTip?.contains("Fixture Screen Recording denied") == true
    else { throw UiError("Denied preview access was hidden or prevented opening settings") }

    fixture.accessRequestFails = false
    fixture.allowed = true
    ui.menuBar.enablePreviews()
    await ui.menuBar.previewPermissionTask?.value
    guard settings.count == 3, fixture.requests.isEmpty, ui.menuBar.previewPermission.state == .on,
      ui.menuBar.notice.toolTip == "Screen Recording access is available."
    else { throw UiError("Preview permission setup captured content or misreported access") }
    fixture.allowed = false
    ui.menuBar.menuWillOpen(NSMenu())
    guard ui.menuBar.previewPermission.state == .off, fixture.accessRequests == 3 else {
      throw UiError("Opening the menu did not reflect revoked screen access without prompting")
    }
  }

  func testLoginItem() throws {
    let fixture = FixtureLoginItem()
    try fixture.disable()
    let ui = SwitcherUI(capture: FixtureCapture(), loginItem: fixture, responseOutput: { _ in })
    guard fixture.registrations == 0, fixture.removals == 0,
      ui.menuBar.launchAtLogin.state == .off, ui.menuBar.loginSettings.isHidden
    else { throw UiError("Launch at login was changed without opting in") }
    ui.menuBar.toggleLaunchAtLogin()
    guard fixture.registrations == 1, ui.menuBar.launchAtLogin.state == .on,
      ui.menuBar.loginSettings.isHidden
    else {
      throw UiError("Opting in did not enable launch at login")
    }
    fixture.fail = true
    ui.menuBar.toggleLaunchAtLogin()
    guard ui.menuBar.launchAtLogin.state == .on,
      ui.menuBar.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed unregistration was presented as success") }
    fixture.fail = false
    ui.menuBar.toggleLaunchAtLogin()
    guard fixture.removals == 1, ui.menuBar.launchAtLogin.state == .off else {
      throw UiError("Opting out did not disable launch at login")
    }
    fixture.registrationStatus = .requiresApproval
    ui.menuBar.toggleLaunchAtLogin()
    guard ui.menuBar.launchAtLogin.state == .mixed, fixture.settingsOpened == 1,
      !ui.menuBar.loginSettings.isHidden
    else {
      throw UiError("Pending approval was presented as enabled")
    }
    ui.menuBar.toggleLaunchAtLogin()
    guard ui.menuBar.launchAtLogin.state == .off, fixture.removals == 2,
      ui.menuBar.loginSettings.isHidden
    else {
      throw UiError("Pending login registration could not be disabled")
    }
    fixture.fail = true
    ui.menuBar.toggleLaunchAtLogin()
    guard ui.menuBar.launchAtLogin.state == .off,
      ui.menuBar.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed registration was presented as success") }
    fixture.status = .requiresApproval
    ui.menuBar.menuWillOpen(NSMenu())
    guard ui.menuBar.launchAtLogin.state == .mixed, !ui.menuBar.loginSettings.isHidden else {
      throw UiError("Menu did not expose settings for external pending approval")
    }
    fixture.status = .enabled
    ui.menuBar.menuWillOpen(NSMenu())
    guard ui.menuBar.launchAtLogin.state == .on, ui.menuBar.loginSettings.isHidden else {
      throw UiError("Menu did not reflect an external login-item change")
    }
    fixture.status = .notFound
    ui.menuBar.menuWillOpen(NSMenu())
    guard ui.menuBar.launchAtLogin.isEnabled, ui.menuBar.launchAtLogin.state == .off,
      ui.menuBar.loginSettings.isHidden
    else {
      throw UiError("Missing login-item registration prevented opting in")
    }
    fixture.fail = false
    fixture.registrationStatus = .enabled
    ui.menuBar.toggleLaunchAtLogin()
    guard ui.menuBar.launchAtLogin.state == .on else {
      throw UiError("First login-item registration failed")
    }
    fixture.status = .notFound
    fixture.fail = true
    try fixture.disable()
    guard fixture.removals == 2 else {
      throw UiError("Cleanup tried to unregister a nonexistent login item")
    }
    fixture.status = .enabled
    fixture.fail = false
    fixture.refuseRemoval = true
    do {
      try fixture.disable()
      throw UiError("Unconfirmed login-item removal was accepted")
    } catch let error as UiError
      where error.description == "macOS has not disabled launch at login."
    {}
  }
}
