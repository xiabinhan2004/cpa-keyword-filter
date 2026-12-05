Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-NativeExitCode {
    param([string]$Command)

    if ($LASTEXITCODE -ne 0) {
        throw "$Command failed with exit code $LASTEXITCODE"
    }
}

function Assert-PeMachine {
    param(
        [string]$Path,
        [int]$Expected,
        [string]$ExpectedName
    )

    $reader = [System.IO.BinaryReader]::new([System.IO.File]::OpenRead($Path))
    try {
        if ($reader.BaseStream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5a4d) {
            throw "Not a PE file: $Path"
        }
        $reader.BaseStream.Position = 0x3c
        $peOffset = $reader.ReadUInt32()
        if ([long]$peOffset + 6 -gt $reader.BaseStream.Length) {
            throw "Invalid PE header: $Path"
        }
        $reader.BaseStream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw "Invalid PE signature: $Path"
        }
        $actual = $reader.ReadUInt16()
        if ($actual -ne $Expected) {
            throw ('Wrong PE machine in {0}: expected {1}, got 0x{2:X4}' -f $Path, $ExpectedName, $actual)
        }
    }
    finally {
        $reader.Dispose()
    }
}

if ($env:TARGET_OS -cne 'windows') {
    throw 'TARGET_OS must be windows'
}

switch -CaseSensitive ($env:ARCH) {
    'amd64' {
        $target = 'x86_64-pc-windows-msvc'
        $machine = 'AMD64'
        $runtimeArchitecture = 'X64'
        $peMachine = 0x8664
    }
    'arm64' {
        $target = 'aarch64-pc-windows-msvc'
        $machine = 'ARM64'
        $runtimeArchitecture = 'Arm64'
        $peMachine = 0xaa64
    }
    default { throw 'ARCH must be amd64 or arm64' }
}
if ($env:RUST_TARGET -cne $target -or $env:EXPECTED_MACHINE -cne $machine) {
    throw 'ARCH, RUST_TARGET and EXPECTED_MACHINE do not describe the same target'
}

$osArchitecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$processArchitecture = [System.Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture.ToString()
if (-not [Environment]::Is64BitOperatingSystem -or -not [Environment]::Is64BitProcess -or
    $osArchitecture -ne $runtimeArchitecture -or $processArchitecture -ne $runtimeArchitecture) {
    throw "A native $machine OS and PowerShell process are required; OS=$osArchitecture process=$processArchitecture"
}

$root = Split-Path -Parent $PSScriptRoot
$temp = $null
Push-Location -LiteralPath $root
try {
    & cargo fetch --locked
    Assert-NativeExitCode 'cargo fetch'

    $metadataJson = & cargo metadata --format-version 1 --no-deps --locked
    Assert-NativeExitCode 'cargo metadata'
    $metadata = ($metadataJson -join "`n") | ConvertFrom-Json
    if (@($metadata.packages).Count -ne 1) {
        throw 'Expected exactly one Cargo package'
    }
    $package = @($metadata.packages)[0]
    $version = [string]$package.version
    if ($version -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "Cargo version must have three numeric components: $version"
    }

    $eventName = if ([string]::IsNullOrEmpty($env:EVENT_NAME)) { 'local' } else { [string]$env:EVENT_NAME }
    $ref = if ([string]::IsNullOrEmpty($env:REF)) { '' } else { [string]$env:REF }
    $refName = if ([string]::IsNullOrEmpty($env:REF_NAME)) { '' } else { [string]$env:REF_NAME }
    if ($eventName -ceq 'push' -and $ref.StartsWith('refs/tags/', [StringComparison]::Ordinal)) {
        $expectedTag = "v$version"
        $refTag = $ref.Substring('refs/tags/'.Length)
        if ($refTag -cne $expectedTag -or
            (-not [string]::IsNullOrEmpty($refName) -and $refName -cne $expectedTag)) {
            throw "Release tag must match Cargo.toml version $expectedTag"
        }
        $repository = [string]$package.repository
        $repositoryUri = $null
        if ([string]::IsNullOrWhiteSpace($repository) -or $repository -match '/OWNER/' -or
            -not [Uri]::TryCreate($repository, [UriKind]::Absolute, [ref]$repositoryUri) -or
            $repositoryUri.Scheme -notin @('http', 'https') -or [string]::IsNullOrWhiteSpace($repositoryUri.Host)) {
            throw 'Cargo package repository must be a real HTTP(S) repository URL'
        }
    }

    & cargo test --locked --target $target
    Assert-NativeExitCode 'cargo test'
    & cargo build --locked --release --target $target
    Assert-NativeExitCode 'cargo build'

    $targetDirectory = [string]$metadata.target_directory
    if ([string]::IsNullOrWhiteSpace($targetDirectory) -or -not [System.IO.Path]::IsPathRooted($targetDirectory)) {
        throw 'Cargo target directory must be an absolute path'
    }
    $library = [System.IO.Path]::Combine($targetDirectory, $target, 'release', 'cpa_keyword_filter.dll')
    $smokeSource = [System.IO.Path]::Combine($root, 'ci', 'smoke.c')
    if (-not [System.IO.File]::Exists($library)) { throw "Missing built library: $library" }
    if (-not [System.IO.File]::Exists($smokeSource)) { throw "Missing smoke source: $smokeSource" }
    Assert-PeMachine $library $peMachine $machine

    $clCommand = Get-Command cl.exe -ErrorAction Stop
    $clPath = $clCommand.Source
    if ([string]::IsNullOrEmpty($clPath)) { $clPath = $clCommand.Definition }
    $temp = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "keyword-filter-$([Guid]::NewGuid().ToString('N'))")
    $stage = [System.IO.Path]::Combine($temp, 'stage')
    $extract = [System.IO.Path]::Combine($temp, 'extract')
    [System.IO.Directory]::CreateDirectory($stage) | Out-Null
    [System.IO.Directory]::CreateDirectory($extract) | Out-Null

    $smoke = [System.IO.Path]::Combine($temp, 'keyword-filter-smoke.exe')
    $object = [System.IO.Path]::Combine($temp, 'keyword-filter-smoke.obj')
    $compilerArgs = @('/nologo', '/std:c11', '/W4', '/WX', '/O2', "/Fe:$smoke", "/Fo:$object", $smokeSource)
    & $clPath @compilerArgs
    Assert-NativeExitCode 'cl.exe'
    if (-not [System.IO.File]::Exists($smoke)) { throw 'cl.exe did not produce the smoke executable' }
    Assert-PeMachine $smoke $peMachine $machine

    $entryName = 'keyword-filter.dll'
    [System.IO.File]::Copy($library, [System.IO.Path]::Combine($stage, $entryName))
    $archiveName = "keyword-filter_${version}_windows_$($env:ARCH).zip"
    $archive = [System.IO.Path]::Combine($temp, $archiveName)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($stage, $archive)

    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        if ($zip.Entries.Count -ne 1 -or $zip.Entries[0].FullName -cne $entryName) {
            throw "ZIP must contain only $entryName at its root"
        }
    }
    finally {
        $zip.Dispose()
    }
    [System.IO.Compression.ZipFile]::ExtractToDirectory($archive, $extract)
    $extractedLibrary = [System.IO.Path]::Combine($extract, $entryName)
    if ((Get-FileHash -LiteralPath $library -Algorithm SHA256).Hash -cne
        (Get-FileHash -LiteralPath $extractedLibrary -Algorithm SHA256).Hash) {
        throw 'Extracted library differs from the release build'
    }
    Assert-PeMachine $extractedLibrary $peMachine $machine
    & $smoke $extractedLibrary $version
    Assert-NativeExitCode 'ABI/register smoke test'

    $dist = [System.IO.Path]::Combine($root, 'dist')
    if ([System.IO.Directory]::Exists($dist)) {
        [System.IO.Directory]::Delete($dist, $true)
    }
    [System.IO.Directory]::CreateDirectory($dist) | Out-Null
    $publishedArchive = [System.IO.Path]::Combine($dist, $archiveName)
    [System.IO.File]::Copy($archive, $publishedArchive)
    Write-Host "Built and validated $publishedArchive"
}
finally {
    if ($temp -and [System.IO.Directory]::Exists($temp)) {
        [System.IO.Directory]::Delete($temp, $true)
    }
    Pop-Location
}
