# Primary and backup YubiKeys

Use only independently provisioned keys with the same HMAC-SHA1 challenge-response secret in the same slot. A serial authorizes selection. Only a successful KDBX unlock proves the credential. Adding a serial leaves the database unchanged.

```toml
[[vaults]]
name = "yubikey"
path = "/path/to/database.kdbx"
authentication = "yubikey"
yubikey_slot = 2
yubikey_serial = 34567890
yubikey_backup_serials = [12345678, 87654321]
yubikey_touch_timeout_seconds = 30
lock_on_disconnect = true
auto_backup = true
backup_keep = 10
backup_directory = "~/.local/share/jaiba/backups"
```

Replace all illustrative serials. Standalone configuration uses `serial`, `backup_serials` and `slot` in `[yubikey]`. Do not mix standalone and per-vault settings. Backup lists default to empty. A nonempty list requires a primary. All serials must be unique positive u32 values. Password vaults reject these options. Single-device configurations without a serial still require a single compatible device.

The primary wins on automatic discovery. With no primary, one authorized backup is automatic. With several, use arrows and Enter to choose. Enter rescans for that exact key. R starts fresh discovery. Remove the failed key before retrying with a different one. A failed operation never attempts another credential. Ambiguous identities, inventory errors and oversized responses fail closed. The existing worker frame accommodates up to 19 enumerated Yubico devices. A USB enumeration error can block discovery even when the affected device is unauthorized.

The unlock prompt and save dialog show role, serial and slot. The session keeps the authenticated serial and slot for all three save requests. On macOS, the monitor tracks that physical attachment through its IOKit registry ID. Removing an inactive key leaves the selected attachment intact. Removing the active device requires fresh authentication even if another allowed key is present. With idle locking explicitly off, multi-key sessions still require continuous device presence for writes. The existing polling and final rename race limitations in yubikey-final-validation.md apply. Multi-key monitoring requires macOS.

## Recovery if the original secret was not retained

1. Preserve the existing working device, slot and original encrypted files. Keep verified offline copies of the current vault and older revisions. Never reset or overwrite the only working slot.
2. Check any independently provisioned spare against a disposable copy using that key alone. A different secret cannot open the same standard YubiKey-only KDBX file. An encrypted file alone cannot replace a lost HMAC credential.
3. If a working key remains but no matching spare exists, plan a separate migration. Provision two new devices independently through an approved process using one new secret. Keep the original device untouched. Jaiba provides no programming or secret extraction.
4. In a trusted compatible editor supporting credential changes, unlock a separate copy with the old device and change only that copy to the new credential. If the editor cannot support this safely, stop. Keep the original encrypted file and key available. Avoid plaintext exports.
5. Reopen separate copies independently with each new key. Check entries, history, attachments, metadata, saves and recovery before explicitly switching to a new path. Old backups may still need the old key. If every matching key and the original secret are lost, adding serials cannot recover access.

## Operator-only physical test

Use only after the new ARM64 build has passed its gates. Start in the repository in zsh with a disposable KDBX already authenticated by the primary. Treat the spare as unverified. First test each device alone without writing. Stop on any unexpected result or command failure. This procedure never provisions keys.

```sh
read -r 'test_copy?Absolute path to a disposable KDBX: '
read -r 'primary_serial?Actual primary serial (decimal): '
umask 077
bin="$PWD/target/release/jaiba"
shasum -a 256 "$bin"
read -r 'backup_serial?Actual backup serial (decimal): '
trial="$(mktemp -d /private/tmp/jaiba-dual.XXXXXXXX)" &&
mkdir "$trial/home" &&
python3 - "$trial" "$backup_serial" "$primary_serial" "$test_copy" <<'PY'
from pathlib import Path
import sys,shutil
root=Path(sys.argv[1])
serial=int(sys.argv[2])
primary=int(sys.argv[3])
if not 0 < primary < 2**32 or not 0 < serial < 2**32 or serial==primary: raise SystemExit("Invalid backup serial")
shutil.copyfile(sys.argv[4],root/'live.kdbx')
shutil.copyfile(root/'live.kdbx',root/'before.kdbx')
(root/'config.toml').write_text(f'''[[vaults]]
name="trial"
path="{root}/live.kdbx"
authentication="yubikey"
yubikey_slot=2
yubikey_serial={primary}
yubikey_backup_serials=[{serial}]
yubikey_touch_timeout_seconds=30
lock_on_disconnect=true
auto_backup=true
backup_keep=10
backup_directory="{root}/backups"
''')
print(root)
PY
jaiba_dual_trial() {
  [[ -n "$trial" && -f "$trial/config.toml" && -f "$trial/live.kdbx" ]] || return 1
  HOME="$trial/home" JAIBA_CONFIG_PATH="$trial/config.toml" "$bin"
}
```

With only the primary connected run the following block, unlock and check the role. Do not edit. Lock with Ctrl+K and exit with Esc. Repeat the block with only the spare. Require Backup, the correct serial, slot 2, a successful unlock and the same entries. A matching serial alone proves nothing about the HMAC secret. If this fails, stop and use the migration plan above. Do not change any slot.

```sh
jaiba_dual_trial && cmp "$trial/before.kdbx" "$trial/live.kdbx" && printf 'UNCHANGED_PASS\n'
```

Reconnect only the primary and start the write tests.

```sh
jaiba_dual_trial
```

1. Connect the primary alone. Unlock, verify Primary and serial. Ctrl+A, Ctrl+Y, Enter, type `dual-primary`, Enter, Esc, Y. Complete all three save requests. Wait for Saved.
2. Remove the primary and require lock. Insert the backup, require no automatic unlock, press R and verify Backup and serial. Check `dual-primary`. Save `dual-backup` the same way.
3. Insert the primary while the backup is active. Remove the primary and verify continued access. Reinsert it, then remove the backup and require lock. Press R with the primary and verify both entries.
4. Connect both, Ctrl+K then R. Verify primary preference. Remove the inactive backup and check continued access. Reconnect it and remove the primary. Require lock. Exit. Repeat the checks with a separate 4.1 fixture before claiming physical 4.1 support.

If two independently verified spares are available, use another disposable trial with both real spare serials in the trial configuration. Remove the primary and check that authentication waits for arrow selection and Enter. Unplug the highlighted spare before Enter and verify the other key is never used until R.

For cancellation, request a save, Esc before touching, wait for Retry, Ctrl+K and exit. Require an unchanged database. Repeat the same block with active-key removal before the first save touch while the other key remains inserted.

```sh
cp "$trial/live.kdbx" "$trial/check.kdbx" &&
jaiba_dual_trial &&
cmp "$trial/check.kdbx" "$trial/live.kdbx" && printf 'UNCHANGED_PASS\n'
```

Open a detached recovery copy with the primary alone, exit, then with the backup alone. Check that the previous revision is readable.

```sh
python3 - "$trial" <<'PY'
from pathlib import Path
import hashlib,sys
d=Path(sys.argv[1])
copies=sorted((d/'backups').glob('*/jaiba-v1-*.kdbx'))
assert len(copies)>=2
b=copies[0]
assert b.read_bytes()==(d/'before.kdbx').read_bytes()
data=b.read_bytes()
assert b.stem.endswith('-'+hashlib.sha256(data).hexdigest())
with (d/'recovered.kdbx').open('xb') as f: f.write(data)
(d/'recovery.toml').write_text((d/'config.toml').read_text().replace('/live.kdbx"', '/recovered.kdbx"'))
PY
jaiba_dual_recovery() { HOME="$trial/home" JAIBA_CONFIG_PATH="$trial/recovery.toml" "$bin"; }
jaiba_dual_recovery
```

After switching keys run `jaiba_dual_recovery` again. For KeePassium Pro close Jaiba first. Use a separate shared test copy.

```sh
cp "$trial/live.kdbx" "$trial/interop.kdbx" &&
sed 's@/live.kdbx"@/interop.kdbx"@' "$trial/config.toml" > "$trial/interop.toml" &&
open -R "$trial/interop.kdbx"
```

Open the file from Finder in KeePassium Pro with the primary alone, add an entry and close. Reopen with the backup alone, verify the entry, edit and save. Close KeePassium. Verify in Jaiba, save another change, close and reopen in KeePassium with each key individually.

```sh
HOME="$trial/home" JAIBA_CONFIG_PATH="$trial/interop.toml" "$bin"
```

[Operator evidence](yubikey-final-validation.md) covers KeePassium Pro 2.6.177 with each device individually. Intermittent saves failed with two devices attached. The cause remains unknown. Connect one device at a time and disable **Settings → Data Protection → Cache Derived Encryption Keys** to require a hardware request on every new unlock. Do not clear or reprogram either slot to troubleshoot selection. Keep the three-touch workflow and avoid concurrent writers, including iCloud sync during validation.
