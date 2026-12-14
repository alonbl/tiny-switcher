import Foundation

extension Message {
  static func testDecoding() throws {
    let decoder = JSONDecoder()
    for json in [
      #"{"command":"show","mode":"app_windows","generation":1,"selected":0,"entries":[]}"#,
      #"{"command":"hide"}"#,
      #"{"command":"resetpreviews"}"#,
      #"{"command":"permissions","input_monitoring_required":false}"#,
      #"{"command":"error","message":"Fixture error"}"#,
      #"{"command":"notice","message":"Fixture notice"}"#,
      #"{"command":"favicons","generation":1,"icons":[]}"#,
      #"{"command":"faviconaccess","available":false}"#,
    ] {
      _ = try decoder.decode(Message.self, from: Data(json.utf8))
    }
    for json in [
      #"{"command":"unknown"}"#,
      #"{"command":"show","mode":"unknown","generation":1,"selected":0,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","selected":0,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","generation":1,"selected":1,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","generation":0,"selected":0,"entries":[]}"#,
      #"{"command":"permissions","input_monitoring_required":null}"#,
      #"{"command":"error"}"#,
      #"{"command":"notice","message":null}"#,
      #"{"command":"favicons","generation":1}"#,
      #"{"command":"favicons","generation":0,"icons":[]}"#,
      #"{"command":"faviconaccess"}"#,
      #"{"command":"show","mode":"all_windows","generation":1,"selected":0,"entries":[{"pid":1,"window_id":1,"title":"A","app_name":"Test","minimized":false,"closed":false},{"pid":1,"window_id":1,"title":"B","app_name":"Test","minimized":false,"closed":false}]}"#,
    ] {
      var rejected = false
      do {
        _ = try decoder.decode(Message.self, from: Data(json.utf8))
      } catch is DecodingError {
        rejected = true
      } catch is UiError {
        rejected = true
      }
      guard rejected else { throw UiError("Invalid typed IPC accepted: \(json)") }
    }
  }
}
