#!/usr/bin/env python3
"""Exercise the test-only application binary with a supervised fake worker."""
import fcntl
import hashlib
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

with tempfile.TemporaryDirectory(prefix="jaiba-pty-worker-") as directory:
    database = os.path.join(directory, "synthetic.kdbx")
    config = os.path.join(directory, "config.toml")
    pid_file = os.path.join(directory, "worker.pid")
    with open(config, "w", encoding="utf-8") as output:
        output.write(f'default_database = "{database}"\n'
                     '[authentication]\nmethod = "yubikey"\n'
                     '[yubikey]\nslot = 2\ntouch_timeout_seconds = 30\n')
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
    before = termios.tcgetattr(slave)
    env = os.environ.copy()
    env.update(JAIBA_CONFIG_PATH=config, JAIBA_TEST_PTY_DB=database,
               JAIBA_TEST_WORKER_PID=pid_file, TERM="xterm-256color")
    process = subprocess.Popen([sys.argv[1], "--exact", "app::lifecycle_tests::pty_child_entry", "--nocapture"],
                               stdin=slave, stdout=slave, stderr=slave, env=env)
    data = b""
    worker = None
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
            if os.path.exists(pid_file) and b"YubiKey" in data:
                with open(pid_file, encoding="ascii") as source:
                    worker = int(source.read())
                break
        assert worker is not None, "simulated worker did not start"
        with open(database, "rb") as source:
            initial = hashlib.sha256(source.read()).digest()
        os.write(master, b"\x1b")
        deadline = time.monotonic() + 5
        reaped = False
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
            try:
                os.kill(worker, 0)
            except ProcessLookupError:
                reaped = True
                break
        assert reaped, "cancelled worker was not reaped"
        # Allow the event loop to observe the worker's completed result.
        time.sleep(0.3)
        os.write(master, b"\x1b")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert process.poll() == 0, "application did not exit cleanly"
        assert termios.tcgetattr(slave) == before, "terminal mode not restored"
        with open(database, "rb") as source:
            assert hashlib.sha256(source.read()).digest() == initial, "database changed"
        print("PTY_ACTIVE_WORKER_CANCEL_REAP_EXIT=PASS")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        if worker is not None:
            try:
                os.kill(worker, 0)
            except ProcessLookupError:
                pass
            else:
                os.kill(worker, signal.SIGKILL)
        os.close(master)
        os.close(slave)
