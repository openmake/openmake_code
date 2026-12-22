# 임시 — wry·webview2-com 사본에 기록을 넣는다: 완료 콜백이 GetMessageA 안에서 왔는지, 메시지 처리 중에 왔는지.
import glob, os, shutil, sys
dst = sys.argv[1]
src = glob.glob(os.path.join(os.environ['USERPROFILE'], '.cargo', 'registry', 'src', '*'))[0]
def edit(p, pairs):
    t = open(p, encoding='utf8').read()
    for a, b in pairs:
        assert t.count(a) == 1, (p, t.count(a), a)
        t = t.replace(a, b)
    open(p, 'w', encoding='utf8').write(t)
for d, s in (('webview2-com', 'webview2-com-0.39.1'), ('wry', 'wry-0.58.2')):
    shutil.copytree(os.path.join(src, s), os.path.join(dst, d))
edit(os.path.join(dst, 'webview2-com', 'src', 'lib.rs'), [
 ('pub fn wait_with_pump<T>(rx: mpsc::Receiver<T>) -> Result<T> {', '''pub static PHASE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn wv_log(what: &str) {
    use std::sync::atomic::Ordering::SeqCst;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 10_000_000;
    let phase = ["outside", "GetMessage", "Dispatch"][PHASE.load(SeqCst) as usize];
    println!("WV {ms} {what} in={phase} last=0x{:x} thread={:?}", LAST.load(SeqCst), std::thread::current().name());
}
pub fn wait_with_pump<T>(rx: mpsc::Receiver<T>) -> Result<T> {
    use std::sync::atomic::Ordering::SeqCst;
    wv_log("wait begin");
    let mut n = 0u32;'''),
 ('            return Ok(result);', '            PHASE.store(0, SeqCst); wv_log(&format!("wait end after {n} messages"));\n            return Ok(result);'),
 ('            match WindowsAndMessaging::GetMessageA(&mut msg, None, 0, 0).0 {', '            PHASE.store(1, SeqCst);\n            let got = WindowsAndMessaging::GetMessageA(&mut msg, None, 0, 0).0;\n            PHASE.store(2, SeqCst); LAST.store(msg.message, SeqCst); n += 1;\n            match got {'),
])
edit(os.path.join(dst, 'wry', 'src', 'webview2', 'mod.rs'), [
 ('          move |error_code, environment| {\n', '          move |error_code, environment| {\n            webview2_com::wv_log("ENV handler");\n'),
 ('      move |error_code, controller| {\n', '      move |error_code, controller| {\n        webview2_com::wv_log("CONTROLLER handler");\n'),
])
