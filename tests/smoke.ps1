# Runs the real program on a real Windows machine (administrator): merge on, use it, merge off.
param([string]$Exe = "target\release\Rawafed.exe")
$ErrorActionPreference = "Stop"
$dir = "$env:ProgramFiles\Rawafed\data"
# Files are written with the rights of the desktop, so there has to be one.
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer; Start-Sleep 5 }
$url = "https://speed.cloudflare.com/__down?bytes=20000000"
Remove-Item "$dir\window.txt" -ErrorAction SilentlyContinue
$p = Start-Process $Exe -PassThru
function Say($name, $ok) { if ($ok) { "ok    $name" } else { throw "FAIL  $name" } }
try {
  $raw = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Resolve-Path $Exe)))
  Say "needs nothing that isn't part of Windows" ($raw -notmatch "(?i)vcruntime140|msvcp140|api-ms-win-crt")
  for ($i = 0; $i -lt 60 -and -not (Test-Path "$dir\window.txt"); $i++) { Start-Sleep -Milliseconds 500 }
  $base, $key = (Get-Content "$dir\window.txt" -TotalCount 1).Trim() -split '/#'
  $h = @{ "x-key" = $key }
  function Api($path, $body) {
    if ($null -eq $body) { return Invoke-RestMethod "$base/api/$path" -Headers $h }
    Invoke-RestMethod "$base/api/$path" -Headers $h -Method Post -ContentType "application/json" -Body ($body | ConvertTo-Json)
  }
  Start-Sleep 6
  Say "its own window is up" ($null -ne (Get-Process Rawafed | Where-Object { $_.MainWindowTitle }))
  # Closed while it is still starting, a window must not come back in a browser.
  Get-Process Rawafed | Where-Object { $_.Id -ne $p.Id } | ForEach-Object { $_.CloseMainWindow() | Out-Null }
  Start-Sleep 3
  foreach ($n in 1..3) {
    Start-Process $Exe
    $w = $null
    for ($i = 0; $i -lt 1000 -and -not $w; $i++) {
      Start-Sleep -Milliseconds 5
      $w = Get-Process Rawafed | Where-Object { $_.Id -ne $p.Id -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
    }
    if (-not $w) { throw "FAIL  the window comes up again" }
    $w.CloseMainWindow() | Out-Null
    Start-Sleep 3
  }
  $browser = Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like "*--app=http://127.0.0.1:*" }
  Say "closed at once, it stays closed" ($null -eq $browser)
  for ($i = 0; $i -lt 20 -and -not @((Api state).lines | Where-Object ok).Count; $i++) { Start-Sleep 1 }
  Say "finds a network (after $i s)" ($i -lt 20)
  $r = Api run @{ on = $true }
  Say "merging starts ($($r.error))" ($null -eq $r.error)
  Start-Sleep 3
  Say "default route is taken" ($null -ne (Get-NetRoute -InterfaceAlias Rawafed -DestinationPrefix "0.0.0.0/1"))
  curl.exe -sS --fail -m 60 -o smoke.bin $url
  Say "a program downloads through it" ($LASTEXITCODE -eq 0 -and (Get-Item smoke.bin).Length -eq 20000000)
  Api download @{ url = $url; streams = 0 } | Out-Null
  for ($i = 0; $i -lt 120; $i++) { $d = @((Api state).downloads)[0]; if ($d.state.kind -in "done", "failed") { break }; Start-Sleep 1 }
  Say "a link downloads ($($d.state.kind) $($d.state.why))" ($d.state.kind -eq "done" -and $d.size -eq 20000000)
  $f = Join-Path (Api state).folder $d.name
  Say "it is marked as coming from the internet" ((Get-Content $f -Stream Zone.Identifier) -contains "ZoneId=3")
  $open = (Get-Acl $dir).Access | Where-Object { $_.IdentityReference -notmatch "SYSTEM|Administrators" -and "$($_.FileSystemRights)" -match "Write|Modify|FullControl" }
  Say "only administrators can write to its folder" ($null -eq $open)
  Say "it can start with Windows" ($null -eq (Api login @{ on = $true }).error)
  Api quit @{} | Out-Null
  Say "it quits" ($p.WaitForExit(15000))
  Start-Sleep 2
  Say "the route is given back" ($null -eq (Get-NetRoute -DestinationPrefix "0.0.0.0/1" -ErrorAction SilentlyContinue))
  curl.exe -sS --fail -m 30 -o smoke.bin $url
  Say "the network works afterwards" ($LASTEXITCODE -eq 0)
  $p = Start-Process $Exe -PassThru
  for ($i = 0; $i -lt 60 -and -not (Test-Path "$dir\window.txt"); $i++) { Start-Sleep -Milliseconds 500 }
  $base, $key = (Get-Content "$dir\window.txt" -TotalCount 1).Trim() -split '/#'
  $h = @{ "x-key" = $key }
  Api remove @{} | Out-Null
  Say "it removes itself" ($p.WaitForExit(20000))
  # The window uses a library from that folder, so the rest goes when it is closed.
  Get-Process Rawafed -ErrorAction SilentlyContinue | ForEach-Object { $_.CloseMainWindow() | Out-Null }
  for ($i = 0; $i -lt 30 -and (Test-Path "$env:ProgramFiles\Rawafed"); $i++) { Start-Sleep 1 }
  Say "  its folder is gone" (-not (Test-Path "$env:ProgramFiles\Rawafed"))
  for ($i = 0; $i -lt 30 -and (Test-Path "$env:LOCALAPPDATA\Rawafed"); $i++) { Start-Sleep 1 }
  Say "  so are the window's own files" (-not (Test-Path "$env:LOCALAPPDATA\Rawafed"))
  Say "  its start-up task is gone" ($null -eq (Get-ScheduledTask Rawafed -ErrorAction SilentlyContinue))
} finally {
  if (-not $p.HasExited) { $p.Kill() }
  Get-Content "$dir\log.txt", "$env:LOCALAPPDATA\Rawafed\window.log" -ErrorAction SilentlyContinue
}
