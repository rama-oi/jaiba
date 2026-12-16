#!/usr/bin/env python3
"""Read-only executable smoke test; does not open a database or access USB."""
import fcntl
import os
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time

with tempfile.TemporaryDirectory(prefix="jaiba-pty-") as directory:
    config = os.path.join(directory, "config.toml")
    with open(config, "w", encoding="utf-8") as output:
        output.write(f'default_database = "{directory}/missing.kdbx"\n'
                     '[authentication]\nmethod = "yubikey"\n'
                     '[yubikey]\nslot = 2\n')
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
    before = termios.tcgetattr(slave)
    env = os.environ.copy()
    env.update(JAIBA_CONFIG_PATH=config, TERM="xterm-256color")
    process = subprocess.Popen(["target/release/jaiba", "--slim"], stdin=slave,
                               stdout=slave, stderr=slave, env=env)
    data = b""
    sent = False
    deadline = time.monotonic() + 5
    try:
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                data += os.read(master, 65536)
            if b"Database not found" in data and not sent:
                os.write(master, b"\x1b")
                sent = True
        if process.poll() is None:
            raise RuntimeError("application did not exit")
        assert process.returncode == 0 and sent
        assert termios.tcgetattr(slave) == before
        while select.select([master], [], [], 0)[0]:
            data += os.read(master, 65536)
        assert b"YubiKey" in data and b"\x1b[?1049l" in data
        print("PTY_DRAW_ESCAPE_TERMINAL_RESTORE=PASS")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)
