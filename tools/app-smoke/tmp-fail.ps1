param([int]$AppPid, [string]$Out, [string]$Tag)
$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
try {
  $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$Out\$Tag.png")
} catch { "screen: $_" }
$cdb = 'C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe'
if (Test-Path $cdb) {
  $dir = Split-Path (Get-Process -Id $AppPid).Path
  $env:_NT_SYMBOL_PATH = "$dir;srv*C:\sym*https://msdl.microsoft.com/download/symbols"
  & $cdb -pv -p $AppPid -c '.lines; .reload /f omk-app.exe; ~0kn 80; ~*kn 40; q' > "$Out\$Tag.stacks.txt" 2>&1
  "stacks: $((Get-Item "$Out\$Tag.stacks.txt").Length)"
} else {
  rundll32.exe C:\Windows\System32\comsvcs.dll, MiniDump $AppPid "$Out\$Tag.dmp" full
  Start-Sleep 5
  "dump: $((Get-Item "$Out\$Tag.dmp" -ErrorAction SilentlyContinue).Length)"
}
Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe' or Name='MicrosoftEdgeUpdate.exe' or Name='omk-app.exe'" | ForEach-Object { "$($_.CreationDate.ToString('HH:mm:ss.fff')) $($_.ProcessId) <- $($_.ParentProcessId) $($_.CommandLine.Substring(0, [Math]::Min(300, $_.CommandLine.Length)))" }
