# Verifying a recovery point

Use a private local backup directory outside the database synchronization folder. Jaiba keeps ten encrypted revisions per canonical database path by default. Each save verifies the previous encrypted bytes and checks the source again before publishing the candidate. A failed backup prevents replacement. Extra copies can remain after cancellation or post-commit cleanup failure.

Check a recovery point against a known SHA-256 digest and open a detached copy with the original credentials. Review entries, files and history before selecting a replacement. Backups preserve the old credential requirements. Never reprogram the only working slot. See [the physical test and recovery guide](backup-yubikey.md) and [validation limits](yubikey-final-validation.md).
