"""Isolated two-run sensor regression: only short-lived Python stubs are launched."""
import csv
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from unittest import mock

import performance as p


def main():
    real_popen = subprocess.Popen
    original_environment = dict(os.environ)
    with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as tmp:
        root = Path(tmp).resolve()
        p.ROOT = p.LOGS = root
        # A venv python.exe can be a redirector; identity must match the running image.
        python_exe = str(Path(getattr(sys, '_base_executable', sys.executable)).resolve())
        p.EXE = Path(python_exe)
        assert p.open_runner(os.getpid(), root / 'invalid.exe') is None
        # Existing captures must not be claimed as fresh runs.
        (root / f'flow-existing-{os.getpid()}.csv').touch()
        runner_code = (
            "import os,time,pathlib;"
            "pathlib.Path(f'flow-{time.time_ns()}-{os.getpid()}.csv').touch();"
            "time.sleep(2.3)"
        )
        launcher_code = (
            "import subprocess,sys,time,pathlib\n"
            "for index in range(2):\n"
            f"    child=subprocess.Popen([sys.executable,'-I','-c',{runner_code!r}])\n"
            "    child.wait()\n"
            "    time.sleep(0.6)\n"
            "pathlib.Path('launcher-completed.txt').write_text('two runners completed')\n"
        )
        launched = []
        started = time.monotonic()

        def stub(cmd, cwd, env):
            assert cmd == [str(p.LAUNCHER)] and cwd == root
            assert env['LARP_WATER_FLOW'] == '1'
            assert len(launched) == 0, 'launch() started more than one launcher'
            process = real_popen([python_exe, '-I', '-c', launcher_code], cwd=cwd, env=env)
            launched.append(process)
            real_poll = process.poll

            def bounded_poll():
                if time.monotonic() - started > 15:
                    raise AssertionError('sensor did not automatically stop within 15 seconds')
                return real_poll()

            process.poll = bounded_poll
            return process

        try:
            with mock.patch.object(p, 'settings', return_value=dict(os.environ, LARP_WATER_FLOW='1')), \
                    mock.patch.object(p.subprocess, 'Popen', new=stub):
                p.launch()
            elapsed = time.monotonic() - started
            assert len(launched) == 1
            assert launched[0].poll() == 0, 'sensor returned before launcher lifetime ended'
            assert (root / 'launcher-completed.txt').is_file()
            flows = [f for f in root.glob('flow-*.csv') if 'existing' not in f.name]
            assert len(flows) == 2, f'expected two real runner stubs, got {len(flows)}'
            assert len(list(root.glob('gpu-*.csv'))) == 2, 'did not capture both consecutive runs'
            assert len(list(root.glob('plan-*.txt'))) == 2
            counts = []
            previous_qpc = None
            for flow in sorted(flows):
                pid = flow.stem.rsplit('-', 1)[-1]
                with (root / f'gpu-{pid}.csv').open() as fp:
                    reader = csv.DictReader(fp)
                    assert reader.fieldnames == p.FIELDS
                    rows = list(reader)
                assert len(rows) >= 2
                assert all(0 <= int(r['util_pct']) <= 100 and int(r['graphics_mhz']) > 0 for r in rows)
                stamps = [int(r['qpc']) for r in rows]
                assert all(a < b for a, b in zip(stamps, stamps[1:]))
                if previous_qpc is not None:
                    assert previous_qpc < stamps[0], 'runs overlap or have invalid timebases'
                previous_qpc = stamps[-1]
                plan = (root / f'plan-{flow.stem[5:]}.txt').read_text()
                assert 'At start ' in plan and 'At exit ' in plan
                counts.append(len(rows))
            assert dict(os.environ) == original_environment, 'parent environment changed'
            assert elapsed < 15
            print(f'PASS two consecutive flow launches in one launcher lifetime; auto stop; '
                  f'identity, NVML columns, QPC, plan logs, environment isolation; rows={counts}; {elapsed:.2f}s')
        finally:
            for process in launched:
                # This is exclusively our local Python launcher stub.
                if process.returncode is None:
                    process.terminate()
                process.wait(timeout=5)
            # Any stub child already launched exits itself within 2.3 seconds.
            if not (root / 'launcher-completed.txt').exists():
                time.sleep(2.5)


if __name__ == '__main__':
    main()
