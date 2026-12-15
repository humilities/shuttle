$ErrorActionPreference = 'Stop'
$pub = '__PUBKEY__'
function Add-KeyLine([string]$Path, [string]$Line) {
  $dir = Split-Path -Parent $Path
  if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
  $existing = ''
  if (Test-Path -LiteralPath $Path) {
    $existing = [IO.File]::ReadAllText($Path)
  }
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
Write-Output 'shuttle-key-installed'
