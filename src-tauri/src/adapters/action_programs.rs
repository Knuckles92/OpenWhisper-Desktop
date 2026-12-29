//! The desktop action launcher owns the program's tree until its parent exits.
use std::sync::Arc;
use std::time::{Duration, Instant};

use ow_automation::hooks::programs::{
    ProgramLauncher, ProgramOutput, ProgramSpec, capture_program,
};
use ow_automation::hooks::webhooks::BoxFuture;
use ow_platform::error::PlatformError;
use ow_platform::process::{ChildProcess, OsProcessLauncher, ProcessLauncher, ProcessSpec};

pub(crate) struct ActionPrograms(Arc<dyn ProcessLauncher>);

impl Default for ActionPrograms {
    fn default() -> Self {
        Self(Arc::new(OsProcessLauncher::new()))
    }
}

struct Running(Box<dyn ChildProcess>);

impl Running {
    async fn wait(&mut self) -> Result<i32, String> {
        loop {
            match self.0.try_wait() {
                Ok(Some(code)) => return Ok(code),
                Ok(None) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(_) => return Err("The program couldn't run.".into()),
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Cancel drops the action future, including during output collection.
        // A parent that already exited has handed its helpers off to the user.
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.disown();
        } else {
            let _ = self.0.kill_tree();
        }
    }
}

impl ActionPrograms {
    async fn launch(&self, spec: ProgramSpec) -> Result<(i32, Vec<u8>), String> {
        if spec.program.trim().is_empty() {
            return Err("Choose the program to run.".into());
        }
        let mut process = ProcessSpec::new(spec.program)
            .args(spec.args)
            .env(spec.env)
            .stdin_bytes(spec.stdin)
            .own_tree(true);
        process.piped_stdio = true;
        process.cwd = spec
            .cwd
            .filter(|p| !p.is_empty())
            .map(Into::into)
            .or_else(|| std::env::home_dir().filter(|path| path.is_dir()));
        let mut child = Running(self.0.spawn_capture(&process).map_err(|err| match err {
            PlatformError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
                "The program wasn't found."
            }
            PlatformError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                "The program isn't allowed to run (permission denied)."
            }
            _ => "The program couldn't start.",
        })?);
        let input = process.stdin_data.as_deref().unwrap_or_default();
        match child.0.take_pipes() {
            (Some(stdin), Some(stdout)) => {
                let stdin = tokio::process::ChildStdin::from_std(stdin)
                    .map_err(|_| "Couldn't open program input.")?;
                let stdout = tokio::process::ChildStdout::from_std(stdout)
                    .map_err(|_| "Couldn't read program output.")?;
                capture_program(child.wait(), stdin, stdout, input, spec.timeout).await
            }
            // A simulated launcher supplies its captured bytes directly.
            (None, None) => {
                let (bytes, _) = child.0.take_partial_output();
                capture_program(
                    child.wait(),
                    tokio::io::sink(),
                    &bytes[..],
                    input,
                    spec.timeout,
                )
                .await
            }
            _ => Err("Couldn't open the program's pipes.".into()),
        }
    }
}

impl ProgramLauncher for ActionPrograms {
    fn run(&self, spec: ProgramSpec) -> BoxFuture<'_, ProgramOutput> {
        Box::pin(async move {
            let started = Instant::now();
            let (exit_code, stdout, error) = match self.launch(spec).await {
                Ok((code, bytes)) => (Some(code), bytes, None),
                Err(message) => (None, Vec::new(), Some(message)),
            };
            ProgramOutput {
                exit_code,
                stdout,
                error,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_automation::hooks::programs::MAX_STDOUT_BYTES;
    use ow_platform::process::{FakeProcessBehavior, FakeProcessLauncher, ProcessOutput};

    fn spec() -> ProgramSpec {
        ProgramSpec {
            program: "test-only".into(),
            args: vec!["one argument".into()],
            stdin: b"sample words".to_vec(),
            env: [("OPENWHISPER_ACTION_ID".into(), "action".into())].into(),
            cwd: Some("folder".into()),
            timeout: Duration::from_secs(30),
        }
    }

    #[tokio::test]
    async fn cancel_and_timeout_stop_the_owned_tree() {
        let fake = Arc::new(FakeProcessLauncher::new());
        let launcher = ActionPrograms(fake.clone());
        for _ in 0..2 {
            fake.push_behavior(FakeProcessBehavior::HangUntilKilled {
                partial_stdout: vec![],
                partial_stderr: vec![],
            });
        }
        let mut active = launcher.run(spec());
        tokio::select! {
            biased;
            _ = &mut active => panic!("program should be waiting"),
            _ = std::future::ready(()) => {}
        }
        drop(active);
        let timed = launcher
            .run(ProgramSpec {
                timeout: Duration::from_millis(50),
                ..spec()
            })
            .await;
        assert_eq!(timed.error.as_deref(), Some("Timed out after 0.05 s"));
        let records = fake.records();
        assert_eq!(records.len(), 2);
        assert!(
            records
                .iter()
                .all(|r| r.killed_tree && !r.disowned && r.spec.own_tree)
        );
    }

    // Run this same test binary as a program with a grandchild. A file lock lets
    // us observe the grandchild's lifetime without polling or killing PIDs.
    #[tokio::test]
    async fn cancel_stops_a_running_grandchild() {
        use std::fs::File;

        const ROLE: &str = "OW_TEST_ACTION_TREE_ROLE";
        let exe = std::env::current_exe().unwrap();
        let args = [
            "--exact",
            "adapters::action_programs::tests::cancel_stops_a_running_grandchild",
        ];
        match std::env::var(ROLE).as_deref() {
            Ok("helper") => {
                let lock = File::create("active.lock").unwrap();
                lock.try_lock().unwrap();
                std::fs::write("ready", []).unwrap();
                std::thread::sleep(Duration::from_secs(15));
                return;
            }
            Ok("program") => {
                let result = std::process::Command::new(exe)
                    .args(args)
                    .env(ROLE, "helper")
                    .status()
                    .unwrap();
                assert!(result.success());
                return;
            }
            _ => {}
        }

        let dir = tempfile::tempdir().unwrap();
        let launcher = ActionPrograms::default();
        let mut program = launcher.run(ProgramSpec {
            program: exe.to_str().unwrap().into(),
            args: args.map(String::from).to_vec(),
            cwd: Some(dir.path().to_str().unwrap().into()),
            env: [(ROLE.into(), "program".into())].into(),
            ..spec()
        });
        tokio::select! {
            out = &mut program => panic!("program exited early: {:?}", out.error),
            _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("helper did not start"),
            _ = async {
                while !dir.path().join("ready").exists() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
        let probe = File::options()
            .write(true)
            .open(dir.path().join("active.lock"))
            .unwrap();
        assert!(probe.try_lock().is_err());
        drop(program);
        tokio::time::timeout(Duration::from_secs(3), async {
            while probe.try_lock().is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("grandchild survived cancellation");
    }

    #[tokio::test]
    async fn natural_exit_hands_off_helpers_and_bounds_output() {
        let fake = Arc::new(FakeProcessLauncher::new());
        let launcher = ActionPrograms(fake.clone());
        for code in [0, 3] {
            fake.push_behavior(FakeProcessBehavior::Exit {
                delay: Duration::ZERO,
                output: ProcessOutput {
                    exit_code: code,
                    stdout: vec![b'a'; MAX_STDOUT_BYTES + 1],
                    stderr: vec![],
                },
            });
            let done = launcher.run(spec()).await;
            assert_eq!(done.exit_code, Some(code));
            assert_eq!(done.stdout.len(), MAX_STDOUT_BYTES);
        }
        for r in fake.records() {
            assert!(r.disowned && !r.killed_tree);
            assert!(r.spec.piped_stdio);
            assert_eq!(r.spec.env, Some(spec().env));
            assert_eq!(r.spec.args, spec().args);
            assert_eq!(r.spec.stdin_data, Some(spec().stdin));
        }
    }
}
