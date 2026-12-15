Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class ShuttleDpi {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
'@
[ShuttleDpi]::SetProcessDPIAware() | Out-Null
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
$script:lastApplied = ''
$script:lastSent = ''
$root = Join-Path $env:USERPROFILE 'Shuttle'
$outbox = Join-Path $root 'outbox'
New-Item -ItemType Directory -Force -Path $outbox | Out-Null
$toWin = Join-Path $root 'clip-to-windows.txt'
$toFed = Join-Path $root 'clip-to-fedora.txt'

function Sync-ShuttleClip {
  if (Test-Path -LiteralPath $toWin) {
    $text = [IO.File]::ReadAllText($toWin, [Text.UTF8Encoding]::new($false))
    if ($text.Length -gt 0 -and $text.Length -lt 500000 -and $text -ne $script:lastApplied) {
      Set-Clipboard -Value $text
      try { $script:lastApplied = [string](Get-Clipboard -Raw) } catch { $script:lastApplied = $text }
    }
    Remove-Item -LiteralPath $toWin -Force -ErrorAction SilentlyContinue
  }
  $current = ''
  try { $current = [string](Get-Clipboard -Raw) } catch { $current = '' }
  if ($null -eq $current) { $current = '' }
  if ($current.Length -gt 0 -and $current.Length -lt 500000 -and $current -ne $script:lastApplied -and $current -ne $script:lastSent) {
    $tmp = $toFed + '.tmp'
    [IO.File]::WriteAllText($tmp, $current, [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $tmp -Destination $toFed -Force
    $script:lastSent = $current
  }
}

$form = New-Object System.Windows.Forms.Form
$form.Text = '穿梭'
$form.FormBorderStyle = 'FixedToolWindow'
$form.TopMost = $true
$form.ShowInTaskbar = $false
$form.Size = New-Object System.Drawing.Size(210, 110)
$form.StartPosition = 'Manual'
$form.AllowDrop = $true
$form.Font = New-Object System.Drawing.Font('Microsoft YaHei UI', 10)
$area = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$side = '__SIDE__'
if ($side -eq 'right') { $x = $area.Right - $form.Width - 28 }
elseif ($side -eq 'left') { $x = $area.Left + 28 }
else { $x = $area.Left + [int](($area.Width - $form.Width) / 2) }
if ($side -eq 'top') { $y = $area.Top + 28 }
elseif ($side -eq 'bottom') { $y = $area.Bottom - $form.Height - 28 }
else { $y = $area.Top + [int](($area.Height - $form.Height) / 2) }
$form.Location = New-Object System.Drawing.Point([int]$x, [int]$y)
$label = New-Object System.Windows.Forms.Label
$label.Text = "拖到这里`n送到 Fedora"
$label.Dock = 'Fill'
$label.TextAlign = 'MiddleCenter'
$form.Controls.Add($label)
$form.Add_DragEnter({
  if ($_.Data.GetDataPresent([System.Windows.Forms.DataFormats]::FileDrop)) {
    $_.Effect = [System.Windows.Forms.DragDropEffects]::Copy
  }
})
$form.Add_DragDrop({
  foreach ($item in $_.Data.GetData([System.Windows.Forms.DataFormats]::FileDrop)) {
    Copy-Item -LiteralPath $item -Destination $outbox -Recurse -Force
  }
})
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 600
$timer.Add_Tick({ try { Sync-ShuttleClip } catch { } })
$timer.Start()
[void]$form.ShowDialog()
