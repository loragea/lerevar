# Installs the freshly built Nerevar the way a player does, starts it, and fails unless
# its window comes up, draws something and is still answering 20 seconds later.
param([string]$Screenshot = "app.png")
$ErrorActionPreference = "Stop"

$setup = Get-ChildItem "src-tauri/target/debug/bundle/nsis/*-setup.exe"
Start-Process $setup.FullName -ArgumentList "/S" -Wait
$exe = "$env:LOCALAPPDATA\Nerevar\nerevar.exe"
if (-not (Test-Path $exe)) {
    throw "The installer left no $exe"
}

$app = Start-Process $exe -PassThru
$deadline = (Get-Date).AddSeconds(90)
do {
    Start-Sleep 1
    $app.Refresh()
    if ($app.HasExited) { throw "The app exited with code $($app.ExitCode)" }
} until ($app.MainWindowHandle -ne 0 -or (Get-Date) -gt $deadline)
if ($app.MainWindowHandle -eq 0) { throw "No window after 90 seconds" }
Start-Sleep 20

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type -Namespace Win -Name Native -MemberDefinition @"
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, int[] rect);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
"@
[Win.Native]::SetForegroundWindow($app.MainWindowHandle) | Out-Null
Start-Sleep 1
$rect = New-Object int[] 4
[Win.Native]::GetWindowRect($app.MainWindowHandle, $rect) | Out-Null
$width = $rect[2] - $rect[0]
$height = $rect[3] - $rect[1]
$image = New-Object System.Drawing.Bitmap $width, $height
[System.Drawing.Graphics]::FromImage($image).CopyFromScreen($rect[0], $rect[1], 0, 0, $image.Size)
$image.Save((Join-Path (Get-Location) $Screenshot))

$app.Refresh()
if ($app.HasExited) { throw "The app exited with code $($app.ExitCode)" }
if (-not $app.Responding) { throw "The app stopped answering" }

# A page that failed to load is one flat color. Only the part of the window that is on
# the screen counts, below its own top bar, so that the desktop around it does not.
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$right = [Math]::Min($rect[2], $screen.Right) - $rect[0] - 20
$bottom = [Math]::Min($rect[3], $screen.Bottom) - $rect[1] - 20
$colors = New-Object System.Collections.Generic.HashSet[int]
for ($x = 20; $x -lt $right; $x += 4) {
    for ($y = 100; $y -lt $bottom; $y += 4) {
        [void]$colors.Add($image.GetPixel($x, $y).ToArgb())
    }
}
Write-Host "Window '$($app.MainWindowTitle)', $width x $height, $($colors.Count) colors"
if ($colors.Count -lt 50) { throw "The window is blank" }
Stop-Process $app
