# Jaiba

![Login Screen](https://raw.githubusercontent.com/pomboverso/jaiba/HEAD/assets/screenshots/0.png)

Jaiba is a terminal password manager built on top of the [KeePass](https://keepass.info/)
(`.kdbx`) file format, so your vault stays compatible with the wider KeePass ecosystem.
It's fast to open, keyboard-driven, and stores only what it needs:

- Name
- Username
- Password
- TOTP (two-factor codes)
- URL
- Notes

## Features

- **KDBX4 vaults**: reads and writes standard `.kdbx` files, so you can open the same vault in KeePassXC, KeePassDX, or any other compatible client.
- **Optional keyfile support**: unlocks vaults protected by a master password plus a KeePass keyfile while preserving password-only vault support.
- **Fuzzy search**: start typing on the index screen to filter entries by name or user.
- **TOTP codes**: generates live 2FA codes from a stored seed or `otpauth://` URI and copies them straight to your clipboard.
- **Reuse warnings**: flags entries that share a password or username with another entry, so you can spot weak spots at a glance.
- **Auto-lock & clipboard clearing**: the vault locks itself after a period of inactivity, and anything copied to the clipboard is cleared automatically.
- **Themeable**: ships with a default color scheme and supports custom themes.
- **Change your master password**: from Settings, without needing to touch a file manager or another app.
- **Import from other vaults or exports**: pull entries in from another `.kdbx` file, or from a CSV/JSON export produced by another password manager.

## Screenshots

![Index Screen](https://raw.githubusercontent.com/pomboverso/jaiba/HEAD/assets/screenshots/2.png)

![Edit Screen](https://raw.githubusercontent.com/pomboverso/jaiba/HEAD/assets/screenshots/4.png)

## Installing

### From crates.io

```sh
cargo install jaiba
```

### YubiKey build for macOS

Use the repository checkout with its vendored keepass patches and Homebrew libusb. The default build supports password and password-plus-keyfile vaults. To enable hardware authentication run `cargo build --locked --release --features yubikey` and use `./target/release/jaiba`. A registry install may lack the local patches.

## Getting started

On first launch, if no vault is found at the configured path, Jaiba will:

- Prompt you to create a new database
- You'll be asked to set a master password

Once unlocked, you land on the index screen, where you can search, browse, and open entries.

To open a vault for one session without changing the configured default, pass its path on the
command line:

```sh
jaiba --vault "~/Documents/work.kdbx"
```

The command-line path takes precedence over `default_database` and is not saved to the config.
For an existing `.kdbx` file, the path may also be supplied positionally:

```sh
jaiba "~/Documents/work.kdbx"
```

The positional form requires an existing `.kdbx` file and cannot be combined with `--vault`.

To open an existing vault, set `default_database` in the config. If the vault also requires a keyfile, set `keyfile` as well; Jaiba will still prompt for and require the master password:

```toml
default_database = "~/Documents/passwords.kdbx"
keyfile = "~/Documents/passwords.keyx"
```

## Configuration

Jaiba reads its config from `~/.config/rama/jaiba_config.toml`:

```toml
default_database = "~/.local/share/rama/default.kdbx"
keyfile = "~/.local/share/rama/default.keyx" # optional; omit for password-only vaults
auto_lock = 300           # seconds of inactivity before locking
clipboard_timeout = 15    # seconds before a copied value is cleared
theme = "catppuccin-mocha"
```

All fields are optional; missing ones fall back to sane defaults.

Alternatively, configure named vaults (do not mix them with global
`default_database`, `keyfile`, `[authentication]`, or `[yubikey]`):

```toml
[[vaults]]
name = "personal"
path = "/path/to/Personal.kdbx"
authentication = "password"
keyfile = "/path/to/personal.key"

[[vaults]]
name = "work"
path = "/path/to/Work.kdbx"
authentication = "yubikey"
yubikey_slot = 2
yubikey_serial = 12345678
yubikey_backup_serials = [23456789]
lock_on_disconnect = true
auto_backup = true
backup_keep = 10
yubikey_touch_timeout_seconds = 30
```

The first vault is selected at startup. Press Ctrl+V on the login screen or
main index to list configured vaults. The current vault is marked with *.
Use ↑/↓ or j/k to navigate, Home/End to jump to the first/last vault,
Enter to select and Esc to cancel. Switching to
another vault locks the current one. Switching
is blocked if there are unsaved changes or multiple open tabs. A missing
authentication method means password; YubiKey defaults to slot 2, automatic
device selection, and a 30-second timeout. The `yubikey` Cargo feature is
required. A YubiKey vault cannot specify a keyfile. Edit named vault paths
and keyfiles in the configuration file.

### Saving and locking

Saving preserves KDBX 4.0 or 4.1. Unsupported extensions can make a vault read-only. Only use disposable local copies for experimental YubiKey writes. Keep a
known-good encrypted backup and a matching recovery key. See [validation evidence](docs/yubikey-final-validation.md). Physical 4.1 writes, KeePassXC interoperability and iCloud concurrency remain unverified.

Ctrl+A creates an entry. Enter opens details and Enter again edits a field.
Use Esc and confirm with Y to save. D requests deletion. Ctrl+H archives or
restores. Ctrl+S opens settings, where YubiKey vaults allow import only.
The existing CSV, JSON and password KDBX importers add entries to the root.
No separate group editor is available.

Before a mutation, Ctrl+Y accepts the draft policy for that operation.
Ctrl+T explicitly accepts it for this tab until lock or close. Esc declines. **Ctrl+K, key removal with monitoring enabled and inactivity lock discard the authorized draft,
including after a save failure.** No recovery file is created. Esc during a
save cancels it before replacement and retains the draft until lock. R retries.
Vault switching and ordinary exit are blocked while a save is unresolved.
A successful save clears the failure. After locking, press R for fresh
YubiKey authentication or enter the password again.

A YubiKey save can require three touches. Jaiba authenticates the source,
encrypts with a new KDBX challenge and independently reopens the encrypted
candidate. An external change prevents replacement when detected. Stop
editing on conflict and reconcile from backups after reopening the current
file. Local advisory locks cannot exclude cloud clients. See
[YUBIKEY-TESTING.md](YUBIKEY-TESTING.md) for the exact limits and test steps.

### Recovery points and disconnect locking

Existing vault saves default to automatic backups. Each recovery point contains the previous encrypted KDBX. The default private directory is `~/.local/share/jaiba/backups`. Keep it outside synced storage. The default limit is ten per canonical database path. Set `auto_backup = false` alone to opt out. Settings go inside each named vault or before any tables in standalone configuration.

On macOS, YubiKey vaults default to `lock_on_disconnect = true`. A missing selected attachment or lost monitor locks the vault. Reinsert and press R. Password vaults reject this option. See [recovery instructions, timing and operator checks](docs/yubikey-final-validation.md).

## Security notes

- Password vaults use KDBX4 with a master password and optional keyfile. Jaiba never treats the keyfile as a replacement for the password.
- Jaiba reads the configured keyfile when unlocking. A missing, unreadable, empty, or incorrect keyfile produces an explicit error; only its path is stored in the config, never its contents.
- Changing the master password re-encrypts the whole vault in place, and requires entering the _current_ password first. For a keyfile-protected vault, the configured keyfile remains part of the new composite key.
- The clipboard is cleared automatically after `clipboard_timeout` seconds, but only if it still holds the value Jaiba copied (so it won't stomp on something else you copied in the meantime).
- The app locks itself after `auto_lock` seconds of inactivity, dropping active entries and keys. Complete memory erasure is not guaranteed.

## Backup YubiKeys

Set `yubikey_backup_serials` alongside an explicit `yubikey_serial` in a hardware vault. All devices must already share the same HMAC secret and slot. See [selection, recovery and isolated physical checks](docs/backup-yubikey.md).

The serials above are examples. Jaiba prefers the primary. With the primary absent, one authorized spare is automatic. For multiple spares choose with arrows and Enter. A failed authentication requires a new attempt with R. The authenticated key stays selected through all three save requests. Never reprogram the only working slot. Test recovery using a disposable copy before changing credentials.

KeePassium Pro 2.6.177 passed bidirectional tests with one device connected at a time. Two connected keys previously caused intermittent save errors. To require a fresh hardware request on each new unlock, disable **Settings → Data Protection → Cache Derived Encryption Keys** in KeePassium.
