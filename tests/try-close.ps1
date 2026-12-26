# Only for finding out: closes the window right after it came up. A browser must not open in its place.
param([string]$Exe)
$ErrorActionPreference = "Stop"
$dir = "$env:ProgramFiles\Rawafed\data"
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer; Start-Sleep 5 }
function InBrowser { @(Get-CimInstance Win32_Process -Filter "Name='msedge.exe' or Name='chrome.exe'" | Where-Object { $_.CommandLine -like "*--app=http://127.0.0.1:*" }) }
$p = Start-Process $Exe -PassThru
for ($i = 0; $i -lt 300 -and -not (Test-Path "$dir\window.txt"); $i++) { Start-Sleep -Milliseconds 100 }
Start-Sleep 6
Get-Process Rawafed | Where-Object MainWindowTitle | ForEach-Object { $_.CloseMainWindow() | Out-Null }
Start-Sleep 3
"window.log: $(Get-Content "$env:LOCALAPPDATA\Rawafed\window.log" -ErrorAction SilentlyContinue)"
"before: $((InBrowser).Count) browsers"
$bad = 0; $n = 0
foreach ($wait in 0, 0, 0, 20, 50, 100, 150, 200, 300, 400, 600, 800, 1000, 2000) {
  $n++
  Start-Process $Exe
  $w = $null
  for ($i = 0; $i -lt 1000 -and -not $w; $i++) { $w = Get-Process Rawafed | Where-Object { $_.Id -ne $p.Id -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1; if (-not $w) { Start-Sleep -Milliseconds 5 } }
  Start-Sleep -Milliseconds $wait
  $c = $w.CloseMainWindow()
  Start-Sleep 5
  $b = InBrowser
  if ($b.Count) { $bad++ }
  "closed after $wait ms ($c): browsers $($b.Count), log: $(Get-Content "$env:LOCALAPPDATA\Rawafed\window.log" -ErrorAction SilentlyContinue)"
  Get-Process msedge -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep 1
}
"a browser opened in $bad of $n"
$p.Kill()
