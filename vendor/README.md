# Vendored keepass

`keepass` is the published 0.13.20 crate (MIT license). The original crate
archive has SHA-256
`e8014931bc1d5d427563b2c75e7b240a92353463e89cb2b4e21c98fb776c1c28`.

One source change moves the empty-key check in `src/key/mod.rs` after
the challenge-response element is added. Upstream checked for an empty key
before adding that element and therefore rejected challenge-response-only
keys. The patch does not change the calculation of key components. The
synthetic round-trip test in `src/db.rs` exercises the corrected case.

A second change adds an external challenge-response provider interface in
`src/key/yubikey.rs`, re-exported by `src/key/mod.rs` and `src/lib.rs`. It
receives the original KDBX seed and supplies a raw 20-byte response to the
existing key-composition code. The provider integration test uses a supervised
synthetic worker and a database created with the upstream local responder.

This patch is not evidence of KeePassXC interoperability or physical hardware
operation. Reassess it when updating the upstream crate.
