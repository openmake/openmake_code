# 임시 — 러너에서 사람 손을 대신한다. 표준 입력 한 줄에 명령 하나, 답도 한 줄.
param([int]$TargetPid)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @'
using System; using System.Text; using System.Threading; using System.Windows.Forms; using System.Runtime.InteropServices;
public static class Hand {
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr h);
  [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr x);
  delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(Each f, IntPtr l);
  static Form form; static TextBox box;
  public static void Start() {
    var up = new ManualResetEvent(false);
    var t = new Thread(() => { form = new Form { Text = "hand", Width = 320, Height = 160, StartPosition = FormStartPosition.Manual }; box = new TextBox { Multiline = true, Dock = DockStyle.Fill, AcceptsReturn = true }; form.Controls.Add(box); form.Shown += (s, e) => up.Set(); Application.Run(form); });
    t.SetApartmentState(ApartmentState.STA); t.IsBackground = true; t.Start(); up.WaitOne(10000);
  }
  public static uint Front() { uint p; GetWindowThreadProcessId(GetForegroundWindow(), out p); return p; }
  public static bool Take() {
    uint me = (uint)System.Diagnostics.Process.GetCurrentProcess().Id;
    form.Invoke((Action)(() => { box.Text = ""; }));
    for (int i = 0; i < 25 && Front() != me; i++) { keybd_event(0x12, 0, 0, UIntPtr.Zero); keybd_event(0x12, 0, 2, UIntPtr.Zero); form.Invoke((Action)(() => { SetForegroundWindow(form.Handle); form.Activate(); box.Focus(); })); Thread.Sleep(40); }
    return Front() == me;
  }
  public static string Text() { return (string)form.Invoke((Func<string>)(() => box.Text)); }
  public static void Key(byte vk, int n) { for (int i = 0; i < n; i++) { keybd_event(vk, 0, 0, UIntPtr.Zero); Thread.Sleep(i == 0 && n > 1 ? 400 : 40); } keybd_event(vk, 0, 2, UIntPtr.Zero); }
  public static bool Close(uint pid, int n, int gap) {
    IntPtr hit = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h) && GetWindowTextLength(h) > 0) { hit = h; return false; } return true; }, IntPtr.Zero);
    if (hit == IntPtr.Zero) return false;
    for (int i = 0; i < n; i++) { if (i > 0) Thread.Sleep(gap); PostMessage(hit, 0x10, IntPtr.Zero, IntPtr.Zero); }
    return true;
  }
}
'@
[Hand]::Start()
$UiaEl = [Windows.Automation.AutomationElement]
while ($null -ne ($l = [Console]::In.ReadLine())) {
  $a = $l.Split(' ', 4)
  $r = switch ($a[0]) {
    'trusted' { 'True' }
    'front' { if ([Hand]::Take()) { '손' } else { '다른 앱' } }
    'who' { $p = [Hand]::Front(); if ($p -eq $TargetPid) { '앱' } elseif ($p -eq $PID) { '손' } else { "다른 앱 $((Get-Process -Id $p -ErrorAction SilentlyContinue).Name)" } }
    'text' { [Hand]::Text().Replace("`r`n", '\n') + '|' }
    'key' { [Hand]::Key([byte][int]$a[2], [int]$a[3]); 'ok' }
    'close' { if ([Hand]::Close($TargetPid, [int]$a[1], [int]$a[2])) { 'ok' } else { 'none' } }
    'press' {
      $want = $l.Substring(6); $b = $null
      $name = New-Object Windows.Automation.PropertyCondition($UiaEl::NameProperty, $want)
      $mine = New-Object Windows.Automation.PropertyCondition($UiaEl::ProcessIdProperty, $TargetPid)
      for ($i = 0; $i -lt 15 -and -not $b; $i++) {
        foreach ($w in $UiaEl::RootElement.FindAll('Children', $mine)) { $b = $w.FindFirst('Descendants', $name); if ($b) { break } }
        if (-not $b) { Start-Sleep -Milliseconds 200 }
      }
      if ($b) { try { $b.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke(); 'ok' } catch { "fail $_" } } else { 'none' }
    }
    default { '?' }
  }
  [Console]::Out.WriteLine($r); [Console]::Out.Flush()
}
