#!/usr/bin/env python3
"""Exercise configured-vault selection without opening a database or USB."""
import fcntl
import os
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time

with tempfile.TemporaryDirectory(prefix="jaiba-vaults-") as directory:
    config = os.path.join(directory, "config.toml")
    with open(config, "w", encoding="utf-8") as output:
        output.write(f'[[vaults]]\nname="personal"\npath="{directory}/p.kdbx"\n'
                     f'[[vaults]]\nname="other"\npath="{directory}/other.kdbx"\n'
                     f'[[vaults]]\nname="work"\npath="{directory}/w.kdbx"\n'
                     'authentication="yubikey"\nyubikey_slot=2\n')
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
    before = termios.tcgetattr(slave)
    env = os.environ.copy()
    env.update(JAIBA_CONFIG_PATH=config, TERM="xterm-256color")
    process = subprocess.Popen(["target/release/jaiba", "--slim"], stdin=slave,
                               stdout=slave, stderr=slave, env=env)
    data = b""
    try:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None and b"personal" not in data:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert b"personal" in data, "first vault not displayed"
        offset = len(data)
        os.write(master, b"\x16")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and b"work" not in data[offset:]:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert all(label in data[offset:] for label in (b"Select vault", b"other", b"work"))
        os.write(master, b"\x1b")
        offset = len(data)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and b"personal" not in data[offset:]:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert b"personal" in data[offset:]
        offset = len(data)
        os.write(master, b"\x16jj\r")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None and b"YubiKey slot" not in data[offset:]:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert b"YubiKey slot" in data[offset:], "vault switch not displayed"
        os.write(master, b"\x1b")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None:
            if select.select([master], [], [], 0.05)[0]:
                data += os.read(master, 65536)
        assert process.poll() == 0 and termios.tcgetattr(slave) == before
        print("PTY_CONFIGURED_VAULT_SWITCH=PASS")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)
