#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Runs benchmark tests across Wren (Rust), Wren (C), and other language implementations.

.DESCRIPTION
    This script runs the benchmark suite and compares execution times across:
    - wren-rs (this Rust implementation)
    - wren (original C implementation, if available)
    - Python
    - Lua
    - Ruby

.PARAMETER Benchmarks
    Specific benchmarks to run (e.g., "fib", "method_call"). If not specified, runs all.

.PARAMETER Iterations
    Number of times to run each benchmark for averaging. Default: 3

.PARAMETER WrenRsPath
    Path to the wren-rs executable. Default: auto-detect from cargo build.

.PARAMETER WrenCPath
    Path to the original C wren executable. Optional.

.EXAMPLE
    .\run_benchmarks.ps1
    .\run_benchmarks.ps1 -Benchmarks fib,method_call -Iterations 5
    .\run_benchmarks.ps1 -WrenCPath "C:\wren\wren.exe"
#>

param(
    [string[]]$Benchmarks,
    [int]$Iterations = 3,
    [string]$WrenRsPath,
    [string]$WrenCPath
)

$ErrorActionPreference = "Stop"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent (Split-Path -Parent $ScriptDir)
# Most benchmarks come from upstream Wren.
$UpstreamDir = Join-Path $RepoRoot "ext/wren/test/benchmark"

# Colors for output
function Write-Color {
    param([string]$Text, [string]$Color = "White")
    Write-Host $Text -ForegroundColor $Color
}

# Find wren-rs executable
function Find-WrenRs {
    if ($WrenRsPath -and (Test-Path $WrenRsPath)) {
        return $WrenRsPath
    }
    
    # Try release build first, then debug
    $releasePath = Join-Path $RepoRoot "target\release\wren.exe"
    $debugPath = Join-Path $RepoRoot "target\debug\wren.exe"
    
    if (Test-Path $releasePath) {
        Write-Color "Found wren-rs (release): $releasePath" "Green"
        return $releasePath
    }
    elseif (Test-Path $debugPath) {
        Write-Color "Warning: Using debug build. Run 'cargo build --release' for accurate benchmarks." "Yellow"
        return $debugPath
    }
    else {
        Write-Color "Building wren-rs in release mode..." "Cyan"
        Push-Location $RepoRoot
        cargo build --release --bin wren
        Pop-Location
        if (Test-Path $releasePath) {
            return $releasePath
        }
        throw "Could not find or build wren-rs executable"
    }
}

# Check for language interpreters
function Get-Interpreters {
    $interpreters = @{}
    
    # Python
    $python = Get-Command python -ErrorAction SilentlyContinue
    if ($python) { 
        $interpreters["python"] = $python.Source
        $version = & python --version 2>&1
        Write-Color "  Python: $version" "Gray"
    }
    
    # Lua
    $lua = Get-Command lua -ErrorAction SilentlyContinue
    if (-not $lua) { $lua = Get-Command lua54 -ErrorAction SilentlyContinue }
    if (-not $lua) { $lua = Get-Command lua53 -ErrorAction SilentlyContinue }
    if (-not $lua) { $lua = Get-Command luajit -ErrorAction SilentlyContinue }
    if ($lua) { 
        $interpreters["lua"] = $lua.Source
        $version = & $lua.Source -v 2>&1
        Write-Color "  Lua: $version" "Gray"
    }
    
    # Ruby
    $ruby = Get-Command ruby -ErrorAction SilentlyContinue
    if ($ruby) { 
        $interpreters["ruby"] = $ruby.Source
        $version = & ruby --version 2>&1
        Write-Color "  Ruby: $version" "Gray"
    }
    
    return $interpreters
}

# Run a single benchmark and extract elapsed time
function Run-Benchmark {
    param(
        [string]$Executable,
        [string]$Script,
        [string]$Language
    )
    
    try {
        $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
        $output = & $Executable $Script 2>&1
        $stopwatch.Stop()
        
        # Try to extract "elapsed: X" from output (self-reported time)
        $selfTime = $null
        foreach ($line in $output) {
            if ($line -match "elapsed:\s*([\d.]+)") {
                $selfTime = [double]$Matches[1]
                break
            }
        }
        
        return @{
            WallTime = $stopwatch.Elapsed.TotalSeconds
            SelfTime = $selfTime
            Success = $true
            Output = $output
        }
    }
    catch {
        return @{
            WallTime = $null
            SelfTime = $null
            Success = $false
            Error = $_.Exception.Message
        }
    }
}

# Get list of available benchmarks
function Get-AvailableBenchmarks {
    $wrenFiles = Get-ChildItem -Path $ScriptDir, $UpstreamDir -Filter "*.wren" |
        Where-Object { $_.Name -notmatch "^api_" -and $_.Name -notmatch "_gc\.wren$" } |
        ForEach-Object { $_.BaseName } |
        Sort-Object -Unique
    return $wrenFiles
}

# Path of a benchmark, which is either here or in upstream's directory.
function Get-BenchmarkFile($Name) {
    $local = Join-Path $ScriptDir $Name
    if (Test-Path $local) { return $local }
    return Join-Path $UpstreamDir $Name
}

# Main benchmark runner
function Run-AllBenchmarks {
    Write-Color "`n=== Wren Benchmark Suite ===" "Cyan"
    Write-Color "Repository: $RepoRoot" "Gray"
    Write-Color ""
    
    # Find wren-rs
    Write-Color "Locating interpreters..." "White"
    $wrenRs = Find-WrenRs
    Write-Color "  wren-rs: $wrenRs" "Gray"
    
    # Check for original wren
    $wrenC = $null
    if ($WrenCPath -and (Test-Path $WrenCPath)) {
        $wrenC = $WrenCPath
        Write-Color "  wren (C): $wrenC" "Gray"
    }
    
    # Find other interpreters
    $interpreters = Get-Interpreters
    
    # Determine which benchmarks to run
    $availableBenchmarks = Get-AvailableBenchmarks
    if ($Benchmarks -and $Benchmarks.Count -gt 0) {
        $selectedBenchmarks = $Benchmarks | Where-Object { $_ -in $availableBenchmarks }
    }
    else {
        $selectedBenchmarks = $availableBenchmarks
    }
    
    Write-Color "`nBenchmarks to run: $($selectedBenchmarks -join ', ')" "White"
    Write-Color "Iterations per benchmark: $Iterations" "White"
    Write-Color ""
    
    # Results storage
    $results = @{}
    
    foreach ($benchmark in $selectedBenchmarks) {
        Write-Color "`n--- $benchmark ---" "Yellow"
        $results[$benchmark] = @{}
        
        # Collect file paths for this benchmark
        $files = @{
            "wren-rs" = Get-BenchmarkFile "$benchmark.wren"
            "python"  = Get-BenchmarkFile "$benchmark.py"
            "lua"     = Get-BenchmarkFile "$benchmark.lua"
            "ruby"    = Get-BenchmarkFile "$benchmark.rb"
        }
        
        if ($wrenC) {
            $files["wren-c"] = $files["wren-rs"]  # Same .wren file
        }
        
        # Run each language implementation
        foreach ($lang in @("wren-rs", "wren-c", "python", "lua", "ruby")) {
            $file = $files[$lang]
            if (-not $file -or -not (Test-Path $file)) {
                continue
            }
            
            # Determine executable
            $exe = switch ($lang) {
                "wren-rs" { $wrenRs }
                "wren-c"  { $wrenC }
                "python"  { $interpreters["python"] }
                "lua"     { $interpreters["lua"] }
                "ruby"    { $interpreters["ruby"] }
            }
            
            if (-not $exe) { continue }
            
            Write-Host "  Running $lang... " -NoNewline
            
            # Run multiple iterations
            $times = @()
            for ($i = 0; $i -lt $Iterations; $i++) {
                $result = Run-Benchmark -Executable $exe -Script $file -Language $lang
                if ($result.Success) {
                    # Prefer self-reported time if available
                    $time = if ($result.SelfTime) { $result.SelfTime } else { $result.WallTime }
                    $times += $time
                }
            }
            
            if ($times.Count -gt 0) {
                $avg = ($times | Measure-Object -Average).Average
                $min = ($times | Measure-Object -Minimum).Minimum
                $results[$benchmark][$lang] = @{
                    Average = $avg
                    Min = $min
                    Runs = $times
                }
                Write-Color ("{0:F3}s (min: {1:F3}s)" -f $avg, $min) "Green"
            }
            else {
                Write-Color "FAILED" "Red"
            }
        }
    }
    
    # Print summary table
    Write-Color "`n`n=== Summary (average times in seconds) ===" "Cyan"
    Write-Color ""
    
    # Header
    $languages = @("wren-rs", "wren-c", "python", "lua", "ruby") | Where-Object {
        $results.Values | ForEach-Object { $_.Keys } | Select-Object -Unique | Where-Object { $_ -eq $_ }
    }
    $languages = $results.Values | ForEach-Object { $_.Keys } | Select-Object -Unique | Sort-Object
    
    $header = "{0,-20}" -f "Benchmark"
    foreach ($lang in $languages) {
        $header += "{0,12}" -f $lang
    }
    Write-Color $header "White"
    Write-Color ("-" * ($header.Length)) "Gray"
    
    foreach ($benchmark in $selectedBenchmarks | Sort-Object) {
        if (-not $results[$benchmark]) { continue }
        
        $row = "{0,-20}" -f $benchmark
        $wrenRsTime = $results[$benchmark]["wren-rs"]?.Average
        
        foreach ($lang in $languages) {
            $time = $results[$benchmark][$lang]?.Average
            if ($time) {
                $formatted = "{0,12:F3}" -f $time
                # Color code: green if faster than wren-rs, red if slower
                if ($lang -ne "wren-rs" -and $wrenRsTime) {
                    if ($time -lt $wrenRsTime) {
                        $row += $formatted  # Other is faster
                    }
                    else {
                        $row += $formatted
                    }
                }
                else {
                    $row += $formatted
                }
            }
            else {
                $row += "{0,12}" -f "-"
            }
        }
        Write-Host $row
    }
    
    # Speedup comparison vs wren-rs
    Write-Color "`n`n=== Speedup vs wren-rs (higher = wren-rs is faster) ===" "Cyan"
    Write-Color ""
    
    $header = "{0,-20}" -f "Benchmark"
    foreach ($lang in $languages | Where-Object { $_ -ne "wren-rs" }) {
        $header += "{0,12}" -f $lang
    }
    Write-Color $header "White"
    Write-Color ("-" * ($header.Length)) "Gray"
    
    foreach ($benchmark in $selectedBenchmarks | Sort-Object) {
        if (-not $results[$benchmark]) { continue }
        $wrenRsTime = $results[$benchmark]["wren-rs"]?.Average
        if (-not $wrenRsTime) { continue }
        
        $row = "{0,-20}" -f $benchmark
        foreach ($lang in $languages | Where-Object { $_ -ne "wren-rs" }) {
            $time = $results[$benchmark][$lang]?.Average
            if ($time) {
                $speedup = $time / $wrenRsTime
                $formatted = "{0,11:F2}x" -f $speedup
                $row += $formatted
            }
            else {
                $row += "{0,12}" -f "-"
            }
        }
        Write-Host $row
    }
    
    Write-Color "`nDone!" "Green"
}

# Run the benchmarks
Run-AllBenchmarks
