
param(
    [ValidateSet('x86_64', 'arm64-v8a')] [string] $Abi = 'x86_64',
    [switch] $Install,
    [switch] $DebugBuild,
    [switch] $Fast
)
$ErrorActionPreference = 'Continue'
$PSDefaultParameterValues['*:ErrorAction'] = 'Stop'

$sdk = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, [Environment]::GetEnvironmentVariable('ANDROID_HOME', 'User'), "$env:LOCALAPPDATA\Android\Sdk") |
    Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Container) } | Select-Object -First 1
if (-not $sdk) { throw 'Android SDK не найден: укажите ANDROID_HOME' }
$env:ANDROID_HOME = $sdk
$ndk = Get-ChildItem "$sdk\ndk" -Directory | Sort-Object { [version]$_.Name } | Select-Object -Last 1 -ExpandProperty FullName
if ([version](Split-Path $ndk -Leaf) -lt [version]'30.0') { throw "Нужен NDK r30 или новее, а есть $ndk" }
$bt = Get-ChildItem "$sdk\build-tools" -Directory | Sort-Object { [version]$_.Name } | Select-Object -Last 1 -ExpandProperty FullName
$platform = "$sdk\platforms\android-36"
if (-not (Test-Path -LiteralPath "$platform\android.jar" -PathType Leaf)) { throw 'Нужна платформа SDK android-36 для обработки смены системной палитры' }
if (-not $env:JAVA_HOME) {
    $javac = Get-Command javac.exe -ErrorAction SilentlyContinue
    if (-not $javac) { throw 'JDK не найден: укажите JAVA_HOME' }
    $env:JAVA_HOME = Split-Path -Parent (Split-Path -Parent $javac.Source)
}

$triple = @{ 'x86_64' = 'x86_64-linux-android'; 'arm64-v8a' = 'aarch64-linux-android' }[$Abi]
$api = 26
$llvm = "$ndk\toolchains\llvm\prebuilt\windows-x86_64"
$clang = "$llvm\bin\$triple$api-clang.cmd"
$key = $triple.Replace('-', '_')
Set-Item "env:CC_$key" $clang
Set-Item "env:CXX_$key" "$llvm\bin\$triple$api-clang++.cmd"
Set-Item "env:AR_$key" "$llvm\bin\llvm-ar.exe"
Set-Item "env:CARGO_TARGET_$($key.ToUpper())_LINKER" $clang
$env:ANDROID_NDK_ROOT = $ndk
$env:ANDROID_NDK = $ndk
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot '..\target\android' }
$target = (New-Item -ItemType Directory -Force $env:CARGO_TARGET_DIR).FullName
$env:CARGO_TARGET_DIR = $target
$env:ANDROID_NDK_HOME = $ndk

$here = $PSScriptRoot
$buildProfile = if ($DebugBuild) { 'debug' } elseif ($Fast) { 'fast' } else { 'release' }
$cargoArgs = @('build', '--locked', '--target', $triple, '--manifest-path', "$here\Cargo.toml")
if (-not $DebugBuild) { $cargoArgs += @('--profile', $buildProfile) }
& cargo @cargoArgs
if ($LASTEXITCODE -ne 0) { throw 'cargo build упал' }

$out = "$target\apk"
$outputDir = New-Item -ItemType Directory -Force $out
if ($outputDir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Небезопасный путь сборки: $out" }
function Clear-BuildDirectory([string] $Name) {
    $path = Join-Path $outputDir.FullName $Name
    if (-not (Test-Path -LiteralPath $path)) { return }
    $item = Get-Item -LiteralPath $path -Force
    if ($item.Parent.FullName -ne $outputDir.FullName -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Небезопасный путь очистки: $path"
    }
    Remove-Item -LiteralPath $item.FullName -Recurse -Force
}
$stage = "$out\stage"
Clear-BuildDirectory 'stage'
New-Item -ItemType Directory -Force "$stage\lib\$Abi" | Out-Null
Copy-Item "$target\$triple\$buildProfile\libyamusic.so" "$stage\lib\$Abi\"
Copy-Item "$llvm\sysroot\usr\lib\$triple\libc++_shared.so" "$stage\lib\$Abi\"

$unsigned = "$out\unsigned.apk"
$gen = "$out\gen"
$classes = "$out\classes"
foreach ($directory in @('gen', 'classes', 'res', 'java')) { Clear-BuildDirectory $directory }
Copy-Item "$here\res" "$out\res" -Recurse
Copy-Item "$here\java" "$out\java" -Recurse
& "$bt\aapt2.exe" compile --dir "$out\res" -o "$out\res.zip"
if ($LASTEXITCODE -ne 0) { throw 'aapt2 compile упал' }
$debugArgs = if ($DebugBuild) { @('--debug-mode') } else { @() }
& "$bt\aapt2.exe" link -o $unsigned @debugArgs --manifest "$here\AndroidManifest.xml" -I "$platform\android.jar" --java $gen "$out\res.zip"
if ($LASTEXITCODE -ne 0) { throw 'aapt2 link упал' }

$sources = Get-ChildItem "$out\java", $gen -Recurse -Filter *.java | ForEach-Object FullName
& "$env:JAVA_HOME\bin\javac.exe" --release 11 -nowarn -encoding UTF-8 -classpath "$platform\android.jar" -d $classes @sources
if ($LASTEXITCODE -ne 0) { throw 'javac упал' }
$classFiles = Get-ChildItem $classes -Recurse -Filter *.class | ForEach-Object FullName
& "$bt\d8.bat" --release --min-api 26 --lib "$platform\android.jar" --output $stage @classFiles
if ($LASTEXITCODE -ne 0) { throw 'd8 упал' }

Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open($unsigned, 'Update')
try {
    Get-ChildItem $stage -Recurse -File | ForEach-Object {
        $name = $_.FullName.Substring($stage.Length + 1).Replace('\', '/')
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $_.FullName, $name) | Out-Null
    }
} finally { $zip.Dispose() }

$aligned = "$out\aligned.apk"
& "$bt\zipalign.exe" -p -f 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw 'zipalign упал' }

$userHome = @($env:ANDROID_USER_HOME, [Environment]::GetEnvironmentVariable('ANDROID_USER_HOME', 'User'), "$HOME\.android") | Where-Object { $_ } | Select-Object -First 1
$keystore = Join-Path $userHome 'debug.keystore'
if (-not (Test-Path $keystore)) {
    & "$env:JAVA_HOME\bin\keytool.exe" -genkeypair -keystore $keystore -storepass android -alias androiddebugkey -keypass android -dname 'CN=Android Debug,O=Android,C=US' -keyalg RSA -keysize 2048 -validity 10000 | Out-Null
}
$apk = "$out\yamusic-rs-$Abi.apk"
& "$bt\apksigner.bat" sign --v1-signing-enabled true --ks $keystore --ks-pass pass:android --out $apk $aligned
if ($LASTEXITCODE -ne 0) { throw 'apksigner упал' }
& "$bt\apksigner.bat" verify $apk
if ($LASTEXITCODE -ne 0) { throw 'проверка подписи APK упала' }
"APK: $apk ({0:N1} МБ)" -f ((Get-Item $apk).Length / 1MB)

if ($Install) {
    & "$sdk\platform-tools\adb.exe" install -r $apk
    if ($LASTEXITCODE -ne 0) { throw 'установка APK упала' }
}
