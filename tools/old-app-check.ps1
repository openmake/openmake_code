# (임시) 진짜 Electron 앱 0.1.11 위에 새 설치 파일을 깔아 본다. 다음 커밋에서 뺀다.
$ErrorActionPreference = 'Stop'
$old = (Get-Item llm/apps/desktop-windows/release/OpenMake-Companion-Setup-*.exe).FullName
$new = (Get-Item new/OpenMake-Companion-Setup-*.exe).FullName
$guid = '5dc6100b-cd5c-5d45-9e38-a58378a4b10d'
$data = "$env:APPDATA\OpenMake Companion"
$newExe = "$env:LOCALAPPDATA\OpenMake Code\OpenMake Code.exe"
$script:bad = 0
function Check($what, $ok) { if ($ok) { "  ok   $what" } else { "  실패 $what"; $script:bad++ } }
function Run($exe, $a) { $t = Get-Date; $p = Start-Process -Wait -PassThru $exe -ArgumentList $a; "  $(Split-Path -Leaf $exe) $a → 종료 $($p.ExitCode), $([int]((Get-Date) - $t).TotalSeconds)초"; $script:code = $p.ExitCode }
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

'== 1. 나만 설치 + 도는 중, 조용히'
InstallOld currentuser $true; Run $new '/S'; Check '종료 0' ($code -eq 0); Gone currentuser

'== 2. 모든 사용자 설치 + 도는 중, 진행 막대만(/P)'
InstallOld allusers $true; Run $new '/P'; Check '종료 0' ($code -eq 0); Gone allusers

'== 3. 옛 앱의 파일이 잠겨 지울 수 없음'
InstallOld currentuser $false
$lock = [IO.File]::Open("$dir\resources\app.asar", 'Open', 'Read', 'None')
Run $new '/S'
Check '새 앱 설치는 성공' ($code -eq 0 -and (Test-Path $newExe))
Check '옛 앱은 온전히 남는다' ((Test-Path "$dir\OpenMake Companion.exe") -and (Test-Path "$dir\Uninstall OpenMake Companion.exe") -and (InstDir currentuser))
$lock.Close()
Run $new '/S'; Check '다시 깔면 지운다' ($code -eq 0); Gone currentuser

'== 4. 옛 앱 없음 — 다시 깔기, 제거, 옛 앱으로 되돌리기'
Run $new '/S'; Check '종료 0' ($code -eq 0)
Run "$env:LOCALAPPDATA\OpenMake Code\uninstall.exe" '/S'; Start-Sleep 5
Check '새 앱이 제거됐다' (-not (Test-Path $newExe))
Check '데이터는 남는다' ((Kept) -eq $script:before)
InstallOld currentuser $true
Check '되돌린 뒤에도 데이터가 그대로다' ((Kept) -eq $script:before)

'== 5. 창으로 — Electron 업데이터처럼 인자 없이 띄우고 Enter 만 누른다'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, Microsoft.VisualBasic
New-Item -ItemType Directory -Force shots | Out-Null
$gui = Start-Process -PassThru $new
foreach ($n in 1..30) {
  Start-Sleep 2
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$PWD\shots\$('{0:d2}' -f $n).png")
  if ($gui.HasExited) { break }
  try { [Microsoft.VisualBasic.Interaction]::AppActivate($gui.Id); [System.Windows.Forms.SendKeys]::SendWait('{ENTER}') } catch { "  $n $($_.Exception.Message)" }
}
Check "설치 창이 끝났다($n 번째)" $gui.HasExited
Start-Sleep 5
Check '새 앱이 떴다' (Get-Process 'OpenMake Code' -ErrorAction SilentlyContinue)
Gone currentuser
"실패 $script:bad"
exit $script:bad
