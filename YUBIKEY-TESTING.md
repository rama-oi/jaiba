# Experimental YubiKey unlock and saving

This build can **replace a YubiKey database**. Saving preserves KDBX 4.0 or 4.1. Unsupported extensions can make a vault read-only. Do not use a
production vault. Configuration does not change a database's credentials.
The software cannot verify that a slot requires touch; configure and verify
touch separately before relying on it. Touch indicates presence, not identity.
Possession of the database and a matching key may grant access. Losing all
keys carrying the required HMAC secret can permanently prevent access.

Build on macOS with Rust and Homebrew libusb already installed:

```sh
cargo build --locked --release --features yubikey
```

Run the commands from the Jaiba repository directory. If YubiKey Manager is
already installed, `ykman list` is a read-only way to list connected keys;
this test does not require installing it or changing any slot.

The resulting binary dynamically links Homebrew libusb. The standard build,
without `--features yubikey`, rejects hardware authentication configuration.

For testing, create a **new disposable KDBX4 database** in KeePassXC with
YubiKey challenge-response as its only credential. Use an already provisioned,
touch-required OTP slot; do not overwrite or reset a slot for this test. Store
the disposable database at the test path below. The exact KeePassXC workflow
and compatibility remain to be verified with the installed version.

Prepare the isolated directory and configuration in a terminal:

```sh
jaiba_test_dir="$(mktemp -d "${TMPDIR:-/tmp}/jaiba-test.XXXXXXXX")"
printf 'Test directory: %s\n' "$jaiba_test_dir"
printf 'default_database = "%s/test.kdbx"\n[authentication]\nmethod = "yubikey"\n[yubikey]\nslot = 2\ntouch_timeout_seconds = 30\n' "$jaiba_test_dir" > "$jaiba_test_dir/config.toml"
printf 'Create the disposable KeePassXC database at %s/test.kdbx\n' "$jaiba_test_dir"
```

Create the disposable database in KeePassXC at the displayed path. Then, in
the **same terminal**, verify the file exists:

In KeePassXC, create a new KDBX4 database and select the already provisioned
YubiKey challenge-response slot under the database's additional protection
settings. Select challenge-response as the only credential if the installed
KeePassXC version permits it. Menu names vary by version. If KeePassXC requires
a password or cannot create that combination, stop: a password-plus-YubiKey
database is not compatible with this YubiKey-only Jaiba mode. Do not remove or
replace credentials on an existing database.

```sh
test -f "$jaiba_test_dir/test.kdbx" && printf 'TEST_DATABASE_EXISTS\n'
```

Only after that succeeds, launch the local binary:

```sh
JAIBA_CONFIG_PATH="$jaiba_test_dir/config.toml" ./target/release/jaiba
```

The configuration also supports `serial = 12345678` and `slot = 1`. An
unknown slot, timeout outside 1–300 seconds, a keyfile, database profiles,
or a misplaced `lock_on_disconnect` inside [yubikey] is rejected. Use a single compatible
key when serial is omitted. Press Escape to cancel; press R to retry. Once
unlocked, Ctrl+K locks; press R to start a fresh authentication. Inactivity locking
also clears the open database. Ctrl+K works during editing and saving.
YubiKey vaults support entry edits, deletion, archive and import. Password
change, export and arbitrary additional tabs remain disabled in hardware mode.

Named vaults can instead use `[[vaults]]` entries with `name`, `path`, and
`authentication = "yubikey"`; the optional fields are `yubikey_slot`,
`yubikey_serial`, and `yubikey_touch_timeout_seconds`. Use `authentication =
"password"` and an optional `keyfile` for password vaults. Do not mix named
vaults with global database, keyfile or authentication settings. Ctrl+V lists configured
vaults. Use ↑/↓ or j/k to navigate, Enter to select and Esc to cancel.
Opening the list cancels a pending hardware login. Press R to retry. Switching is blocked for unsaved changes or multiple open
tabs. For primary and backup configuration see [the operator guide](docs/backup-yubikey.md).

[Final validation](docs/yubikey-final-validation.md) records physical results for the tested binary. KeePassium Pro 2.6.177 passed with one key connected at a time. Simultaneous keys previously caused intermittent save errors. Disable **Settings → Data Protection → Cache Derived Encryption Keys** in KeePassium for a fresh hardware challenge on every new unlock. Test on local disposable copies. Verify each spare before relying on it. Reprogramming a slot can make the current database and earlier recovery points inaccessible.

Locking drops the application's active database and entry state, but does not
guarantee that all copies in memory have been overwritten. Copied credentials
remain subject to the configured clipboard timer; clipboard managers may keep
copies after it expires. Terminal scrollback and terminal software may also
retain previously displayed content.

## Current release operator procedure

Use the [isolated backup, disconnect and interoperability procedure](docs/backup-yubikey.md) for this release. It overrides the default backup location for testing. Set `lock_on_disconnect` in each YubiKey vault or at the top level in standalone mode. macOS enables monitoring by default. A monitor failure requires a new unlock.

## Additional editing checks with a disposable copy

Physical KDBX 4.0 saving was demonstrated on a disposable vault. KeePassXC writes remain pending. Keep the
original closed, backed up and unchanged. Confirm recovery access independently.
Run this in zsh from the repository. Set TEST_COPY and replace the example serial 12345678 first. The test directory must remain local.
Do not use a production vault. Stop on any failed command.

```sh
umask 077
trial="$(mktemp -d /private/tmp/jaiba-save.XXXXXXXX)" &&
bin="$PWD/target/release/jaiba" &&
cp "${TEST_COPY:?Set TEST_COPY to a disposable KDBX}" "$trial/test.kdbx" &&
chmod 600 "$trial/test.kdbx" &&
cp "$trial/test.kdbx" "$trial/original.kdbx" &&
printf '[[vaults]]\nname="yubikey"\npath="%s/test.kdbx"\nauthentication="yubikey"\nyubikey_slot=2\nyubikey_serial=12345678\nyubikey_touch_timeout_seconds=30\nbackup_directory="%s/backups"\n' "$trial" "$trial" > "$trial/config.toml" &&
printf 'Isolated directory %s\n' "$trial" &&
JAIBA_CONFIG_PATH="$trial/config.toml" "$bin"
```

1. Touch to unlock. Press Ctrl+A, then Ctrl+Y to accept draft disposal on
   lock. Enter edits the title. Type `jaiba-disposable`, press Enter, Esc and Y.
   Touch as requested until Saved appears. Exit with Esc from the list.
2. Run the next block to preserve the saved version and reopen it.

```sh
cp "$trial/test.kdbx" "$trial/before-cancel.kdbx" &&
printf 'In another terminal run: cmp "%s/before-cancel.kdbx" "%s/test.kdbx" && echo CANCEL_PASS\n' "$trial" "$trial" &&
JAIBA_CONFIG_PATH="$trial/config.toml" "$bin"
```

3. Find the entry, press Enter twice and Ctrl+Y. Append `-edited`, press Enter,
   Esc and Y. Press Esc at the first touch prompt. Wait for Retry. Run the
   printed comparison in a second terminal before auto-lock. Require CANCEL_PASS.
4. Press R to retry and touch for each request. Require Saved. Lock with
   Ctrl+K and use R to reauthenticate. Check the edited entry and quit Jaiba.
5. Open only the copy with the next command. Use the same slot. Check the
   entry, edit its notes in KeePassXC, save, close the database and quit KeePassXC.

```sh
open -a KeePassXC "$trial/test.kdbx"
```

6. Reopen in Jaiba, verify the notes and test Ctrl+K during search and details.
   Quit. Run the popup command inside tmux in the same shell and repeat the
   lock and fresh authentication check.

```sh
JAIBA_CONFIG_PATH="$trial/config.toml" "$bin"
tmux display-popup -w 90% -h 90% -E "JAIBA_CONFIG_PATH='$trial/config.toml' '$bin'"
```

On any failure retain the encrypted copies for diagnosis. To test recovery,
close both applications and copy original.kdbx to a fresh local name. Verify
that copy opens with the matching hardware before relying on any saved version.
Remove disposable copies after testing. Backups contain the previous committed file. There is no draft journal.

## Save authorization and limits

Ctrl+Y accepts one edit. Ctrl+T accepts all edits in this tab until lock or close. Esc declines. Ctrl+K, monitored disconnect
or inactivity drops the draft even after a failure, invalidates the receiver,
and requires fresh authentication. No encrypted recovery credential is cached.
A process crash loses pending edits. Esc during saving cancels before commit.
R retries the staged changes. Ordinary quit, further edits and vault switching
are blocked during saving and after failure. Conflicts cannot be forced through
Retry. Reopen the current database and reapply changes after reconciliation.

At unlock Jaiba records SHA-256 over the exact encrypted input and local file
metadata. The save task takes a nonblocking advisory lock on the original.
The supervised USB process handles discovery and challenges. Each request uses the
serial selected at unlock, configured slot and per-request timeout. The
original challenge authenticates the token. KDBX4 dump generates a fresh
random KDF seed. Independent parse of the encrypted candidate challenges the
token again with that new seed. No password fallback is used. Keep the same
device attached and never reprogram the slot during this sequence.

The task creates a random exclusive sibling, restricts Unix mode to owner
access, writes ciphertext, flushes and syncs, checks exact readback, reopens
and compares the full parsed database with the intended model. This covers
attachment bytes, protection flags, history, metadata and cryptographic settings.
Model equality alone cannot establish fidelity for unrecognized extensions.
The task rechecks the source fingerprint. Only a live one-shot receiver for
the same tab, vault, path and revision can publish it. The event loop checks
both file identities and metadata immediately before rename. Successful
rename is the commit boundary. Directory sync failure is a committed save
with a warning. A queued key becomes a cancellation only when dispatched.

macOS rename(2) provides atomic namespace replacement for this same-directory
operation. flock(2) coordinates cooperating local writers only. External
writers can still race the final check and rename. File and directory sync
do not establish power-loss durability or cloud replication. See fsync(2)
and F_FULLFSYNC. The event loop performs final metadata checks and rename, which can
incur filesystem latency. Directory sync runs asynchronously after commit. Unix group and other access is intentionally
removed. ACLs, owner changes, hard links and extended attributes are not
preserved as a set. Use a private local directory. Normal failures remove
the staged file. Abrupt termination may leave an encrypted .jaiba-*.tmp file.
Inspect it only after all writers exit. Do not treat it as a verified backup.
The background task can hold a decrypted snapshot until an in-progress
library call finishes. Complete memory wiping and iCloud safety are not guaranteed.

## Backup YubiKeys

Set `yubikey_backup_serials` alongside an explicit `yubikey_serial` in a hardware vault. All devices must already share the same HMAC secret and slot. See [selection, recovery and isolated physical checks](docs/backup-yubikey.md).
