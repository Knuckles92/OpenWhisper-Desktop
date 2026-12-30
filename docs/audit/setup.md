# Windows Setup recovery

The reference is Python 2.9.25 at `59407954`. Its `installer/OpenWhisper.iss` lines 190–252 call a temporary helper before installation, at completion and on unsuccessful exit. `services/update/setup_update.py` lines 113–193 define which files belong to the runtime and when a backup can be discarded.

## Implementation

- [OpenWhisper.iss](../../packaging/windows/OpenWhisper.iss) lists the Windows payload explicitly. [SetupRollback.iss](../../packaging/windows/SetupRollback.iss) snapshots the three binaries, edition information, optional loader and notices, update manifest and previous completion marker. The registered uninstaller, downloaded components, history, user settings and other files are outside that list.
- Setup records the install directory, product ID and digests of previous and incoming files in a sibling `.setup-backup` folder. It checks for links and junctions, copies only named files and verifies each copy before marking the snapshot prepared. A retry checks the journal and every file before restoring anything. It refuses to overwrite an unexpected later change. Recovery preserves its source copies until the replacements have been checked, restoring the desktop executable last.
- The last file's installation callback verifies all installed hashes against the values embedded by Inno at compile time. It runs `--verify-bundled-ui` and `--update-health` against a fresh directory under Setup's temporary folder. The latter must exit successfully and write the expected acknowledgement. Setup checks that the process environment points to that temporary profile before launching the probes. It restores the previous environment in a `finally` block.
- Each file-association write requires a verified runtime. Setup adds the CLI to PATH only after commit and only for the selected task. Inno retains responsibility for uninstall registration, shortcuts and registry rollback. The custom rollback never deletes a registry key, replaces the installed uninstaller, executes a command from the registry or touches the user database.

## Deliberate differences

The Rust Windows package has a small, flat inventory. Inno can own the backup and recovery without another executable or a copy of Python's bundled dependency tree. There is no legacy NVIDIA directory to merge. The setup checks use the exact packaged hashes, including the manifest itself. The release-stage check also compares each file with its manifest digest.

Setup waits for OpenWhisper and the updater to release their shared installation gates. A pending native recovery entry in RunOnce defers installation until that recovery has completed. The Rust updater owns its transaction and matching user data snapshot. Letting Setup rewrite its journal or invoke a command stored in a user-controlled registry value would risk mixing versions or running an untrusted command. The isolated health check exercises startup without migrating a real profile during installation.

## Verification and limits

ISCC compiled the script against the existing full Windows stage into `target/parity/rollback-build/OpenWhisper-Setup-0.1.0.exe`. The read-only [Setup contract check](../../packaging/tests/setup-rollback.ps1) passed with `-StageDir target/parity/windows/full`. It checks the file lists, staged hashes and guards in the script. No installer or uninstaller was run.

Installation, interrupted or locked-file replacement, a failed probe, rollback after power loss, previous registration retention and elevated installation still require a disposable Windows environment with a real previous installation. Compilation alone cannot validate those behaviors.
