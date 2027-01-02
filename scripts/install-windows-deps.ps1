# Installs what building Venturi on Windows x64 needs: Rust, the MSVC build
# tools, LLVM (libclang, for the FFmpeg bindings), Inno Setup (the installer)
# and a shared FFmpeg build.
# Safe to run again: what is already there is skipped.
$ErrorActionPreference = 'Stop'

function Install-WingetPackage($id, $override) {
    $arguments = @('install', '--id', $id, '-e', '--accept-source-agreements', '--accept-package-agreements')
    if ($override) { $arguments += @('--override', $override) }
    & winget @arguments
    # -1978335189: already installed and up to date.
    if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne -1978335189) {
        throw "winget install $id failed ($LASTEXITCODE)"
    }
}

if (-not (Test-Path (Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'))) {
    Install-WingetPackage 'Rustlang.Rustup'
}

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vcTools = 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64'

# winget reports Build Tools as installed even without the C++ workload.
function Find-VisualStudio {
    if (-not (Test-Path $vswhere)) { return }
    & $vswhere -latest @args -property installationPath
}

if (-not (Find-VisualStudio -products * -requires $vcTools)) {
    $buildTools = Find-VisualStudio -products Microsoft.VisualStudio.Product.BuildTools -version '[17.0,18.0)'
    if ($buildTools) {
        # setup.exe needs elevation and has no --wait; 3010 means reboot required.
        $installer = Start-Process (Join-Path (Split-Path $vswhere) 'setup.exe') `
            -ArgumentList "modify --installPath `"$buildTools`" --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --passive --norestart" `
            -Verb RunAs -Wait -PassThru
        if ($installer.ExitCode -notin 0, 3010) {
            throw "Visual Studio Installer failed ($($installer.ExitCode))"
        }
    }
    else {
        Install-WingetPackage 'Microsoft.VisualStudio.2022.BuildTools' `
            '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
    }
    if (-not (Find-VisualStudio -products * -requires $vcTools)) {
        throw 'Microsoft C++ build tools are still missing'
    }
}

if (-not (Test-Path (Join-Path $env:ProgramFiles 'LLVM\bin\libclang.dll'))) {
    Install-WingetPackage 'LLVM.LLVM'
}

$isccPaths = @(
    (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
    (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
)
if (-not ($isccPaths | Where-Object { Test-Path $_ })) {
    Install-WingetPackage 'JRSoftware.InnoSetup'
}

$deps = if ($env:VENTURI_DEPS) { $env:VENTURI_DEPS } else { Join-Path $env:LOCALAPPDATA 'venturi-deps' }
$ffmpeg = Join-Path $deps 'ffmpeg'
if (-not (Test-Path (Join-Path $ffmpeg 'bin\avcodec-*.dll'))) {
    if (Test-Path $ffmpeg) {
        throw "$ffmpeg is not a shared FFmpeg build: move or delete it, then run this again"
    }
    # GPL shared build (libx264, librubberband, NVENC, Vulkan, D3D11VA) from a
    # dated BtbN release, so builds are reproducible. Only a month's last build
    # stays published for long (daily ones go after two weeks). Bump the tag and
    # the hash together; the hash is the one in that release's checksums.sha256.
    $tag = 'autobuild-2026-11-30-12-45'
    $name = 'ffmpeg-n9.1-7-gb19b76de55-win64-gpl-shared-9.1'
    $sha256 = '65b78c3dd8e2885e1ac98f8ff39ae04fde4d88e9373fe30f24b87a4644ff3df4'
    $url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/$tag/$name.zip"
    New-Item -ItemType Directory -Force $deps | Out-Null
    $zip = Join-Path $deps 'ffmpeg.zip'
    Write-Host "Downloading $url"
    Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
    $actual = (Get-FileHash -Algorithm SHA256 $zip).Hash
    if ($actual -ne $sha256) {
        Remove-Item $zip
        throw "Checksum mismatch for $name.zip: expected $sha256, got $actual"
    }
    Expand-Archive -Path $zip -DestinationPath $deps -Force
    Rename-Item (Join-Path $deps $name) 'ffmpeg'
    Remove-Item $zip
}

Write-Host "Done. In a new terminal: . scripts\windows-env.ps1; cargo run -p vv-app"
