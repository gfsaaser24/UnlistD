# Build, test or run RustTube on Windows with the GNU toolchain.
#
#   .\scripts\build-windows.ps1 -Deps C:\path\to\deps build
#   .\scripts\build-windows.ps1 -Deps C:\path\to\deps test
#   .\scripts\build-windows.ps1 -Deps C:\path\to\deps test update::tests
#   .\scripts\build-windows.ps1 -Deps C:\path\to\deps run -Sandbox
#   .\scripts\build-windows.ps1 -Deps C:\path\to\deps probe search "rust programming"
#
# "probe" runs the core crate's command-line tool (crates\youtube\examples\probe.rs)
# with its account commands built in; everything after it goes to the tool.
#
# -Deps is one folder holding the things cargo cannot fetch:
#
#   mingw64\bin   a MinGW-w64 gcc (WinLibs or MSYS2)
#   libmpv        the non-v3 mpv-dev-x86_64 package from the mpv-player-windows
#                 SourceForge project: libmpv.dll.a and libmpv-2.dll
#   yt-dlp        yt-dlp.exe
#   mpv           optional: mpv.exe, for the "Separate MPV window" mode and the
#                 opt-in playback tests
#
# Rust comes from rustup with the stable-x86_64-pc-windows-gnu toolchain.
# Nothing here changes the machine or the calling shell: the environment
# variables it sets are put back when it ends.

param(
    [Parameter(Mandatory = $true)][string]$Deps,
    [Parameter(Position = 0)][ValidateSet("build", "test", "run", "probe")][string]$Action = "build",
    [Parameter(Position = 1, ValueFromRemainingArguments = $true)][string[]]$Rest,
    [switch]$Release,
    # Run against a throwaway profile. A plain first launch adopts the one cloud
    # folder it finds (OneDrive, for example) and starts syncing into it.
    [switch]$Sandbox
)

$ErrorActionPreference = "Stop"
# A script error must not leave the caller looking at exit code 0.
trap { Write-Host "build-windows.ps1: $_" -ForegroundColor Red; exit 1 }
$target = "x86_64-pc-windows-gnu"
$repo = Split-Path -Parent $PSScriptRoot
$Deps = (Resolve-Path $Deps).Path

foreach ($need in @("mingw64\bin\gcc.exe", "libmpv\libmpv.dll.a", "libmpv\libmpv-2.dll", "yt-dlp\yt-dlp.exe")) {
    if (-not (Test-Path (Join-Path $Deps $need))) {
        throw "Missing $need under $Deps. See the comment at the top of this script."
    }
}

# Everything set below is undone at the end, so a second call from the same
# shell starts from the real profile and PATH again.
$touched = "PATH", "LIBMPV_DIR", "APPDATA", "LOCALAPPDATA", "USERPROFILE", "HOME",
    "OneDrive", "OneDriveConsumer", "OneDriveCommercial", "RUSTTUBE_SET"
$before = @{}
foreach ($name in $touched) { $before[$name] = [Environment]::GetEnvironmentVariable($name, "Process") }

try {
$env:PATH = @(
    (Join-Path $Deps "mingw64\bin"),
    (Join-Path $env:USERPROFILE ".cargo\bin"),
    (Join-Path $Deps "libmpv"),
    (Join-Path $Deps "yt-dlp"),
    (Join-Path $Deps "mpv"),
    $env:PATH
) -join ";"
$env:LIBMPV_DIR = Join-Path $Deps "libmpv"

Set-Location $repo
# cargo reports progress on stderr. Under "Stop", Windows PowerShell 5.1 treats
# the first such line as a failure once output is redirected, so from here on
# the exit code decides.
$ErrorActionPreference = "Continue"
$cargoArgs = @("--target", $target)
if ($Release) { $cargoArgs += "--release" }

switch ($Action) {
    "build" {
        cargo build @cargoArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    "test" {
        cargo test --workspace @cargoArgs @Rest
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    "probe" {
        cargo run -q -p rusttube-youtube --example probe --features probe @cargoArgs -- @Rest
        exit $LASTEXITCODE
    }
    "run" {
        cargo build @cargoArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $profileDir = if ($Release) { "release" } else { "debug" }
        $out = Join-Path $repo "target\$target\$profileDir"
        # The exe looks for these beside itself.
        Copy-Item (Join-Path $Deps "libmpv\libmpv-2.dll"), (Join-Path $Deps "yt-dlp\yt-dlp.exe") $out -Force
        # A GNU build links WebView2's loader as a DLL (MSVC links it in), and
        # the exe does not start without it. The webview2-com-sys crate ships
        # it and its build script puts a copy under target.
        $loader = Get-ChildItem (Join-Path $out "build") -Recurse -Filter "WebView2Loader.dll" |
            Where-Object { $_.Directory.Name -eq "x64" -and $_.FullName -like "*webview2-com-sys*" } |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $loader) { throw "No x64 WebView2Loader.dll under $out\build. Did the build run?" }
        Copy-Item $loader.FullName $out -Force
        if ($Sandbox) {
            # Not "$sandbox": PowerShell names ignore case, and that is the switch.
            $profileRoot = Join-Path $Deps "launch-sandbox"
            New-Item -ItemType Directory -Force (Join-Path $profileRoot "AppData\Roaming"), (Join-Path $profileRoot "AppData\Local") | Out-Null
            $env:APPDATA = Join-Path $profileRoot "AppData\Roaming"
            $env:LOCALAPPDATA = Join-Path $profileRoot "AppData\Local"
            $env:USERPROFILE = $profileRoot
            $env:HOME = $profileRoot
            Remove-Item Env:OneDrive, Env:OneDriveConsumer, Env:OneDriveCommercial -ErrorAction SilentlyContinue
            # The profile folders hide OneDrive, but not a cloud client mounted as
            # a drive (Google Drive, pCloud). A profile with a sync mode saved is
            # never given one by the app, so the sandbox starts with sync off. It
            # goes first, so a tester's own RUSTTUBE_SET can still turn sync on.
            $env:RUSTTUBE_SET = (@("sync_mode=off", $env:RUSTTUBE_SET) | Where-Object { $_ }) -join ","
        }
        & (Join-Path $out "rusttube.exe") @Rest
        exit $LASTEXITCODE
    }
}
} finally {
    # A variable that was not set is removed again, not left set to empty.
    foreach ($name in $touched) {
        if ($null -eq $before[$name]) { Remove-Item "Env:$name" -ErrorAction SilentlyContinue }
        else { Set-Item "Env:$name" $before[$name] }
    }
}
