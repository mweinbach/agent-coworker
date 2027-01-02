# Installs Cowork Blood on this computer as a person would, and takes it away again.
#   pwsh try-installer.ps1 -Setup SETUP.EXE -Version 2027.1.2 [-Shots FOLDER]
# For a computer that is thrown away afterwards: it replaces and removes a Cowork Blood that is installed already.
param([Parameter(Mandatory)][string]$Setup, [Parameter(Mandatory)][string]$Version, [string]$Shots = "")
$ErrorActionPreference = "Stop"
$app = Join-Path $env:LOCALAPPDATA "Programs\Cowork Blood"
$listed = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\CoworkBlood"
$menu = Join-Path ([Environment]::GetFolderPath("Programs")) "Cowork Blood.lnk"
$work = Join-Path ([IO.Path]::GetTempPath()) "try-installer-$PID"
New-Item -ItemType Directory $work | Out-Null

function Check([bool]$Right, [string]$What) { if (-not $Right) { throw "Not so: $What" }; Write-Host "ok  $What" }
function Wait([scriptblock]$Until, [int]$Seconds = 60) {
  for ($i = 0; $i -lt $Seconds * 2; $i++) { if (& $Until) { return $true }; Start-Sleep -Milliseconds 500 }
  return $false
}
# /D has to be the last option and takes no quotes, so this gives the options as they are.
function Install([string]$Options = "/S") { (Start-Process $Setup -ArgumentList $Options -Wait -PassThru).ExitCode }
function Listed { (Get-ItemProperty $listed).DisplayVersion }
function Take-Picture([string]$Name) {
  if ($Shots -eq "") { return }
  Add-Type -AssemblyName System.Windows.Forms, System.Drawing
  $area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
  $image = [Drawing.Bitmap]::new($area.Width, $area.Height)
  [Drawing.Graphics]::FromImage($image).CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
  New-Item -ItemType Directory -Force $Shots | Out-Null
  $image.Save((Join-Path $Shots "$Name.png"))
}

# A folder with someone's files is refused, and nothing in it changes.
$theirs = Join-Path $work "Their files"
New-Item -ItemType Directory $theirs | Out-Null
Set-Content (Join-Path $theirs "notes.txt") "mine"
Check ((Install "/S /D=$theirs") -eq 2) "a folder with other files is refused"
Check ((Get-ChildItem $theirs).Name -eq "notes.txt") "and stays as it was"

if ($Shots -ne "") {
  $wizard = Start-Process $Setup -PassThru
  Start-Sleep 6
  Take-Picture "setup"
  $wizard | Stop-Process -Force
  $wizard.WaitForExit()
}
Check ((Install) -eq 0) "installs without a question"
foreach ($file in "cowork-desktop.exe", "cowork-server.exe", "cowork.exe", "vcruntime140.dll", "cowork-package.json", "icon.ico", "uninstall.exe") {
  Check (Test-Path (Join-Path $app $file)) "$file is there"
}
Check ((& "$app\cowork.exe" --version | Out-String).Contains($Version)) "the programs are $Version"
Check ((New-Object -ComObject WScript.Shell).CreateShortcut($menu).TargetPath -eq "$app\cowork-desktop.exe") "the Start menu opens it"
Check ((Listed) -eq $Version) "Windows lists $Version"

# As after an update, which replaces the programs but not what Windows lists.
Set-ItemProperty $listed DisplayVersion "0.0.1"
$open = Start-Process $menu -PassThru
Check (Wait { (Listed) -eq $Version }) "the app corrects the version in that list when it opens"
Start-Sleep 10
Take-Picture "app"
Check ((Install) -eq 2) "doesn't replace an app that is open"
Get-Process cowork-desktop, cowork-server -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$app\*" } | Stop-Process -Force
Start-Sleep 2
Check ((Install) -eq 0) "installs over itself once it is closed"

# What an update leaves for the next start, and a file that isn't Cowork's.
New-Item -ItemType Directory "$app\.cowork-update-1\old" | Out-Null
Set-Content "$app\.cowork-update-1\old\cowork.exe" "old"
Set-Content "$app\notes.txt" "mine"
Start-Process "$app\uninstall.exe" "/S" -Wait
Check (Wait { -not (Test-Path $listed) }) "Windows doesn't list it after uninstalling"
Check ((Get-ChildItem -Force $app).Name -eq "notes.txt") "only a file of someone else stays"
Check (-not (Test-Path $menu)) "the Start menu has it no more"
Remove-Item -Recurse $app

Check ((Install) -eq 0) "installs again"
Start-Process "$app\uninstall.exe" "/S" -Wait
Check (Wait { -not (Test-Path $app) }) "and leaves no folder"
Remove-Item -Recurse $work
