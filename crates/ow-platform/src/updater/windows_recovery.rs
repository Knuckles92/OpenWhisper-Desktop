//! Split Windows startup recovery at the desktop mutex. Only a detached
//! helper can move an installation that contains the running desktop image.

use super::{
    CancelToken, InstallProbe, JournalContext, JournalPaths, OsTransactionHooks, PlatformError,
    PlatformResult, TransactionState, UPDATER_EXE_NAME, UpdateJournal, launch_helper, load_journal,
    ordinary_metadata, process_identity_alive, process_start_token, recover_transaction,
    regular_file_digest, validate_transaction_id, windows_gate,
};
use std::fs;
use std::process::Command;

fn journals(ctx: &JournalContext) -> PlatformResult<Vec<(UpdateJournal, JournalPaths)>> {
    let root = ctx.data_root.join("updates");
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    ordinary_metadata(&root)?;
    let mut found = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix("tx-")) else {
            continue;
        };
        if validate_transaction_id(id).is_err()
            || !ordinary_metadata(&entry.path()).is_ok_and(|meta| meta.is_dir())
        {
            continue;
        }
        // Ignore a malformed journal or one bound to a different installation.
        // It must not hide a later transaction belonging to this desktop.
        if let Ok(journal) = load_journal(ctx, id) {
            found.push((journal, ctx.paths(id)?));
        }
    }
    found.sort_by(|(a, _), (b, _)| a.transaction_id.cmp(&b.transaction_id));
    Ok(found)
}

fn needs_helper(state: TransactionState, paths: &JournalPaths) -> PlatformResult<bool> {
    match state {
        TransactionState::OldMoved | TransactionState::NewActive => Ok(true),
        TransactionState::Preparing | TransactionState::Prepared => {
            // A crash can happen after the first rename but before OldMoved.
            Ok(paths.rollback_dir.try_exists()? || !paths.install_dir.try_exists()?)
        }
        _ => Ok(false),
    }
}

fn recovery_command(
    journal: &UpdateJournal,
    paths: &JournalPaths,
    invite: Option<&str>,
) -> PlatformResult<Command> {
    // The transaction copy was staged before the swap. Require the helper
    // from the old or current installation, never a journal-supplied path.
    let helper = paths.transaction_dir.join(UPDATER_EXE_NAME);
    let cancel = CancelToken::new();
    let digest = regular_file_digest(&helper, &cancel)?;
    if ![&paths.rollback_dir, &paths.install_dir]
        .iter()
        .any(|tree| {
            ordinary_metadata(tree).is_ok_and(|meta| meta.is_dir())
                && regular_file_digest(&tree.join(UPDATER_EXE_NAME), &cancel)
                    .is_ok_and(|expected| digest == expected)
        })
    {
        return Err(PlatformError::Updater(
            "The recovery helper could not be verified. Run RustyWhisper Setup to repair the installation.".into(),
        ));
    }
    let pid = std::process::id();
    let token = process_start_token(pid).ok_or_else(|| {
        PlatformError::Updater("Could not identify the desktop process for recovery.".into())
    })?;
    let mut command = Command::new(helper);
    command
        .current_dir(&paths.transaction_dir)
        .env("OPENWHISPER_INSTALL_DIR", &paths.install_dir)
        .env("OPENWHISPER_DATA_DIR", &paths.data_root)
        .args(["--recover", "--transaction-id", &journal.transaction_id])
        .args(["--wait-for-launcher", &pid.to_string(), &token, "--restart"]);
    if let Some(link) = invite {
        command.env("OPENWHISPER_RECOVERY_INVITE", link);
    }
    Ok(command)
}

/// Called before publishing the desktop marker. A successful dispatch means
/// this process must exit so the helper can restore and relaunch the app.
pub fn dispatch(
    ctx: &JournalContext,
    probe: &InstallProbe,
    invite: Option<&str>,
) -> PlatformResult<bool> {
    if !probe.eligible_for_native_update() || !windows_gate::recovery_allowed(&ctx.app_id)? {
        return Ok(false);
    }
    for (journal, paths) in journals(ctx)? {
        if needs_helper(journal.state, &paths)? {
            launch_helper(recovery_command(&journal, &paths, invite)?)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// After acquiring the desktop and single-instance guards, only clean up
/// completed transactions and preparations abandoned before the first swap.
pub fn retire_inactive(
    ctx: &JournalContext,
    probe: &InstallProbe,
) -> PlatformResult<Vec<(String, TransactionState)>> {
    let mut retired = Vec::new();
    if !probe.eligible_for_native_update() {
        return Ok(retired);
    }
    let mut hooks = OsTransactionHooks::new(&ctx.app_id);
    for (journal, paths) in journals(ctx)? {
        if needs_helper(journal.state, &paths)?
            || (!journal.state.is_terminal() && process_identity_alive(journal.parent_pid, None))
        {
            continue;
        }
        let state = recover_transaction(ctx, &journal.transaction_id, &mut hooks)?;
        retired.push((journal.transaction_id, state));
    }
    Ok(retired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::{DEFAULT_APP_ID, save_journal};
    use std::ffi::OsStr;

    #[test]
    fn startup_distinguishes_a_swap_from_a_prepared_download() {
        let root = tempfile::tempdir().unwrap();
        let ctx = JournalContext {
            install_dir: root.path().join("app"),
            data_root: root.path().join("profile"),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let paths = ctx.paths("test").unwrap();
        fs::create_dir(&paths.install_dir).unwrap();
        assert!(!needs_helper(TransactionState::Prepared, &paths).unwrap());
        fs::create_dir(&paths.rollback_dir).unwrap();
        for state in [
            TransactionState::Preparing,
            TransactionState::Prepared,
            TransactionState::OldMoved,
            TransactionState::NewActive,
        ] {
            assert!(needs_helper(state, &paths).unwrap());
        }
        for state in [
            TransactionState::RolledBack,
            TransactionState::Superseded,
            TransactionState::Healthy,
        ] {
            assert!(!needs_helper(state, &paths).unwrap());
        }
    }

    #[test]
    fn recovery_uses_bound_detached_helper_and_waits_for_this_desktop() {
        let root = tempfile::tempdir().unwrap();
        let ctx = JournalContext {
            install_dir: root.path().join("app"),
            data_root: root.path().join("private profile"),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let journal = UpdateJournal {
            transaction_id: "good".into(),
            state: TransactionState::NewActive,
            app_id: ctx.app_id.clone(),
            old_version: "1".into(),
            new_version: "2".into(),
            install_dir: ctx.install_dir.clone(),
            data_root: ctx.data_root.clone(),
            archive_path: None,
            health_token: "a".repeat(32),
            parent_pid: 0,
            preserved_uninstallers: vec![],
            cleanup_rollback: true,
            identity: None,
        };
        save_journal(&ctx, &journal).unwrap();
        let other = ctx.paths("bad").unwrap();
        fs::create_dir(&other.transaction_dir).unwrap();
        fs::write(&other.journal_file, "broken").unwrap();
        let mut found = journals(&ctx).unwrap();
        assert_eq!(found.len(), 1);
        let (journal, paths) = found.pop().unwrap();
        fs::create_dir(&paths.install_dir).unwrap();
        fs::create_dir(&paths.rollback_dir).unwrap();
        fs::write(paths.install_dir.join(UPDATER_EXE_NAME), "new").unwrap();
        fs::write(paths.rollback_dir.join(UPDATER_EXE_NAME), "old").unwrap();
        let helper = paths.transaction_dir.join(UPDATER_EXE_NAME);
        fs::write(&helper, "unrecognized").unwrap();
        assert!(recovery_command(&journal, &paths, None).is_err());
        fs::write(&helper, "old").unwrap();
        let command = recovery_command(&journal, &paths, Some("pending-invite")).unwrap();
        assert_eq!(command.get_program(), helper.as_os_str());
        assert_eq!(
            command.get_current_dir(),
            Some(paths.transaction_dir.as_path())
        );
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(
            &args[..4],
            &[
                "--recover",
                "--transaction-id",
                "good",
                "--wait-for-launcher"
            ]
        );
        assert_eq!(args[4], OsStr::new(&std::process::id().to_string()));
        assert!(!args[5].is_empty());
        assert_eq!(args[6], "--restart");
        let env = command
            .get_envs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            env[OsStr::new("OPENWHISPER_DATA_DIR")],
            Some(ctx.data_root.as_os_str())
        );
        assert_eq!(
            env[OsStr::new("OPENWHISPER_INSTALL_DIR")],
            Some(ctx.install_dir.as_os_str())
        );
        assert_eq!(
            env[OsStr::new("OPENWHISPER_RECOVERY_INVITE")],
            Some(OsStr::new("pending-invite"))
        );
        let foreign = JournalContext {
            install_dir: root.path().join("other"),
            ..ctx
        };
        assert!(journals(&foreign).unwrap().is_empty());
    }
}
