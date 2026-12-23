#!/usr/bin/env python3
"""Compares Wren executables on upstream's benchmarks.

Each executable is run with the path of a script. All are compared with the
first one, whose output is expected of the others:

    compare.py c=path/to/wren_test rust=target/release/examples/run
"""

import argparse
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

BENCHMARKS = (
    "fib for method_call binary_trees delta_blue map_numeric map_string "
    "string_equals fibers"
).split()
DIRECTORY = Path(__file__).resolve().parents[3] / "ext/wren/test/benchmark"
COUNTER = "instructions:u"


class Measured:
    """All runs of one executable with one benchmark."""

    def __init__(self):
        self.times = []
        self.peak = None
        self.instructions = None
        self.output = None
        self.problem = None


def run(command, timeout):
    """Returns what went wrong or None, the output, and the time in seconds."""
    start = time.perf_counter()
    try:
        done = subprocess.run(
            command, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout
        )
    except subprocess.TimeoutExpired:
        return f"no result after {timeout:.0f} s", "", timeout
    elapsed = time.perf_counter() - start
    problem = None
    if done.returncode != 0:
        lines = done.stderr.decode("utf-8", "replace").strip().splitlines()
        problem = f"exit code {done.returncode}: {''.join(lines[:1])[:100]}"
    return problem, done.stdout.decode("utf-8", "replace"), elapsed


def peak_memory(command, timeout):
    """Peak memory in bytes, or None if the system doesn't tell.

    The usage that `wait4` reports is at least that of this script, which the
    child process starts as a copy of. So this reads it while the child runs.
    """
    null = subprocess.DEVNULL
    peak = None
    with subprocess.Popen(command, stdin=null, stdout=null, stderr=null) as process:
        status = Path(f"/proc/{process.pid}/status")
        deadline = time.perf_counter() + timeout
        while process.poll() is None:
            try:
                match = re.search(r"VmHWM:\s*(\d+) kB", status.read_text())
            except OSError:
                break
            peak = int(match.group(1)) * 1024 if match else peak
            if time.perf_counter() > deadline:
                process.kill()
            time.sleep(0.0005)
    return peak


def count_instructions(command, timeout):
    """User-mode instructions, or None if they can't be counted."""
    with tempfile.NamedTemporaryFile() as counts:
        perf = ["perf", "stat", "-x", ";", "-e", COUNTER, "-o", counts.name, "--"]
        try:
            subprocess.run(
                perf + command,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=timeout,
                check=True,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        match = re.search(rb"^(\d+);", counts.read(), re.MULTILINE)
        return int(match.group(1)) if match else None


def without_time(output):
    return re.sub(r"^elapsed:.*$", "elapsed", output, flags=re.MULTILINE)


def measure(executables, benchmark, args, seconds):
    script = str(args.directory / f"{benchmark}.wren")
    results = {name: Measured() for name in executables}
    deadline = time.perf_counter() + seconds
    for round_ in range(args.runs):
        # Alternate the order, so that no executable always comes first.
        names = list(executables)
        for name in names if round_ % 2 == 0 else reversed(names):
            result = results[name]
            if result.problem:
                continue
            command = [executables[name], script]
            problem, output, elapsed = run(command, args.timeout)
            result.times.append(elapsed)
            result.output = without_time(output)
            result.problem = problem
        if time.perf_counter() > deadline:
            break
    for name, result in results.items():
        if not result.problem:
            command = [executables[name], script]
            result.peak = peak_memory(command, args.timeout)
            if args.instructions:
                result.instructions = count_instructions(command, args.timeout)
    first = results[next(iter(results))]
    for result in results.values():
        if not (result.problem or first.problem) and result.output != first.output:
            result.problem = "wrong output"
    return results


def ratio(value, reference):
    return f"{value / reference:5.2f}x" if value and reference else "      "


def report(benchmark, results):
    first = results[next(iter(results))]
    if first.problem:
        first = Measured()
    for name, result in results.items():
        line = f"{benchmark:14} {name:12} "
        if result.problem:
            print(line + f"FAILED: {result.problem}")
            continue
        best, median = min(result.times), statistics.median(result.times)
        reference = first.times or [0]
        count = result.instructions
        line += f"{best * 1e3:7.1f} {ratio(best, min(reference))} "
        line += f"{median * 1e3:7.1f} {ratio(median, statistics.median(reference))} "
        line += f"{count / 1e6:9.1f}" if count else f"{'-':>9}"
        line += f" {ratio(count, first.instructions)} "
        line += f"{result.peak / 2**20:7.1f}" if result.peak else f"{'-':>7}"
        line += f" {ratio(result.peak, first.peak)}"
        print(f"{line} {len(result.times):4}")
    sys.stdout.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("executables", nargs="+", metavar="[NAME=]PATH")
    parser.add_argument("-b", "--benchmarks", nargs="+", default=BENCHMARKS)
    parser.add_argument("-d", "--directory", type=Path, default=DIRECTORY)
    parser.add_argument("-r", "--runs", type=int, default=15, help="at most")
    parser.add_argument("-s", "--seconds", type=float, default=50, help="in total")
    parser.add_argument("-t", "--timeout", type=float, default=5, help="per run")
    parser.add_argument(
        "--no-instructions", dest="instructions", action="store_false"
    )
    args = parser.parse_args()
    executables = {}
    for executable in args.executables:
        name, separator, path = executable.partition("=")
        path = path if separator else executable
        name = name if separator else Path(path).name
        if name in executables:
            parser.error(f"{name} is given twice")
        if not os.access(path, os.X_OK):
            parser.error(f"{path} is not executable")
        executables[name] = str(Path(path).resolve())
    if args.runs < 1:
        parser.error("at least one run is needed")

    print(
        f"{'':27} {'best ms':>7} {'':6} {'median':>7} {'':6} {'M instr.':>9} "
        f"{'':6} {'peak MB':>7} {'':6} runs"
    )
    failed = False
    # Leaves time to measure memory and instructions.
    seconds = args.seconds / len(args.benchmarks) * 0.6
    for benchmark in args.benchmarks:
        results = measure(executables, benchmark, args, seconds)
        report(benchmark, results)
        failed = failed or any(result.problem for result in results.values())
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
