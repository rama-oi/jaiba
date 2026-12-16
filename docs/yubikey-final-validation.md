# YubiKey validation and limits

The operator tested macOS ARM64 builds with a primary YubiKey 5C Nano and a backup 5Ci, both using touch-required OTP slot 2 and a shared HMAC-SHA1 credential. Tested behavior includes primary priority, per-session key selection, active-device lock, inactive-device removal, fresh authentication, saves with each key, cross-key reopening and verified encrypted backups. Synthetic tests cover multiple spare selection, cancellation, stale results and supported KDBX 4.0/4.1 round trips. Physical KDBX 4.0 saving was tested. Physical 4.1 coverage remains pending.

KeePassium Pro 2.6.177 exchanged edits in both directions with one device connected at a time in earlier hardware tests. Two attached devices previously caused intermittent save errors there. Disable Settings → Data Protection → Cache Derived Encryption Keys for a hardware request on each new unlock. See [the disposable test procedure](backup-yubikey.md).

The macOS attachment monitor polls IOKit every 200 ms. Allow another UI tick for detection and about 1.2 seconds for stale heartbeat handling under normal scheduling. A suspended process or blocked UI can delay locking. Already running library calls may retain decrypted data temporarily.

Backups contain the previous encrypted bytes. Verify a known digest and reopen a detached copy with the original credentials before recovery. Never overwrite the only working slot. A backup file cannot replace the original hardware credential.

No independent security audit has been performed. Unsupported content can make a vault read-only. Source revision checks and advisory locks cannot exclude an external write or removal between final observation and rename. Avoid simultaneous writers. iCloud synchronization conflicts and KeePassXC interoperability remain unverified.
