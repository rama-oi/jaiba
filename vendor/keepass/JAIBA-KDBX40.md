# Jaiba patches to keepass 0.13.20 for KDBX 4.0

This change builds on the existing external challenge provider. It does not
change the provider, challenge algorithm, key composition or dependencies.

## Format rationale

[KDBX 4](https://keepass.info/help/kb/kdbx_4.html) introduced the encrypted
inner header, authenticated blocks and the KDF dictionary. The
[4.1 changes](https://keepass.info/help/kb/kdbx_4.1.html) describe XML
features that require 4.1. The [format specification](https://keepass.info/help/kb/kdbx.html)
defines the minor version as the low word. DatabaseVersion::dump already
writes this value before header hashing and authentication. Database::save
already dispatches both versions to dump_kdbx4. Jaiba only saves the
authenticated source version. No upgrade or downgrade is provided.

## Changes relative to the existing Jaiba vendor directory

All paths below are relative to vendor/keepass/src.

- db/save.rs adds Database::write_blocker. Reject versions outside 4.0/4.1.
  For 4.0 reject group tags, disabled quality checks including history, named
  or dated custom icons and timestamped custom data. Preserve existing
  PreviousParentGroup references. KeePass explicitly permits retaining this
  reference without forcing 4.1 during migration.
- db/types/mod.rs stores a read-only reason with the parsed model. Its
  compact_attachment_ids method remaps positional references in current and
  historical entries after deletion. Jaiba holds no external binary handles.
- db/types/entry.rs removes binary reverse references once per deleted entry,
  including references from its historical versions. Shared binaries survive.
- format/kdbx4/dump.rs checks write_blocker before generating fresh seeds or
  requesting hardware. It uses the specified CR LF CR LF outer header terminator.
- format/kdbx4/mod.rs registers compatibility.rs. This module checks XML
  parent/child names and attributes against modeled elements and compares
  counts of mapped fields, icons, binaries, custom items and tombstones.
  Unmodeled XML, nonrepresentable whitespace-only values and inconsistent
  references block replacement. This is intentionally conservative.
- format/kdbx4/parse.rs records those checks and flags comments in the outer
  header, duplicate header fields, unsupported binary flags, nonstandard
  terminators and KDF dictionaries that the writer would normalize. Existing
  parser errors still reject unreadable formats. Noncanonical AES identifiers
  and non-32-byte KDF seeds can cause a read-only result.
- format/variant_dictionary.rs rejects duplicate keys, invalid UTF-8, invalid
  scalar lengths or booleans and trailing bytes instead of normalizing them.
- format/xml_db/entry.rs omits the default QualityCheck in 4.0 throughout
  history, rejects invalid protected UTF-8 and rejects inconsistent nested
  history before dereferencing historical IDs.
- format/xml_db/meta.rs omits absent custom icon names.
- format/xml_db/mod.rs rebuilds attachment back-references from entries and
  history. DeletionTime now uses the standard spelling and KDBX4 Base64
  timestamp. The reader also accepts the prior deletion_time spelling.

## Verification boundary

Jaiba checks the input revision and header version, reauthenticates hardware
sources, checks the root ID and configuration, and compares the independently
reopened candidate with the complete staged Database via PartialEq. The new
seed, IV, encrypted XML and ciphertext intentionally differ. This is semantic
verification of supported data, not byte preservation of XML, third-party
certification or proof about every malformed file. Keep a known-good backup.
