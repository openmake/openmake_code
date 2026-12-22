// 임시 — 러너에서 사람 손을 대신한다. 표준 입력 한 줄에 명령 하나, 답도 한 줄.
import AppKit
import ApplicationServices
setvbuf(stdout, nil, _IONBF, 0)
let pid = pid_t(CommandLine.arguments[1])!
let target = AXUIElementCreateApplication(pid)
func attr(_ e: AXUIElement, _ n: String) -> AnyObject? { var v: AnyObject?; return AXUIElementCopyAttributeValue(e, n as CFString, &v) == .success ? v : nil }
func find(_ e: AXUIElement, _ d: Int, _ f: (AXUIElement) -> Bool) -> AXUIElement? {
  if f(e) { return e }
  if d > 25 { return nil }
  for c in (attr(e, "AXChildren") as? [AXUIElement]) ?? [] { if let g = find(c, d + 1, f) { return g } }
  return nil
}
func nap(_ ms: Int) { usleep(UInt32(ms) * 1000) }
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let win = NSWindow(contentRect: NSRect(x: 40, y: 40, width: 300, height: 120), styleMask: [.titled], backing: .buffered, defer: false)
let text = NSTextView(frame: NSRect(x: 0, y: 0, width: 300, height: 120))
win.contentView = text
func main<T>(_ f: @escaping () -> T) -> T { DispatchQueue.main.sync(execute: f) }
func front() -> pid_t { main { NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0 } }
Thread.detachNewThread {
  while let l = readLine() {
    let a = l.split(separator: " ", maxSplits: 3).map(String.init)
    switch a[0] {
    case "trusted": print(AXIsProcessTrusted())
    case "front":
      main { text.string = ""; win.makeKeyAndOrderFront(nil); win.makeFirstResponder(text); app.activate(ignoringOtherApps: true) }
      for _ in 0..<50 where front() != getpid() { nap(20) }
      print(front() == getpid() ? "손" : "다른 앱")
    case "who": let p = front(); print(p == pid ? "앱" : p == getpid() ? "손" : "다른 앱")
    case "text": print(main { text.string }.replacingOccurrences(of: "\n", with: "\\n") + "|")
    case "key": // <mac> <win> <횟수>
      let code = CGKeyCode(a[1])!, n = Int(a[3])!
      for i in 0..<n { let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true)!; if i > 0 { e.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }; e.post(tap: .cghidEventTap); nap(i == 0 && n > 1 ? 400 : 40) }
      CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false)!.post(tap: .cghidEventTap); print("ok")
    case "close":
      let b = find(target, 0) { attr($0, "AXSubrole") as? String == "AXCloseButton" }
      guard let b else { print("none"); continue }
      for i in 0..<Int(a[1])! { if i > 0 { nap(Int(a[2])!) }; AXUIElementPerformAction(b, "AXPress" as CFString) }
      print("ok")
    case "press":
      let want = a[1...].joined(separator: " ")
      var b: AXUIElement?
      for _ in 0..<15 where b == nil { b = find(target, 0) { attr($0, "AXRole") as? String == "AXButton" && attr($0, "AXTitle") as? String == want }; if b == nil { nap(200) } }
      print(b.map { AXUIElementPerformAction($0, "AXPress" as CFString) == .success ? "ok" : "fail" } ?? "none")
    default: print("?")
    }
  }
  exit(0)
}
app.run()
