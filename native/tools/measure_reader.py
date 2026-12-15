"""Measure the Windows release test harness with optional single-CPU contention."""

import argparse
import ctypes
import os
import re
import statistics
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path


def measure(executable: Path, demo: Path, count: int) -> None:
    args = [str(executable), '--exact', 'tests::native_reader_journey', '--ignored', '--nocapture']
    env = {k: v for k, v in os.environ.items() if not k.startswith('READER_')}
    env.pop('SLINT_DEBUG_PERFORMANCE', None)
    env['READER_DEMO'] = str(demo)

    def run(**options: str) -> str:
        result = subprocess.run(args, env=env | options, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, encoding='utf8', errors='replace', timeout=60)
        print(result.stdout, flush=True)
        result.check_returncode()
        if 'test result: ok. 1 passed' not in result.stdout:
            raise RuntimeError('Native reader test did not run')
        return result.stdout

    for _ in range(count):
        report = run(READER_MEASURE='1', READER_MEASURE_AUDIO='1')
        if not all(field in report for field in ('Reader ready_ms=', 'Audio first_ms=', 'Chapter switches n=40')):
            raise RuntimeError('Incomplete Reader measurements')
    report = run(READER_MEASURE_SCROLL='1', SLINT_DEBUG_PERFORMANCE='refresh_lazy,console')
    samples = [float(x) for x in re.findall(r'average frames per second: ([\d.]+)', report)]
    if len(samples) < 5 or 'wheel_events=' not in report:
        raise RuntimeError('Incomplete renderer measurements')
    print(f'Scroll middle median_fps={statistics.median(samples[1:-1]):g} samples={len(samples)-2}')


@contextmanager
def contention():
    # Windows child processes inherit the affinity mask. Only this harness and
    # its children are pinned. Measure a matched baseline before adding load.
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel.GetCurrentProcess.restype = ctypes.c_void_p
    process = ctypes.c_void_p(kernel.GetCurrentProcess())
    current = ctypes.c_size_t()
    system = ctypes.c_size_t()
    if not kernel.GetProcessAffinityMask(process, ctypes.byref(current), ctypes.byref(system)):
        raise ctypes.WinError(ctypes.get_last_error())
    cpu = current.value.bit_length() - 1
    if current.value.bit_count() < 2:
        raise RuntimeError('At least two available logical CPUs are required')
    if not kernel.SetProcessAffinityMask(process, ctypes.c_size_t(1 << cpu)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        print(f'Single logical CPU {cpu}, baseline', flush=True)
        yield
    finally:
        if not kernel.SetProcessAffinityMask(process, current):
            raise ctypes.WinError(ctypes.get_last_error())


@contextmanager
def competing_thread():
    stop = threading.Event()
    active = threading.Event()

    def work() -> None:
        started = time.perf_counter()
        cpu = time.thread_time()
        active.set()
        while not stop.is_set():
            sum(range(4096))
        ratio = (time.thread_time() - cpu) / (time.perf_counter() - started)
        print(f'Competing thread CPU time / elapsed={ratio:.1%}', flush=True)

    thread = threading.Thread(target=work, daemon=True)
    thread.start()
    try:
        if not active.wait(5):
            raise RuntimeError('Failed to start local load')
        print('Same logical CPU, one competing thread', flush=True)
        yield
    finally:
        stop.set()
        thread.join()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('executable', type=Path, help='Cargo test executable from the release build log')
    parser.add_argument('--demo', type=Path, default=Path('target/m2-demo'))
    parser.add_argument('--runs', type=int, default=5, choices=range(1, 11))
    parser.add_argument('--contention', action='store_true', help='Run a matched pair on one logical CPU')
    args = parser.parse_args()
    if sys.platform != 'win32' or not (args.demo / 'lighthouse' / 'project.db').is_file():
        parser.error('Requires Windows and a Lighthouse demo directory')
    exe = args.executable.resolve(strict=True)
    if not re.fullmatch(r'story_audiobook_native-[0-9a-f]+\.exe', exe.name):
        parser.error('Expected the release test executable')
    demo = args.demo.resolve()
    if args.contention:
        with contention():
            measure(exe, demo, args.runs)
            with competing_thread():
                measure(exe, demo, args.runs)
    else:
        measure(exe, demo, args.runs)


if __name__ == '__main__':
    main()
