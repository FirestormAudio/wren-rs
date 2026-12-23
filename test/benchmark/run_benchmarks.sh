#!/usr/bin/env bash
#
# Runs benchmark tests across Wren (Rust), Wren (C), and other language implementations.
#
# Usage:
#   ./run_benchmarks.sh
#   ./run_benchmarks.sh -b fib,method_call -i 5
#   ./run_benchmarks.sh -c /path/to/wren
#
# Options:
#   -b  Specific benchmarks to run (comma-separated). Default: all.
#   -i  Number of iterations per benchmark. Default: 3
#   -r  Path to wren-rs executable. Default: auto-detect.
#   -c  Path to original C wren executable. Optional.
#   -R  Path to wren-rc (Rust+C backend) executable. Optional.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# Most benchmarks come from upstream Wren.
UPSTREAM_DIR="$REPO_ROOT/ext/wren/test/benchmark"

ITERATIONS=3
WREN_RS_PATH=""
WREN_C_PATH=""
WREN_RC_PATH=""
BENCHMARKS=""

while getopts "b:i:r:c:R:" opt; do
    case $opt in
        b) BENCHMARKS="$OPTARG" ;;
        i) ITERATIONS="$OPTARG" ;;
        r) WREN_RS_PATH="$OPTARG" ;;
        c) WREN_C_PATH="$OPTARG" ;;
        R) WREN_RC_PATH="$OPTARG" ;;
        *) echo "Usage: $0 [-b benchmarks] [-i iterations] [-r wren-rs-path] [-c wren-c-path] [-R wren-rc-path]"; exit 1 ;;
    esac
done

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
CYAN='\033[0;36m'
GRAY='\033[0;37m'
WHITE='\033[1;37m'
NC='\033[0m' # No Color

color() { printf "${2}%s${NC}\n" "$1"; }
color_n() { printf "${2}%s${NC}" "$1"; }  # no newline

# Find wren-rs executable
find_wren_rs() {
    if [[ -n "$WREN_RS_PATH" && -x "$WREN_RS_PATH" ]]; then
        echo "$WREN_RS_PATH"
        return
    fi

    local release_path="$REPO_ROOT/target/release/wren"
    local debug_path="$REPO_ROOT/target/debug/wren"

    if [[ -x "$release_path" ]]; then
        color "Found wren-rs (release): $release_path" "$GREEN" >&2
        echo "$release_path"
    elif [[ -x "$debug_path" ]]; then
        color "Warning: Using debug build. Run 'cargo build --release' for accurate benchmarks." "$YELLOW" >&2
        echo "$debug_path"
    else
        color "Building wren-rs in release mode..." "$CYAN" >&2
        (cd "$REPO_ROOT" && cargo build --release --bin wren)
        if [[ -x "$release_path" ]]; then
            echo "$release_path"
        else
            echo "Error: Could not find or build wren-rs executable" >&2
            exit 1
        fi
    fi
}

# Find wren-rc executable (Rust compiler + C VM)
find_wren_rc() {
    if [[ -n "$WREN_RC_PATH" && -x "$WREN_RC_PATH" ]]; then
        echo "$WREN_RC_PATH"
        return
    fi

    local release_path="$REPO_ROOT/target/release/wren-rc"
    local debug_path="$REPO_ROOT/target/debug/wren-rc"

    if [[ -x "$release_path" ]]; then
        color "Found wren-rc (release): $release_path" "$GREEN" >&2
        echo "$release_path"
    elif [[ -x "$debug_path" ]]; then
        color "Warning: Using debug build of wren-rc. Run 'cargo build --release --bin wren-rc' for accurate benchmarks." "$YELLOW" >&2
        echo "$debug_path"
    else
        color "Building wren-rc in release mode..." "$CYAN" >&2
        (cd "$REPO_ROOT" && cargo build --release --bin wren-rc)
        if [[ -x "$release_path" ]]; then
            echo "$release_path"
        else
            color "Warning: Could not find or build wren-rc executable, skipping" "$YELLOW" >&2
            echo ""
        fi
    fi
}

# Detect interpreters, storing results in associative arrays
declare -A INTERPRETERS
declare -A INTERPRETER_VERSIONS

find_interpreters() {
    # Python
    if command -v python3 &>/dev/null; then
        INTERPRETERS[python]="$(command -v python3)"
        INTERPRETER_VERSIONS[python]="$(python3 --version 2>&1)"
        color "  Python: ${INTERPRETER_VERSIONS[python]}" "$GRAY"
    elif command -v python &>/dev/null; then
        INTERPRETERS[python]="$(command -v python)"
        INTERPRETER_VERSIONS[python]="$(python --version 2>&1)"
        color "  Python: ${INTERPRETER_VERSIONS[python]}" "$GRAY"
    fi

    # Lua
    local lua_cmd=""
    for cmd in lua luajit lua54 lua53; do
        if command -v "$cmd" &>/dev/null; then
            lua_cmd="$cmd"
            break
        fi
    done
    if [[ -n "$lua_cmd" ]]; then
        INTERPRETERS[lua]="$(command -v "$lua_cmd")"
        INTERPRETER_VERSIONS[lua]="$("$lua_cmd" -v 2>&1 | head -1)"
        color "  Lua: ${INTERPRETER_VERSIONS[lua]}" "$GRAY"
    fi

    # Ruby
    if command -v ruby &>/dev/null; then
        INTERPRETERS[ruby]="$(command -v ruby)"
        INTERPRETER_VERSIONS[ruby]="$(ruby --version 2>&1)"
        color "  Ruby: ${INTERPRETER_VERSIONS[ruby]}" "$GRAY"
    fi
}

# Run a single benchmark, printing the elapsed time to stdout
# Returns via global: BENCH_WALL_TIME, BENCH_SELF_TIME, BENCH_SUCCESS
run_benchmark() {
    local executable="$1"
    local script="$2"

    BENCH_WALL_TIME=""
    BENCH_SELF_TIME=""
    BENCH_SUCCESS=false

    local start end output
    start=$(date +%s%N 2>/dev/null || python3 -c 'import time; print(int(time.time()*1e9))')
    if output=$("$executable" "$script" 2>&1); then
        end=$(date +%s%N 2>/dev/null || python3 -c 'import time; print(int(time.time()*1e9))')
        BENCH_WALL_TIME=$(echo "scale=6; ($end - $start) / 1000000000" | bc)
        BENCH_SUCCESS=true

        # Try to extract self-reported "elapsed: X" from output
        local self_time
        self_time=$(echo "$output" | grep -oP 'elapsed:\s*\K[\d.]+' | head -1 || true)
        if [[ -n "$self_time" ]]; then
            BENCH_SELF_TIME="$self_time"
        fi
    fi
}

# Get list of available benchmarks (*.wren files, excluding api_* and *_gc.wren)
get_available_benchmarks() {
    local files
    files=$(find "$SCRIPT_DIR" "$UPSTREAM_DIR" -maxdepth 1 -name '*.wren' -printf '%f\n' | \
        grep -v '^api_' | grep -v '_gc\.wren$' | sed 's/\.wren$//' | sort -u)
    echo "$files"
}

# Path of a benchmark, which is either here or in upstream's directory.
benchmark_file() {
    if [[ -f "$SCRIPT_DIR/$1" ]]; then
        echo "$SCRIPT_DIR/$1"
    else
        echo "$UPSTREAM_DIR/$1"
    fi
}

# Helper: compute minimum of space-separated numbers
min_of() {
    echo "$@" | tr ' ' '\n' | sort -g | head -1
}

# Helper: compute average of space-separated numbers
avg_of() {
    local sum=0 count=0
    for v in $@; do
        sum=$(echo "$sum + $v" | bc)
        count=$((count + 1))
    done
    if [[ $count -gt 0 ]]; then
        echo "scale=6; $sum / $count" | bc
    else
        echo "0"
    fi
}

# Main
main() {
    printf "\n"
    color "=== Wren Benchmark Suite ===" "$CYAN"
    color "Repository: $REPO_ROOT" "$GRAY"
    echo

    color "Locating interpreters..." "$WHITE"
    WREN_RS=$(find_wren_rs)
    color "  wren-rs: $WREN_RS" "$GRAY"

    # Check for wren-rc (Rust compiler + C VM)
    WREN_RC=$(find_wren_rc)
    if [[ -n "$WREN_RC" ]]; then
        color "  wren-rc: $WREN_RC" "$GRAY"
    fi

    # Check for original wren (C)
    WREN_C=""
    if [[ -n "$WREN_C_PATH" && -x "$WREN_C_PATH" ]]; then
        WREN_C="$WREN_C_PATH"
        color "  wren (C): $WREN_C" "$GRAY"
    fi

    find_interpreters

    # Determine which benchmarks to run
    local available
    available=$(get_available_benchmarks)

    local selected=()
    if [[ -n "$BENCHMARKS" ]]; then
        IFS=',' read -ra requested <<< "$BENCHMARKS"
        for b in "${requested[@]}"; do
            if echo "$available" | grep -qx "$b"; then
                selected+=("$b")
            else
                color "Warning: benchmark '$b' not found, skipping" "$YELLOW"
            fi
        done
    else
        while IFS= read -r line; do
            selected+=("$line")
        done <<< "$available"
    fi

    printf "\n"
    color "Benchmarks to run: ${selected[*]}" "$WHITE"
    color "Iterations per benchmark: $ITERATIONS" "$WHITE"
    echo

    # Results: stored as "lang:benchmark" -> "time1 time2 time3"
    declare -A RESULTS
    # Track which languages had any results
    declare -A SEEN_LANGS

    local languages=("wren-rs" "wren-rc" "wren-c" "python" "lua" "ruby")

    for benchmark in "${selected[@]}"; do
        printf "\n"
        color "--- $benchmark ---" "$YELLOW"

        for lang in "${languages[@]}"; do
            local file="" exe=""

            case $lang in
                wren-rs)
                    file="$(benchmark_file "$benchmark.wren")"
                    exe="$WREN_RS"
                    ;;
                wren-rc)
                    file="$(benchmark_file "$benchmark.wren")"
                    exe="$WREN_RC"
                    ;;
                wren-c)
                    file="$(benchmark_file "$benchmark.wren")"
                    exe="$WREN_C"
                    ;;
                python)
                    file="$(benchmark_file "$benchmark.py")"
                    exe="${INTERPRETERS[python]:-}"
                    ;;
                lua)
                    file="$(benchmark_file "$benchmark.lua")"
                    exe="${INTERPRETERS[lua]:-}"
                    ;;
                ruby)
                    file="$(benchmark_file "$benchmark.rb")"
                    exe="${INTERPRETERS[ruby]:-}"
                    ;;
            esac

            [[ -z "$exe" || ! -f "$file" ]] && continue

            color_n "  Running $lang... " "$WHITE"

            local times=()
            for (( i=0; i<ITERATIONS; i++ )); do
                run_benchmark "$exe" "$file"
                if [[ "$BENCH_SUCCESS" == true ]]; then
                    local t="${BENCH_SELF_TIME:-$BENCH_WALL_TIME}"
                    times+=("$t")
                fi
            done

            if [[ ${#times[@]} -gt 0 ]]; then
                local avg min
                avg=$(avg_of "${times[@]}")
                min=$(min_of "${times[@]}")
                RESULTS["$lang:$benchmark"]="${times[*]}"
                SEEN_LANGS["$lang"]=1
                printf "${GREEN}%.3fs (min: %.3fs)${NC}\n" "$avg" "$min"
            else
                color "FAILED" "$RED"
            fi
        done
    done

    # Collect languages that produced results, in order
    local result_langs=()
    for lang in "${languages[@]}"; do
        [[ -n "${SEEN_LANGS[$lang]:-}" ]] && result_langs+=("$lang")
    done

    # Print summary table
    printf "\n\n"
    color "=== Summary (average times in seconds) ===" "$CYAN"
    echo

    # Header
    printf "${WHITE}%-20s" "Benchmark"
    for lang in "${result_langs[@]}"; do
        printf "%12s" "$lang"
    done
    printf "${NC}\n"
    printf "${GRAY}"
    local hdr_len=$(( 20 + 12 * ${#result_langs[@]} ))
    printf '%*s' "$hdr_len" '' | tr ' ' '-'
    printf "${NC}\n"

    # Rows
    for benchmark in $(printf '%s\n' "${selected[@]}" | sort); do
        printf "%-20s" "$benchmark"
        for lang in "${result_langs[@]}"; do
            local key="$lang:$benchmark"
            if [[ -n "${RESULTS[$key]:-}" ]]; then
                local avg
                avg=$(avg_of ${RESULTS[$key]})
                printf "%12.3f" "$avg"
            else
                printf "%12s" "-"
            fi
        done
        printf "\n"
    done

    # Speedup comparison vs wren-rs
    printf "\n\n"
    color "=== Speedup vs wren-rs (higher = wren-rs is faster) ===" "$CYAN"
    echo

    local compare_langs=()
    for lang in "${result_langs[@]}"; do
        [[ "$lang" != "wren-rs" ]] && compare_langs+=("$lang")
    done

    printf "${WHITE}%-20s" "Benchmark"
    for lang in "${compare_langs[@]}"; do
        printf "%12s" "$lang"
    done
    printf "${NC}\n"
    printf "${GRAY}"
    local hdr_len2=$(( 20 + 12 * ${#compare_langs[@]} ))
    printf '%*s' "$hdr_len2" '' | tr ' ' '-'
    printf "${NC}\n"

    for benchmark in $(printf '%s\n' "${selected[@]}" | sort); do
        local rs_key="wren-rs:$benchmark"
        [[ -z "${RESULTS[$rs_key]:-}" ]] && continue

        local rs_avg
        rs_avg=$(avg_of ${RESULTS[$rs_key]})

        printf "%-20s" "$benchmark"
        for lang in "${compare_langs[@]}"; do
            local key="$lang:$benchmark"
            if [[ -n "${RESULTS[$key]:-}" ]]; then
                local lang_avg speedup
                lang_avg=$(avg_of ${RESULTS[$key]})
                speedup=$(echo "scale=2; $lang_avg / $rs_avg" | bc)
                printf "%11sx" "$speedup"
            else
                printf "%12s" "-"
            fi
        done
        printf "\n"
    done

    printf "\n"
    color "Done!" "$GREEN"
}

main
