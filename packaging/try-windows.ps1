# SPDX-License-Identifier: AGPL-3.0-or-later
# Opens Unlist as somebody would who has just downloaded it, and takes a picture (window.png).
# Fails if no window appears or something was logged. Then tries the program for the terminal.
param([string]$Program, [string]$Terminal)
$ErrorActionPreference = "Stop"
$env:LOCALAPPDATA = Join-Path $env:RUNNER_TEMP "local"
$env:APPDATA = Join-Path $env:RUNNER_TEMP "roaming"
$unlist = Start-Process $Program -PassThru
Start-Sleep 15
$unlist.Refresh()
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$picture = New-Object System.Drawing.Bitmap $area.Width, $area.Height
[System.Drawing.Graphics]::FromImage($picture).CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
$picture.Save("$PWD/window.png")
Get-ChildItem $env:RUNNER_TEMP -Filter unlist-error-* | Get-Content
Get-ChildItem $env:TEMP -Filter unlist-error-* | Get-Content
if ($unlist.HasExited) { throw "Unlist ended with $($unlist.ExitCode)" }
"Window: $($unlist.MainWindowTitle)"
if ($unlist.MainWindowTitle -ne "Unlist") { throw "There is no window" }
Get-ChildItem $env:LOCALAPPDATA, $env:APPDATA -Recurse -Depth 3 | Select-Object FullName, Length | Format-Table -AutoSize
if (Test-Path "$Program.WebView2") { throw "The web view left files next to the program" }
$log = Get-Content "$env:LOCALAPPDATA/Unlist/data/unlist.log"
if ($log) { $log; throw "Something was logged" }
# A second one says so and ends.
$second = Start-Process $Program -PassThru
$null = $second.Handle # or the exit code is lost
if (-not $second.WaitForExit(15000)) { throw "A second Unlist did not stop" }
if ($second.ExitCode -ne 1) { throw "A second Unlist ended with $($second.ExitCode)" }
Get-ChildItem $env:TEMP -Filter unlist-error-* | Get-Content
$unlist.CloseMainWindow() | Out-Null
if (-not $unlist.WaitForExit(10000)) { throw "Unlist did not close" }
"Closed with $($unlist.ExitCode)"

# What the terminal prints, and that an assistant's program is answered over its pipes.
$version = & $Terminal --version
if ($version -notlike "Unlist *") { throw "unlist-cli --version printed '$version'" }
$hello = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{}}}'
$answer = $hello | & $Terminal mcp
if ($answer -notlike '*"serverInfo"*') { throw "unlist-cli mcp answered '$answer'" }
$env:UNLIST_PORT = "8123"
$server = Start-Process $Terminal serve -PassThru -RedirectStandardError server.txt -RedirectStandardOutput nothing.txt
Start-Sleep 5
$said = Get-Content server.txt -Raw
$server.Kill()
if ($said -notlike "*/setup/*") { throw "unlist-cli serve did not name the address to set it up: $said" }
"$version; the assistant and the server answer"
