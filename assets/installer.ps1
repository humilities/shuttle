#Requires -RunAsAdministrator
$ErrorActionPreference = 'Stop'
Write-Host '穿梭：正在配置这台 Windows'

function Install-OpenSSHPortable {
  $dest = 'C:\Program Files\OpenSSH'
  $zip = Join-Path $env:TEMP 'OpenSSH-Win64.zip'
  $url = 'https://github.com/PowerShell/Win32-OpenSSH/releases/download/10.4.0.0p1-Preview/OpenSSH-Win64.zip'
  Write-Host '系统更新装不了组件，改为下载独立的 OpenSSH'
  Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
  if (Test-Path -LiteralPath $dest) {
    $running = Get-Service -Name sshd -ErrorAction SilentlyContinue
    if ($running) { Stop-Service sshd -Force -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $dest -Recurse -Force
  }
  New-Item -ItemType Directory -Force -Path $dest | Out-Null
  Expand-Archive -LiteralPath $zip -DestinationPath $dest -Force
  $installer = Get-ChildItem -Path $dest -Filter 'install-sshd.ps1' -Recurse | Select-Object -First 1
  if (-not $installer) { throw '压缩包里没有 install-sshd.ps1' }
  $sshHome = $installer.Directory.FullName
  & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File $installer.FullName
  if ($sshHome -ne $dest) {
    $env:Path = $sshHome + ';' + $env:Path
  }
}

$sshd = Get-Service -Name sshd -ErrorAction SilentlyContinue
if (-not $sshd) {
  $fromCapability = $false
  try {
    $cap = Get-WindowsCapability -Online -ErrorAction Stop | Where-Object { $_.Name -like 'OpenSSH.Server*' } | Select-Object -First 1
    if ($cap -and $cap.State -eq 'Installed') {
      $fromCapability = $true
    } elseif ($cap) {
      Write-Host '尝试从系统组件安装 OpenSSH'
      Add-WindowsCapability -Online -Name $cap.Name -ErrorAction Stop | Out-Null
      $fromCapability = $true
    }
  } catch {
    Write-Host ('系统组件被拒绝，跳过 Windows 更新: ' + $_.Exception.Message)
  }
  if (-not $fromCapability) {
    Install-OpenSSHPortable
  }
}
Set-Service -Name sshd -StartupType Automatic
Start-Service sshd

function Ensure-Rule([string]$Name, [string]$Proto, [int]$Port) {
  $existing = Get-NetFirewallRule -Name $Name -ErrorAction SilentlyContinue
  if (-not $existing) {
    New-NetFirewallRule -Name $Name -DisplayName $Name -Enabled True -Direction Inbound -Protocol $Proto -Action Allow -LocalPort $Port | Out-Null
  } else {
    Set-NetFirewallRule -Name $Name -Enabled True -Action Allow | Out-Null
  }
}
try {
  Ensure-Rule 'Shuttle-SSH' TCP 22
  Ensure-Rule 'Shuttle-LanMouse' UDP 4242
} catch {
  Write-Host ('防火墙规则没能写上，SSH 装好后如果连不上，要在 Windows 防火墙里手动放行 TCP 22 和 UDP 4242: ' + $_.Exception.Message)
}

$pub = '__PUBKEY__'
function Add-KeyLine([string]$Path, [string]$Line) {
  $dir = Split-Path -Parent $Path
  if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
  $existing = ''
  if (Test-Path -LiteralPath $Path) { $existing = [IO.File]::ReadAllText($Path) }
  if ($existing.Contains($Line)) { return }
  if ($existing.Length -gt 0 -and -not $existing.EndsWith("`n")) { $existing += "`n" }
  [IO.File]::WriteAllText($Path, $existing + $Line + "`n", [Text.Encoding]::ASCII)
}
$ak = Join-Path $env:USERPROFILE '.ssh\authorized_keys'
Add-KeyLine $ak $pub
icacls $ak /inheritance:r /grant:r ($env:USERNAME + ':F') | Out-Null
$adm = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
Add-KeyLine $adm $pub
icacls $adm /inheritance:r /grant:r '*S-1-5-32-544:F' /grant:r '*S-1-5-18:F' | Out-Null

$root = Join-Path $env:USERPROFILE 'Shuttle'
foreach ($dir in @($root, (Join-Path $root 'from-fedora'), (Join-Path $root 'outbox'))) {
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
}

$tool = Join-Path $env:LOCALAPPDATA 'Shuttle\lan-mouse'
New-Item -ItemType Directory -Force -Path $tool | Out-Null
$zip = Join-Path $tool 'lan-mouse.zip'
Write-Host '正在下载 Lan Mouse'
Invoke-WebRequest -UseBasicParsing -Uri '__LAN_URL__' -OutFile $zip
Expand-Archive -Path $zip -DestinationPath $tool -Force
$found = Get-ChildItem -Path $tool -Filter 'lan-mouse.exe' -Recurse | Select-Object -First 1
if (-not $found) { throw '压缩包里没有 lan-mouse.exe' }

$cfgDir = Join-Path $env:APPDATA 'lan-mouse'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
$cfg = Join-Path $cfgDir 'config.toml'
$block = @"
__BEGIN__
[[clients]]
position = "__FEDORA_SIDE__"
hostname = "fedora"
activate_on_startup = true
ips = ["__FEDORA_IP__"]
port = 4242
__END__
"@
if (Test-Path -LiteralPath $cfg) {
  $text = [IO.File]::ReadAllText($cfg)
  $i = $text.IndexOf('__BEGIN__')
  $j = $text.IndexOf('__END__')
  if ($i -ge 0 -and $j -gt $i) {
    $endMark = '__END__'
    $text = $text.Substring(0, $i) + $block + $text.Substring($j + $endMark.Length)
  } else {
    if (-not $text.EndsWith("`n")) { $text += "`r`n" }
    $text += $block
  }
} else {
  $text = "release_bind = [" + '"KeyA", "KeyS", "KeyD", "KeyF"' + "]`r`nport = 4242`r`n`r`n[authorized_fingerprints]`r`n`r`n" + $block
}
[IO.File]::WriteAllText($cfg, $text)

$dropFile = Join-Path $env:LOCALAPPDATA 'Shuttle\drop.ps1'
[IO.File]::WriteAllBytes($dropFile, [Convert]::FromBase64String('__DROP_B64__'))

$startup = [Environment]::GetFolderPath('Startup')
$shell = New-Object -ComObject WScript.Shell
$mouseLink = $shell.CreateShortcut((Join-Path $startup 'Shuttle Lan Mouse.lnk'))
$mouseLink.TargetPath = $found.FullName
$mouseLink.WorkingDirectory = $found.DirectoryName
$mouseLink.Save()
$dropLink = $shell.CreateShortcut((Join-Path $startup 'Shuttle Drop.lnk'))
$dropLink.TargetPath = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
$dropLink.Arguments = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$dropFile`""
$dropLink.Save()

Start-Process -FilePath $found.FullName
Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile','-WindowStyle','Hidden','-ExecutionPolicy','Bypass','-File',$dropFile

Write-Host ''
Write-Host '安装完成。'
Write-Host ("SSH 用户名: " + $env:USERNAME)
Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' } | ForEach-Object {
  Write-Host ("本机 IP: " + $_.IPAddress)
}
Write-Host '请在弹出的 Lan Mouse 里，对 Fedora 点一次 Authorize。'
Write-Host '然后回到 Fedora 的穿梭，填上面的用户名，点连接。'
Read-Host '按回车关闭'
