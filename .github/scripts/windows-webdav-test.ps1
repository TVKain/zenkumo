# Windows' own WebDAV client against an Instance (#74). Explorer's "Map
# network drive" and \\host@port\ paths go through the WebClient service
# (the WebDAV mini-redirector), and so does `net use`, so this is what
# Explorer sends.
#
#   windows-webdav-test.ps1 -Server 172.17.0.1 -Port 7884 -User NAME -AppPassword SECRET
#
# Runs in Windows PowerShell 5.1, as on a fresh Windows install.
param([string]$Server = '127.0.0.1', [int]$Port, [string]$User, [string]$AppPassword)
$ErrorActionPreference = 'Stop'

function Step($s) { Write-Host "--- $(Get-Date -Format HH:mm:ss) $s" }
function Fail($s) { Write-Host "FAILED: $s"; exit 1 }

# The SHA-256 of a file as the Instance holds it. Read over HTTP rather
# than through W:, whose reads the WebClient service may answer from its
# own cache.
$auth = 'Basic ' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("${User}:$AppPassword"))
function ServerHash($rel) {
  $url = "http://${Server}:$Port/dav" + (($rel -split '\\' | ForEach-Object { [Uri]::EscapeDataString($_) }) -join '/')
  $out = Join-Path $env:TEMP 'dav-fetched'
  try {
    Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 -Uri $url -Headers @{ Authorization = $auth } -OutFile $out
  } catch {
    return "not on the Instance: $($_.Exception.Message)"
  }
  (Get-FileHash $out).Hash
}

Step "the WebClient service, as Windows has it: Basic auth only over HTTPS"
$params = 'HKLM:\SYSTEM\CurrentControlSet\Services\WebClient\Parameters'
if (-not (Get-Service WebClient -ErrorAction SilentlyContinue)) {
  Fail "no WebClient service: the WebDAV Redirector is not installed"
}
# (Not New-Item -Force: on an existing key that empties it, ServiceDll and all.)
if (-not (Test-Path $params)) { New-Item -Path $params | Out-Null }
function StartWebClient {
  Set-Service WebClient -StartupType Manual
  try {
    # The WebDAV mini-redirector the service runs on.
    sc.exe start MRxDAV | Out-Null
    Restart-Service WebClient -Force
  } catch {
    Write-Host $_
    sc.exe qc WebClient
    sc.exe query WebClient
    sc.exe qc MRxDAV
    sc.exe query MRxDAV
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Service Control Manager' } -MaxEvents 15 |
      Format-List TimeCreated, Message
    Fail "the WebClient service did not start"
  }
}
Set-ItemProperty -Path $params -Name BasicAuthLevel -Value 1 -Type DWord
StartWebClient

Step "so the desktop app's net use to plain HTTP fails with what it tells apart (#181)"
# As src/mount.rs runs it; cmd keeps net's stderr from stopping the script.
$said = cmd /c "net use * http://${Server}:$Port/dav/ $AppPassword /user:$User /persistent:no 2>&1" | Out-String
$code = $LASTEXITCODE
Write-Host $said
if ($code -eq 0) { Fail "net use over plain HTTP worked with BasicAuthLevel 1" }
# The codes refused_plain_http in src/mount.rs looks for.
if (-not ($said -match '\b(67|53|1244)\b')) { Fail "net use failed, but not with error 67, 53 or 1244" }

Step "the WebClient service, allowed Basic auth over plain HTTP to this machine"
# As the desktop app tells the user to (mount::ALLOW_BASIC_AUTH); the test
# Instance is behind no TLS.
Set-ItemProperty -Path $params -Name BasicAuthLevel -Value 2 -Type DWord
# Files bigger than the 50 MB default.
Set-ItemProperty -Path $params -Name FileSizeLimitInBytes -Value 0xffffffff -Type DWord
StartWebClient

Step "mapped as Explorer maps a drive"
net use W: "\\$Server@$Port\dav" /user:$User $AppPassword /persistent:no
if ($LASTEXITCODE -ne 0) { Fail "net use" }
Get-ChildItem W:\ | Out-Null

Step "a folder tree is copied in, and reads back byte-identical"
$src = Join-Path $env:TEMP 'dav-src'
New-Item -ItemType Directory -Force "$src\docs\deeper", "$src\empty" | Out-Null
$utf8 = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText("$src\docs\hello.txt", 'hello explorer', $utf8)
[IO.File]::WriteAllText("$src\docs\naïve café.txt", 'ünïcødé', $utf8)
$big = New-Object byte[] (20MB + 99)
(New-Object Random 74).NextBytes($big)
[IO.File]::WriteAllBytes("$src\docs\deeper\big.bin", $big)
if ((Get-ChildItem -Recurse -File $src).Count -ne 3) {
  Get-ChildItem -Recurse -Force $src | Select-Object FullName, Length | Format-Table -AutoSize | Out-String | Write-Host
  Fail "the files to copy were not all made"
}
Copy-Item -Recurse $src W:\tree
$bad = 0
foreach ($f in Get-ChildItem -Recurse -File $src) {
  $rel = $f.FullName.Substring($src.Length)
  $want = (Get-FileHash $f.FullName).Hash
  $got = ServerHash "\tree$rel"
  Write-Host "$rel  copied $want  on the Instance $got"
  if ($got -ne $want) { $bad++ }
}
if ($bad) {
  Write-Host "copied from:"; Get-ChildItem -Recurse -Force $src | Select-Object FullName, Length | Format-Table -AutoSize
  Write-Host "W: shows:"; Get-ChildItem -Recurse -Force W:\tree | Select-Object FullName, Length | Format-Table -AutoSize
  Fail "$bad file(s) not stored as copied"
}
if (-not (Test-Path W:\tree\empty)) { Fail "the empty folder is missing" }

Step "a file is changed in place, renamed and deleted"
[IO.File]::AppendAllText('W:\tree\docs\hello.txt', ' appended', $utf8)
$appended = [IO.File]::ReadAllText('W:\tree\docs\hello.txt')
$want = 'hello explorer appended'
$wantHash = (Get-FileHash -InputStream ([IO.MemoryStream]::new($utf8.GetBytes($want)))).Hash
$serverHash = ServerHash '\tree\docs\hello.txt'
if (($appended -ne $want) -or ($serverHash -ne $wantHash)) {
  Write-Host "through W: '$appended' ($((Get-Item W:\tree\docs\hello.txt).Length) bytes)"
  Write-Host "on the Instance: $serverHash, want $wantHash"
  Start-Sleep 10
  Write-Host "on the Instance 10s later: $(ServerHash '\tree\docs\hello.txt')"
  Fail "append"
}
Rename-Item W:\tree\docs\hello.txt hi.txt
Move-Item W:\tree\docs\hi.txt W:\tree\hi.txt
if (Test-Path W:\tree\docs\hello.txt) { Fail "the renamed file is still there" }
Remove-Item W:\tree\hi.txt
Remove-Item -Recurse W:\tree\empty
if ((Test-Path W:\tree\hi.txt) -or (Test-Path W:\tree\empty)) { Fail "delete" }

Step "after mapping it again, everything is as it was left"
net use W: /delete /y | Out-Null
net use W: "\\$Server@$Port\dav" /user:$User $AppPassword /persistent:no
if ($LASTEXITCODE -ne 0) { Fail "net use, again" }
if ((ServerHash '\tree\docs\deeper\big.bin') -ne (Get-FileHash "$src\docs\deeper\big.bin").Hash) {
  Fail "big.bin after mapping again"
}
if (Test-Path W:\tree\hi.txt) { Fail "a deleted file came back" }
Write-Host "what Windows left on the drive:"
Get-ChildItem -Recurse -Force W:\tree | Select-Object FullName, Length | Format-Table -AutoSize
net use W: /delete /y | Out-Null
Write-Host "Windows WebDAV test passed"
