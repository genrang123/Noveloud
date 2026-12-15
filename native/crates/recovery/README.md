# Reader recovery

The M2 recovery tool takes a closed, local test library and creates a new backup directory. Close every process that can write to the library before starting, including processes that update token history or media. The backup holds existing `.project.lock` files for the duration of the operation. Older fixtures can lack a lock file and rely on the closed-library requirement.

The backup contains `library/` with the full directory layout and `manifest.json` with each file’s relative path, byte count, SHA-256 and last-modified time. The tool preserves catalog metadata, main and active run selection, inactive runs, `token-usage.db`, `library.db`, project settings, source, media, voice samples and exports stored beneath the library. Windows Credential Manager, registry data and files outside the library are beyond this backup’s scope. Absolute paths embedded in stored metadata stay as recorded.

SQLite databases named `project.db`, `catalog.sqlite3`, `token-usage.db` and `library.db` are opened on disposable copies with their WAL or rollback journal and captured with the SQLite Backup API. SQLite rebuilds any needed shared-memory state on the disposable copy. The resulting bundle contains standalone databases. Verification checks the full payload inventory, file sizes and hashes, SQLite `integrity_check`, `foreign_key_check`, and each catalog’s run references. A present `.project-runs` directory requires its own `catalog.sqlite3` even when empty. Each live catalog must have unique positive run numbers, binary flags, one active run and one main run. A missing catalog blocks backup, verification and restore even if every listed digest matches. Older root databases without a version directory are still supported. SHA-256 detects payload changes against the supplied manifest. Keep the manifest together with the backup.

Backup and restore require a new destination under an existing local parent directory outside the input tree. The Windows implementation rejects reparse points, symbolic links and hard-linked files, and never opens the source SQLite files with SQLite itself. Use a local filesystem with sufficient free space and support for the original modification times. Restoring can require space for the entire backup again, and backing up also uses space for a disposable SQLite copy. Run with exclusive control of the input and destination trees. Restore preserves file bytes and modification times for audio freshness. Filesystem ACLs, creation times and alternate data streams are outside the format.

## Editable WebApp copies

Studio uses `Adoption::inspect` to count top-level projects, inventory the entire selected folder and estimate the space needed. The review covers filenames, sizes and modification times. Close writers before review and keep them closed until Studio finishes. Free-space estimates cannot reserve storage or predict concurrent changes.

After explicit approval, `Adoption::publish` rechecks the inventory and stages two directories. `Backup` retains standalone, verified SQLite snapshots and the original schema versions. `Books` receives v12 upgrades, project identity checks, an isolated Native marker and an empty provider consent table. A hidden first run stays hidden. Running jobs block adoption. Completed, paused, failed and uncertain job records remain historical data. Studio reads the staged books and checks indexed audio before the final directory rename. The two trees and `migration.json` are published together. A subsequent full workspace backup preserves nested rollback databases without snapshotting or upgrading them again.

## Try the CLI

From `native/` in Git Bash, with a generated synthetic library at `target/m2-demo` and fresh destination names, run the following commands.

```bash
source .tools/env.sh
cargo run --release -p reader-recovery --example library_recovery -- backup target/m2-demo target/m2-backup
cargo run --release -p reader-recovery --example library_recovery -- verify target/m2-backup
cargo run --release -p reader-recovery --example library_recovery -- restore target/m2-backup target/m2-restored
cargo run --release -p reader-recovery --example library_recovery -- restore target/m2-backup target/m2-upgraded --upgrade-v12
```

Exact restore verifies the staged tree against the manifest and preserves the schema version of every database. `--upgrade-v12` first verifies the exact restore, then upgrades staged project databases with versions 8–11 in SQLite transactions and checks integrity and foreign keys before publishing the restored directory. It accepts existing v12 project databases and rejects other versions for upgrade. The v8 registry migration follows Python’s handling of legacy group and system roles, including archiving affected records and invalidating associated old audio. New registry IDs are generated where the old schema lacked them. An error leaves the requested destination absent. The backup can still be used for an exact restore.

## Rust integration

- `backup_library(source, destination) -> Result<Manifest>` creates the backup bundle.
- `verify_backup(backup) -> Result<Manifest>` validates the bundle without restoring it.
- `restore_library(backup, destination, RestoreMode) -> Result<RestoreReport>` restores into a new directory and returns the final manifest and schema upgrades. The upgraded manifest differs from the original in the changed project database files.

Run `cargo test --release -p reader-recovery` from `native/` to exercise the synthetic fixture, WAL recovery, exact restore, migrations and path guards. Inspect the restored test library before using any migration result to plan a cutover.
