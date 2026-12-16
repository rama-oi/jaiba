#!/usr/bin/env python3
"""Exercise Ctrl+K through a real PTY with a test-only synthetic provider."""
import fcntl
import os
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time

with tempfile.TemporaryDirectory(prefix="jaiba-ctrlk-") as directory:
    database = os.path.join(directory, "synthetic.kdbx")
    config = os.path.join(directory, "config.toml")
    with open(config, "w", encoding="utf-8") as output:
        output.write(f'default_database = "{database}"\n'
                     '[authentication]\nmethod = "yubikey"\n'
                     '[yubikey]\nslot = 2\n')
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
    before = termios.tcgetattr(slave)
    env = os.environ.copy()
    env.update(JAIBA_CONFIG_PATH=config, JAIBA_TEST_PTY_DB=database,
               JAIBA_TEST_PTY_SUCCESS="1", TERM="xterm-256color")
    process = subprocess.Popen([sys.argv[1], "--exact", "app::lifecycle_tests::pty_child_entry", "--nocapture"],
                               stdin=slave, stdout=slave, stderr=slave, env=env)
    data = b""
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and process.poll() is None and b"synthetic-entry" not in data:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert b"synthetic-entry" in data, "synthetic vault did not unlock"
        scenario = sys.argv[2] if len(sys.argv) > 2 else "index"
        if scenario in ("editing", "saving", "retry"):
            def until(marker):
                global data
                start = len(data)
                end = time.monotonic() + 8
                while marker not in data[start:] and time.monotonic() < end:
                    if select.select([master], [], [], 0.05)[0]:
                        data += os.read(master, 65536)
                assert marker in data[start:], marker
            with open(database, "rb") as source:
                original = source.read()
            os.write(master, b"\x01")
            until(b"Before")
            os.write(master, b"\x19")
            until(b"Password")
            os.write(master, b"\rtestdraft")
            time.sleep(0.1)
            if scenario != "editing":
                os.write(master, b"\r\x1b")
                until(b"Save")
                os.write(master, b"y")
                until(b"Saving")
                if scenario == "retry":
                    os.write(master, b"\x1b")
                    until(b"Retry")
                    assert open(database, "rb").read() == original
                    os.write(master, b"r")
                    until(b"testdraft")
                    assert open(database, "rb").read() != original
        elif scenario == "search":
            os.write(master, b"synthetic")
            time.sleep(0.25)
            while select.select([master], [], [], 0)[0]:
                data += os.read(master, 65536)
        elif scenario == "details":
            details_offset = len(data)
            os.write(master, b"\r")
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline and process.poll() is None and b"Password" not in data[details_offset:]:
                if select.select([master], [], [], 0.05)[0]:
                    data += os.read(master, 65536)
            assert b"Password" in data[details_offset:], "details did not open"
        offset = len(data)
        os.write(master, b"\x0b")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None and b"authenticate" not in data[offset:]:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert b"authenticate" in data[offset:], "Ctrl+K did not show locked state"
        if scenario in ("editing", "saving"):
            assert open(database, "rb").read() == original
        os.write(master, b"\x1b")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert process.poll() == 0, "application did not exit cleanly"
        assert termios.tcgetattr(slave) == before, "terminal mode not restored"
        print(f"PTY_CTRL_K_{scenario.upper()}=PASS")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)
