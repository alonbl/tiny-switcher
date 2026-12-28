import Foundation

extension Message {
  static func testDecoding() throws {
    let decoder = JSONDecoder()
    for json in [
      #"{"command":"show","mode":"app_windows","generation":1,"selected":0,"entries":[]}"#,
      #"{"command":"prepare","mode":"all_windows","generation":1,"selected":0,"entries":[]}"#,
      #"{"command":"hide"}"#,
      #"{"command":"resetpreviews"}"#,
      #"{"command":"permissions","input_monitoring_required":false}"#,
      #"{"command":"error","message":"Fixture error"}"#,
      #"{"command":"notice","message":"Fixture notice"}"#,
      #"{"command":"pages","generation":2,"pages":[{"pid":1,"window_id":10,"page_id":42},{"pid":1,"window_id":11,"page_id":null}]}"#,
      #"{"command":"favicons","generation":1,"icons":[]}"#,
      #"{"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"page_id":1,"data":"AQID","status":"Firefox page favicon"}]}"#,
      #"{"command":"faviconaccess","available":false}"#,
    ] {
      _ = try decoder.decode(Message.self, from: Data(json.utf8))
    }
    for json in [
      #"{"command":"unknown"}"#,
      #"{"command":"prepare","mode":"all_windows","selected":0,"entries":[]}"#,
      #"{"command":"prepare","mode":"all_windows","generation":0,"selected":0,"entries":[]}"#,
      #"{"command":"prepare","mode":"all_windows","generation":1,"selected":1,"entries":[]}"#,
      #"{"command":"show","mode":"unknown","generation":1,"selected":0,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","selected":0,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","generation":1,"selected":1,"entries":[]}"#,
      #"{"command":"show","mode":"all_windows","generation":1,"selected":1,"entries":[{"pid":1,"window_id":1,"title":"A","app_name":"Test","minimized":false,"closed":false}]}"#,
      #"{"command":"show","mode":"all_windows","generation":0,"selected":0,"entries":[]}"#,
      #"{"command":"permissions","input_monitoring_required":null}"#,
      #"{"command":"error"}"#,
      #"{"command":"notice","message":null}"#,
      #"{"command":"pages","generation":0,"pages":[]}"#,
      #"{"command":"pages","generation":2,"pages":[{"pid":1,"window_id":10,"page_id":0}]}"#,
      #"{"command":"pages","generation":2,"pages":[{"pid":1,"window_id":10,"page_id":1},{"pid":1,"window_id":10,"page_id":2}]}"#,
      #"{"command":"favicons","generation":1}"#,
      #"{"command":"favicons","generation":0,"icons":[]}"#,
      #"{"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"page_id":0,"status":""}]}"#,
      #"{"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"data":"AQID","status":""}]}"#,
      #"{"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"page_id":1,"data":"invalid base64","status":""}]}"#,
      #"{"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"page_id":1,"data":"","status":""}]}"#,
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
    for count in [256 * 1024, 256 * 1024 + 1] {
      let encoded = Data(repeating: 1, count: count).base64EncodedString()
      let json = """
        {"command":"favicons","generation":1,"icons":[{"pid":1,"window_id":2,"page_id":1,"data":"\(encoded)","status":""}]}
        """
      var accepted = false
      do {
        let message = try decoder.decode(Message.self, from: Data(json.utf8))
        guard case .favicons(_, let icons) = message, icons.first?.data?.count == count else {
          throw UiError("Inline favicon bytes changed during decoding")
        }
        accepted = true
      } catch let error as UiError where error.description == "Invalid favicon response" {}
      guard accepted == (count == 256 * 1024) else {
        throw UiError("Inline favicon size limit was not enforced")
      }
    }
  }
}
