# Logs the board's tagged UART stream into per-signal .csv files.
# Rows look like TAG_N,ts,val where N is the sensor number (H2_1, ETH_2, CO2_3, TVOC_1, ...);
# each sensor gets its own subfolder: <OutDir>\s1\h2.csv, <OutDir>\s2\co2.csv, ...
# Untagged rows from older single-sensor firmware (H2,ts,val) go straight into <OutDir>.
# Anything else (startup messages, ERR lines) is just printed.
# Usage: .\tools\capture_serial.ps1 [-Port COM7] [-Baud 115200] [-OutDir logs\run1]
param(
    [string]$Port = "COM7",
    [int]$Baud = 115200,
    [string]$OutDir = "logs\run_$(Get-Date -Format 'yyyyMMdd_HHmmss')"
)

$signals = @{
    "H2"   = @{ File = "h2.csv";      Header = "timestamp_s,h2_raw" }
    "ETH"  = @{ File = "ethanol.csv"; Header = "timestamp_s,ethanol_raw" }
    "CO2"  = @{ File = "co2.csv";     Header = "timestamp_s,co2_ppm" }
    "TVOC" = @{ File = "tvoc.csv";    Header = "timestamp_s,voc_ppb" }
}

# Writers are opened on first use, keyed by the full tag (e.g. "H2_2").
$writers = @{}
function Get-SignalWriter([string]$tag) {
    if ($writers.ContainsKey($tag)) { return $writers[$tag] }
    if ($tag -notmatch '^([A-Z0-9]+?)(?:_(\d+))?$') { return $null }
    $base, $sensor = $Matches[1], $Matches[2]
    if (-not $signals.ContainsKey($base)) { return $null }

    $dir = if ($sensor) { Join-Path $OutDir "s$sensor" } else { $OutDir }
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $w = New-Object System.IO.StreamWriter((Join-Path $dir $signals[$base].File), $false)
    $w.AutoFlush = $true
    $w.WriteLine($signals[$base].Header)
    $writers[$tag] = $w
    return $w
}

if (-not (Test-Path $OutDir)) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}

$serialPort = New-Object System.IO.Ports.SerialPort $Port, $Baud, ([System.IO.Ports.Parity]::None), 8, ([System.IO.Ports.StopBits]::One)
$serialPort.ReadTimeout = 500
$serialPort.Open()

Write-Host "Logging $Port ($Baud baud) into $OutDir\s<N>\{h2,ethanol,co2,tvoc}.csv -- Ctrl+C to stop"

try {
    while ($true) {
        try {
            $line = $serialPort.ReadLine().Trim()
        } catch [System.TimeoutException] {
            continue
        }

        $parts = $line.Split(",")
        $w = if ($parts.Length -eq 3) { Get-SignalWriter $parts[0] } else { $null }
        if ($w) {
            $w.WriteLine("$($parts[1]),$($parts[2])")
        } else {
            # Not a tagged data row (startup/status/ERR message) -- just show it.
            Write-Host $line
        }
    }
} finally {
    foreach ($w in $writers.Values) { $w.Close() }
    $serialPort.Close()
    Write-Host "Closed $Port, saved to $OutDir"
}
