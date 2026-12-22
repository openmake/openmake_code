param([Parameter(Mandatory)][string]$Case)
# (임시) 진짜 Electron 앱 0.1.11 위에 새 설치 파일을 깔아 본다. 다음 커밋에서 뺀다.
$ErrorActionPreference = 'Stop'
$old = (Get-Item llm/apps/desktop-windows/release/OpenMake-Companion-Setup-*.exe).FullName
$new = (Get-Item new/OpenMake-Companion-Setup-*.exe).FullName
$guid = '5dc6100b-cd5c-5d45-9e38-a58378a4b10d'
$data = "$env:APPDATA\OpenMake Companion"
$newExe = "$env:LOCALAPPDATA\OpenMake Code\OpenMake Code.exe"
$script:bad = 0
function Check($what, $ok) { if ($ok) { "  ok   $what" } else { "  실패 $what"; $script:bad++ } }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, Microsoft.VisualBasic
New-Item -ItemType Directory -Force shots | Out-Null
function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$PWD\shots\$name.png")
}
function Run($exe, $a) {
  $t = Get-Date; $p = Start-Process -PassThru $exe -ArgumentList $a; $null = $p.Handle
  $done = $p.WaitForExit(90000); $script:code = if ($done) { $p.ExitCode } else { 'timeout' }
  "  $(Split-Path -Leaf $exe) $a → 종료 $script:code, $([int]((Get-Date) - $t).TotalSeconds)초"
  # 끝난 뒤에도 남은 자식 — Start-Process -Wait 는 이것까지 기다린다
  if ($done) { Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq $p.Id -or $_.CommandLine -match 'old-uninstall|Un_|OpenMake-Companion-Setup' } | ForEach-Object { "    남음 [$($_.ProcessId) <- $($_.ParentProcessId)] $($_.Name) $($_.CommandLine)" } }
  if (-not $done) {
    Shot "$Case-timeout"
    Get-CimInstance Win32_Process | Where-Object CommandLine -match 'OpenMake|old-uninstall|Un_|nsis|ns.*\.tmp' | ForEach-Object { "    [$($_.ProcessId) <- $($_.ParentProcessId)] $($_.CommandLine)" }
    Get-Process | Where-Object MainWindowTitle | ForEach-Object { "    창: $($_.Id) $($_.ProcessName) '$($_.MainWindowTitle)'" }
    exit 1
  }
}
function Reg($scope) { if ($scope -eq 'currentuser') { 'HKCU:' } else { 'HKLM:' } }
function InstDir($scope) { (Get-ItemProperty "$(Reg $scope)\Software\$guid" -ErrorAction SilentlyContinue).InstallLocation }
function Kept { (Get-ChildItem $data -File | Where-Object Name -in 'settings.json', 'device-id', 'api-key.bin' | Sort-Object Name | ForEach-Object { "$($_.Name)=$((Get-FileHash $_.FullName).Hash)" }) -join ';' }
function InstallOld($scope, $running) {
  Run $old "/S /$scope"
  $script:dir = InstDir $scope
  Check "옛 앱이 깔렸다: $script:dir" ($script:dir -and (Test-Path "$script:dir\OpenMake Companion.exe"))
  if ($running) {
    Start-Process "$script:dir\OpenMake Companion.exe"; Start-Sleep 10
    Check "옛 앱이 돈다: $(@(Get-Process 'OpenMake Companion' -ErrorAction SilentlyContinue).Count)개" (Get-Process 'OpenMake Companion' -ErrorAction SilentlyContinue)
  }
}
function Gone($scope) {
  Check '옛 앱 프로세스 없음' (-not (Get-Process 'OpenMake Companion' -ErrorAction SilentlyContinue))
  Check '옛 앱 폴더 없음' (-not (Test-Path $script:dir))
  Check '옛 앱 레지스트리 없음' (-not (InstDir $scope) -and -not (Test-Path "$(Reg $scope)\Software\Microsoft\Windows\CurrentVersion\Uninstall\$guid"))
  $links = 'Programs', 'Desktop', 'CommonPrograms', 'CommonDesktopDirectory' | ForEach-Object { Join-Path ([Environment]::GetFolderPath($_)) 'OpenMake Companion.lnk' } | Where-Object { Test-Path $_ }
  Check "옛 바로 가기 없음 $links" (-not $links)
  Check '새 앱이 깔렸다' (Test-Path $newExe)
  Check '설정·기기 id·키 파일이 그대로다' ((Kept) -eq $script:before)
}

New-Item -ItemType Directory -Force $data | Out-Null
Set-Content "$data\settings.json" '{"server":"http://127.0.0.1:9","folders":["C:\\work"],"browserEnabled":false}' -NoNewline
Set-Content "$data\device-id" 'check-device' -NoNewline
[IO.File]::WriteAllBytes("$data\api-key.bin", [byte[]](1..64))
$script:before = Kept
"데이터: $script:before"


function Gui($scope) {
$gui = Start-Process -PassThru $new
foreach ($n in 1..30) {
  Start-Sleep 2
  Shot ('{0}-{1:d2}' -f $Case, $n)
  if ($gui.HasExited) { break }
  try { [Microsoft.VisualBasic.Interaction]::AppActivate($gui.Id); [System.Windows.Forms.SendKeys]::SendWait('{ENTER}') } catch { "  $n $($_.Exception.Message)" }
}
Check "설치 창이 끝났다($n 번째)" $gui.HasExited
Start-Sleep 5
Check '새 앱이 떴다' (Get-Process 'OpenMake Code' -ErrorAction SilentlyContinue)
  Gone $scope
}
switch ($Case) {
  'all-silent'   { InstallOld allusers $true; Run $new '/S'; Check '종료 0' ($code -eq 0); Gone allusers }
  'user-passive' { InstallOld currentuser $true; Run $new '/P'; Check '종료 0' ($code -eq 0); Gone currentuser }
  'all-passive'  { InstallOld allusers $true; Run $new '/P'; Check '종료 0' ($code -eq 0); Gone allusers }
  'again-passive' { Run $new '/S'; Run $new '/P /UPDATE'; Check '/P /UPDATE 종료 0' ($code -eq 0); Run $new '/P'; Check '/P 종료 0' ($code -eq 0) }
  { $_ -like 'seq-*' } {
    InstallOld currentuser $true; Run $new '/S'; Check '종료 0' ($code -eq 0); Gone currentuser
    InstallOld allusers $true; Run $new '/P'; Check '종료 0' ($code -eq 0); Gone allusers
  }
  'user-gui'     { InstallOld currentuser $true; Gui currentuser }
  'all-gui'      { InstallOld allusers $true; Gui allusers }
  'locked' {
    InstallOld currentuser $false
    $lock = [IO.File]::Open("$dir\resources\app.asar", 'Open', 'Read', 'None')
    Run $new '/S'
    Check '새 앱 설치는 성공' ($code -eq 0 -and (Test-Path $newExe))
    Check '옛 앱은 온전히 남는다' ((Test-Path "$dir\OpenMake Companion.exe") -and (Test-Path "$dir\Uninstall OpenMake Companion.exe") -and (InstDir currentuser))
    $lock.Close()
    Run $new '/S'; Check '다시 깔면 지운다' ($code -eq 0); Gone currentuser
    '-- 제거하고 옛 앱으로 되돌리기'
    Run "$env:LOCALAPPDATA\OpenMake Code\uninstall.exe" '/S'; Start-Sleep 5
    Check '새 앱이 제거됐다' (-not (Test-Path $newExe))
    Check '데이터는 남는다' ((Kept) -eq $script:before)
    InstallOld currentuser $true
    Check '되돌린 뒤에도 데이터가 그대로다' ((Kept) -eq $script:before)
  }
}
"실패 $script:bad"
exit $script:bad
