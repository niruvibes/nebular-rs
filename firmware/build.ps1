param(
    [string]$ToolchainBin = 'C:/Users/neilt/projects/eink/upstream/ATC_TLSR_Paper/Firmware/tc32_windows/bin'
)

$ErrorActionPreference = 'Stop'
$toolchain = (Resolve-Path -LiteralPath $ToolchainBin).Path
$output = Join-Path $PSScriptRoot 'build'
New-Item -ItemType Directory -Force -Path $output | Out-Null
$env:PATH = "$toolchain;$env:PATH"

$sources = @(
    'startup_tlsr8359.S', 'analog.c', 'board.c', 'protocol.c', 'panel.c', 'flash_store.c', 'main.c'
) | ForEach-Object { Join-Path $PSScriptRoot "src/$_" }
$flags = @(
    '-Os', '-std=gnu99', '-ffunction-sections', '-fdata-sections', '-fno-builtin',
    '-fno-common', '-fno-jump-tables', '-Wall', '-Wextra', '-Werror',
    '-I', (Join-Path $PSScriptRoot 'include'),
    '-nostartfiles', '-nostdlib', '-Wl,--gc-sections',
    '-T', (Join-Path $PSScriptRoot 'tlsr8359.link')
)

function Get-SymbolAddress($Symbols, $Name) {
    $symbol = $Symbols | Where-Object { $_ -match "^[0-9a-fA-F]+\s+\S\s+$Name$" }
    if (-not $symbol) { throw "Missing symbol $Name" }
    [Convert]::ToUInt32(($symbol -split '\s+')[0], 16)
}

function Build-Firmware($Name, [string[]]$VariantFlags) {
    $elf = Join-Path $output "$Name.elf"
    $map = Join-Path $output "$Name.map"
    $bin = Join-Path $output "$Name.bin"
    $candidate = "$bin.tmp"

    & "$toolchain/tc32-elf-gcc.exe" @flags @VariantFlags @sources "-Wl,-Map,$map" -o $elf
    if ($LASTEXITCODE -ne 0) { throw "Compilation failed for $Name" }
    & "$toolchain/tc32-elf-objcopy.exe" -O binary $elf $candidate
    if ($LASTEXITCODE -ne 0) { throw "Binary conversion failed for $Name" }
    $symbols = & "$toolchain/tc32-elf-nm.exe" -n $elf
    if ($LASTEXITCODE -ne 0) { throw "Could not verify layout for $Name" }

    $bssEnd = Get-SymbolAddress $symbols '_end_bss_'
    $bootBlocks = Get-SymbolAddress $symbols '_ramcode_size_div_16_'
    $bytes = [IO.File]::ReadAllBytes($candidate)
    if ($bssEnd -gt 0x844000 -or $bytes.Length -gt 12288 -or $bytes.Length -lt 32) {
        throw "Image exceeds its memory layout for $Name"
    }
    if ([Text.Encoding]::ASCII.GetString($bytes, 8, 4) -cne 'KNLT') {
        throw "Missing KNLT boot signature for $Name"
    }
    $headerSize = [BitConverter]::ToUInt32($bytes, 24)
    $headerLoad = [BitConverter]::ToUInt32($bytes, 12)
    if ($headerSize -ne $bytes.Length -or $headerLoad -ne (0x00880000 + $bootBlocks) -or
        $bootBlocks -ne (16 * [Math]::Ceiling($bytes.Length / 256))) {
        throw "Boot header does not cover the entire image for $Name"
    }
    Move-Item -LiteralPath $candidate -Destination $bin -Force
    $hash = (Get-FileHash -LiteralPath $bin -Algorithm SHA256).Hash
    Write-Output ('{0}.bin  {1} bytes  _end_bss_=0x{2:X6}  SHA256={3}' -f $Name, $bytes.Length, $bssEnd, $hash)
}

Build-Firmware 'nebular_fw_flash' @()
Build-Firmware 'nebular_fw_ram_safe' @('-DRAM_ONLY_SAFE=1')
