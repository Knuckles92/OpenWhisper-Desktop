//! T3 Code's local project list and thread commands. The project is the working directory,
//! and the user's message goes through stdin. Only validated IDs are command arguments.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub const NOT_INSTALLED: &str = "T3 Code's t3 command isn't installed. In T3 Code, choose Install next to t3 command in Settings → About.";
const TIMEOUT: Duration = Duration::from_secs(30);
const TIMEOUT_MESSAGE: &str =
    "T3 Code didn't answer in time. Check that it's open, then try again.";
const LISTERS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Project {
    pub id: String,
    pub title: String,
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub status: String,
    pub updated_at: String,
    pub state: String,
    pub project: Project,
}

fn state(status: &str) -> &'static str {
    match status {
        "preparing" | "queued" | "starting" | "running" => "working",
        "waiting" => "needs you",
        "completed" => "done",
        "failed" => "failed",
        "interrupted" | "cancelled" | "rolled_back" => "stopped",
        _ => "new",
    }
}

#[must_use]
pub fn valid_id(id: &str) -> bool {
    id.len() <= 200
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
}

struct Launcher {
    program: PathBuf,
    entry: Option<PathBuf>,
    desktop_shim: Option<PathBuf>,
}

impl Launcher {
    fn native(program: PathBuf) -> Self {
        Self {
            program,
            entry: None,
            desktop_shim: None,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(entry) = &self.entry {
            command.arg(entry);
        }
        if let Some(shim) = &self.desktop_shim {
            command
                .env("ELECTRON_RUN_AS_NODE", "1")
                .env("T3CODE_DESKTOP_CLI_LAUNCHER", "1")
                .env("T3CODE_CLI_PATH", shim);
            if env::var_os("T3CODE_HOME").is_none_or(|s| s.is_empty())
                && let Some(home) = shim.parent().and_then(Path::parent)
            {
                command.env("T3CODE_HOME", home);
            }
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command
    }
}

// Resolve T3's DesktopCliShim.ts and standalone installer launchers without running
// cmd.exe. The Electron entry is inside an ASAR archive so it isn't a regular file.
fn windows_shim(shim: &Path, dirs: &[PathBuf]) -> Option<Launcher> {
    let source = std::fs::read_to_string(shim).ok()?;
    let desktop = source.contains("ELECTRON_RUN_AS_NODE=1");
    for line in source.lines() {
        let Some(call) = line.trim().strip_suffix("%*") else {
            continue;
        };
        let Some((exe, rest)) = call
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.split_once('"'))
        else {
            continue;
        };
        let exe = PathBuf::from(if desktop {
            exe.replace("%%", "%")
        } else {
            exe.to_owned()
        });
        if !exe.is_absolute()
            || !exe.is_file()
            || !exe.extension()?.to_str()?.eq_ignore_ascii_case("exe")
        {
            continue;
        }
        let name = exe.file_name()?.to_str()?;
        if rest.trim().is_empty() && name.eq_ignore_ascii_case("t3.exe") {
            return Some(Launcher::native(exe));
        }
        if desktop && name.to_ascii_lowercase().starts_with("t3 code") {
            let entry = rest
                .trim()
                .strip_prefix('"')?
                .strip_suffix('"')?
                .replace("%%", "%");
            let entry = PathBuf::from(entry);
            if entry.is_absolute() && entry.file_name()?.to_str()?.eq_ignore_ascii_case("bin.mjs") {
                return Some(Launcher {
                    program: exe,
                    entry: Some(entry),
                    desktop_shim: Some(shim.to_owned()),
                });
            }
        }
    }
    let node = dirs
        .iter()
        .map(|d| d.join("node.exe"))
        .find(|p| p.is_file());
    let argv = super::npm_shim_command(shim, node.as_deref())?;
    let program = argv.first()?.clone();
    if !program.extension()?.to_str()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    Some(Launcher {
        program,
        entry: argv.get(1).cloned(),
        desktop_shim: None,
    })
}

fn discover(dirs: &[PathBuf], home: Option<&Path>, windows: bool) -> Option<Launcher> {
    let fallback = if windows {
        &[".t3/bin"][..]
    } else {
        &[".t3/bin", ".local/bin", "bin"][..]
    };
    let extra = home
        .into_iter()
        .flat_map(|h| fallback.iter().map(move |dir| h.join(dir)));
    // Never resolve a relative command inside the selected project.
    for (index, dir) in dirs.iter().cloned().chain(extra).enumerate() {
        if !dir.is_absolute() {
            continue;
        }
        if windows {
            let exe = dir.join("t3.exe");
            if exe.is_file() {
                return Some(Launcher::native(exe));
            }
            let shim = dir.join("t3.cmd");
            if shim.is_file()
                && let Some(launcher) = windows_shim(&shim, dirs)
            {
                return Some(launcher);
            }
        } else {
            let program = dir.join("t3");
            if program.is_file() && (index >= dirs.len() || executable(&program)) {
                return Some(Launcher::native(program));
            }
        }
    }
    None
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_: &Path) -> bool {
    true
}

fn launcher() -> Option<Launcher> {
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    discover(&dirs, env::home_dir().as_deref(), cfg!(windows))
}

#[must_use]
pub fn installed() -> bool {
    launcher().is_some()
}

fn read_projects(home: &Path) -> rusqlite::Result<Vec<Project>> {
    let path = home.join("userdata").join("statev2.sqlite");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let mut query = db.prepare(
        "SELECT project_id, title, workspace_root FROM projection_projects
         WHERE deleted_at IS NULL AND archived_at IS NULL",
    )?;
    let mut rows = query.query([])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let (Ok(id), Ok(folder)) = (row.get::<_, String>(0), row.get::<_, String>(2)) else {
            continue;
        };
        if valid_id(&id) && Path::new(&folder).is_dir() {
            found.push(Project {
                id,
                title: row.get(1).unwrap_or_default(),
                folder,
            });
        }
    }
    found.sort_by_cached_key(|project| project.title.to_lowercase());
    Ok(found)
}

/// Missing, locked or incompatible databases behave like an empty project list.
pub async fn projects() -> Vec<Project> {
    let home = env::var_os("T3CODE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|dir| dir.join(".t3")));
    let Some(home) = home else { return Vec::new() };
    tokio::task::spawn_blocking(move || read_projects(&home).unwrap_or_default())
        .await
        .unwrap_or_default()
}

fn parse_threads(project: &Project, out: &str) -> Result<Vec<Thread>, String> {
    let items: Value = serde_json::from_str(out).map_err(|_| {
        "T3 Code listed its threads in a way RustyWhisper can't read. Update T3 Code or RustyWhisper.".to_owned()
    })?;
    let Some(items) = items.as_array() else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .filter_map(|item| {
            let id = item["threadId"].as_str()?;
            if !valid_id(id) || item["settled"] == true {
                return None;
            }
            let status = item["status"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("idle");
            Some(Thread {
                id: id.into(),
                title: item["title"].as_str()?.into(),
                status: status.into(),
                updated_at: item["updatedAt"].as_str().unwrap_or_default().into(),
                state: state(status).into(),
                project: project.clone(),
            })
        })
        .collect())
}

async fn merge_threads<F, Fut>(projects: Vec<Project>, list: F) -> Result<Vec<Thread>, String>
where
    F: Fn(Project) -> Fut,
    Fut: Future<Output = Result<Vec<Thread>, String>>,
{
    // Keep all four slots available even if one project is slow. Resolve ties in
    // project order, but report the first failure that arrived when none succeeded.
    let lists = stream::iter(projects.into_iter().enumerate())
        .map(|(index, project)| {
            let result = list(project);
            async move { (index, result.await) }
        })
        .buffer_unordered(LISTERS);
    tokio::pin!(lists);
    let mut results = Vec::new();
    let mut error = None;
    while let Some((index, result)) = lists.next().await {
        match result {
            Ok(threads) => results.push((index, threads)),
            Err(reason) => {
                error.get_or_insert(reason);
            }
        }
    }
    results.sort_unstable_by_key(|(index, _)| *index);
    let mut found: Vec<_> = results
        .into_iter()
        .flat_map(|(_, threads)| threads)
        .collect();
    if found.is_empty()
        && let Some(reason) = error
    {
        return Err(reason);
    }
    found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(found)
}

pub async fn recent_threads() -> Result<Vec<Thread>, String> {
    merge_threads(projects().await, |project| async move {
        let out = run(&project.folder, Request::List(&project.id)).await?;
        parse_threads(&project, &out)
    })
    .await
}

fn started_id(out: &str) -> String {
    // A successful command created the thread even if we do not recognize the reply.
    serde_json::from_str::<Value>(out)
        .ok()
        .and_then(|value| value["threadId"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub async fn start(folder: &str, text: &str) -> Result<String, String> {
    let out = run(folder, Request::Start(text)).await?;
    Ok(started_id(&out))
}

pub async fn send(folder: &str, thread_id: &str, text: &str) -> Result<(), String> {
    run(folder, Request::Send(thread_id, text)).await?;
    Ok(())
}

fn failure(stderr: &str) -> String {
    if stderr.contains("No running T3 Code server") {
        return "T3 Code isn't running. Open it, then send again.".into();
    }
    if stderr.contains("No T3 Code project matches") {
        return "That folder isn't a project in T3 Code. Add it there, or choose another folder."
            .into();
    }
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("T3 Code didn't take it.")
        .chars()
        .take(300)
        .collect()
}

fn prepare(launcher: Option<Launcher>, folder: &str, args: &[&str]) -> Result<Command, String> {
    let launcher = launcher.ok_or(NOT_INSTALLED)?;
    if !Path::new(folder).is_dir() {
        return Err("That project folder doesn't exist anymore. Choose another.".into());
    }
    let mut command = launcher.command();
    command
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(command)
}

enum Request<'a> {
    List(&'a str),
    Start(&'a str),
    Send(&'a str, &'a str),
}

impl<'a> Request<'a> {
    fn parts(self) -> Result<(Vec<&'a str>, &'a str), String> {
        match self {
            Self::List(id) if valid_id(id) => {
                Ok((vec!["thread", "list", "--project", id, "--json"], ""))
            }
            Self::List(_) => Err("That isn't a T3 Code project.".into()),
            Self::Start(text) => Ok((
                vec!["thread", "start", ".", "-", "--generate-title", "--json"],
                text,
            )),
            Self::Send(id, text) if valid_id(id) => {
                Ok((vec!["thread", "send", id, "-", "--json"], text))
            }
            Self::Send(_, _) => Err("That isn't a T3 Code thread.".into()),
        }
    }
}

async fn run(folder: &str, request: Request<'_>) -> Result<String, String> {
    let (args, text) = request.parts()?;
    let command = prepare(launcher(), folder, &args)?;
    read_reply(communicate(command, text), TIMEOUT).await
}

async fn communicate(mut command: Command, text: &str) -> io::Result<Output> {
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // Drain both output pipes while writing, then close stdin to signal the end of the message.
    let write = async move { stdin.write_all(text.as_bytes()).await };
    let (written, output) = tokio::join!(write, child.wait_with_output());
    let output = output?;
    if output.status.success() {
        written?;
    }
    Ok(output)
}

async fn read_reply(
    work: impl Future<Output = io::Result<Output>>,
    timeout: Duration,
) -> Result<String, String> {
    let output = tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| TIMEOUT_MESSAGE.to_owned())?
        .map_err(|err| format!("Couldn't run T3 Code's t3 command: {err}"))?;
    if !output.status.success() {
        return Err(failure(&String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn project(id: &str) -> Project {
        Project {
            id: id.into(),
            title: format!("Project {id}"),
            folder: format!("folder-{id}"),
        }
    }

    #[test]
    fn discovery_prefers_path_and_finds_the_home_install() {
        let home = tempfile::tempdir().unwrap();
        assert!(discover(&[], Some(home.path()), false).is_none());
        let path = home.path().join("tools");
        let fallback = home.path().join(".local/bin");
        for dir in [&path, &fallback] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("t3"), "").unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path.join("t3"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found = discover(std::slice::from_ref(&path), Some(home.path()), false).unwrap();
        assert_eq!(found.program, path.join("t3"));
        let found = discover(&[], Some(home.path()), false).unwrap();
        assert_eq!(found.program, fallback.join("t3"));
    }

    #[test]
    fn windows_launchers_resolve_to_executables_without_running_the_batch_file() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".t3/bin");
        fs::create_dir_all(&bin).unwrap();
        let shim = bin.join("t3.cmd");
        let exe = home.path().join("T3 Code (Beta) 100%.exe");
        let entry = home
            .path()
            .join("resources/server.asar/apps/server/dist/bin.mjs");
        fs::write(&exe, "").unwrap();
        let escaped = exe.to_str().unwrap().replace('%', "%%");
        fs::write(
            &shim,
            format!(
                "@echo off\r\nset \"ELECTRON_RUN_AS_NODE=1\"\r\n\"{escaped}\" \"{}\" %*\r\n",
                entry.display()
            ),
        )
        .unwrap();
        let launcher = discover(&[], Some(home.path()), true).unwrap();
        assert_eq!(launcher.program, exe);
        assert_eq!(launcher.entry, Some(entry));
        assert_eq!(launcher.desktop_shim, Some(shim.clone()));

        let native = home.path().join("t3.exe");
        fs::write(&native, "").unwrap();
        fs::write(&shim, format!("@echo off\r\n\"{}\" %*", native.display())).unwrap();
        let launcher = discover(&[], Some(home.path()), true).unwrap();
        assert_eq!(launcher.program, native);
        assert!(launcher.entry.is_none());
        fs::write(&shim, "@echo off\r\nother.cmd %*\r\n").unwrap();
        assert!(discover(&[], Some(home.path()), true).is_none());

        let node = bin.join("node.exe");
        let entry = bin.join("node_modules/t3/index.js");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&node, "").unwrap();
        fs::write(&entry, "").unwrap();
        fs::write(
            &shim,
            r#""%dp0%\node.exe" "%dp0%\node_modules\t3\index.js" %*"#,
        )
        .unwrap();
        let launcher = discover(&[], Some(home.path()), true).unwrap();
        assert_eq!(launcher.program, node);
        assert_eq!(launcher.entry, Some(entry));
        assert!(launcher.desktop_shim.is_none());
    }

    #[test]
    fn project_listing_only_reads_live_projects_with_valid_ids_and_folders() {
        let home = tempfile::tempdir().unwrap();
        let db_path = home.path().join("userdata/statev2.sqlite");
        assert!(read_projects(home.path()).unwrap().is_empty());
        assert!(!db_path.exists());
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TABLE unrelated(x);").unwrap();
        assert!(read_projects(home.path()).is_err());
        db.execute_batch("CREATE TABLE projection_projects(project_id, title, workspace_root, deleted_at, archived_at);").unwrap();
        let folder = home.path().to_str().unwrap();
        db.execute(
            "INSERT INTO projection_projects VALUES
            ('z','Zebra',?1,NULL,NULL), ('a','alpha',?1,NULL,NULL),
            ('removed','Deleted',?1,'deleted',NULL), ('old','Archive',?1,NULL,'archived'),
            ('lost','Missing',?2,NULL,NULL), ('--flag','Bad ID',?1,NULL,NULL),
            (3,'Numeric ID',?1,NULL,NULL)",
            [folder, home.path().join("gone").to_str().unwrap()],
        )
        .unwrap();
        let found = read_projects(home.path()).unwrap();
        assert_eq!(
            found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        assert_eq!(found[0].folder, folder);
    }

    #[test]
    fn only_valid_ids_appear_on_the_command_line_and_words_stay_on_stdin() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("my & 100% project");
        fs::create_dir(&folder).unwrap();
        let folder = folder.to_str().unwrap();
        let words = "fix \"this\" | & 100% \nПривет";
        for (request, expected) in [
            (
                Request::Start(words),
                vec!["thread", "start", ".", "-", "--generate-title", "--json"],
            ),
            (
                Request::Send("t:1.2_3-4", words),
                vec!["thread", "send", "t:1.2_3-4", "-", "--json"],
            ),
        ] {
            let (argv, stdin) = request.parts().unwrap();
            assert_eq!(stdin, words);
            let command = prepare(
                Some(Launcher::native(home.path().join("t3"))),
                folder,
                &argv,
            )
            .unwrap();
            let command = command.as_std();
            assert_eq!(command.get_current_dir(), Some(Path::new(folder)));
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            assert_eq!(args, expected);
        }
        let (args, input) = Request::List("p1").parts().unwrap();
        assert_eq!(args, ["thread", "list", "--project", "p1", "--json"]);
        assert!(input.is_empty());
        for bad in [
            "--project",
            "",
            "a b",
            "x;y",
            "x\n",
            "a&b",
            "ä",
            &"a".repeat(201),
        ] {
            assert!(Request::Send(bad, words).parts().is_err());
            assert!(Request::List(bad).parts().is_err());
        }
        assert!(valid_id(&"a".repeat(200)));
        assert_eq!(prepare(None, folder, &args).unwrap_err(), NOT_INSTALLED);
        assert!(
            prepare(Some(Launcher::native(home.path().join("t3"))), "", &args)
                .unwrap_err()
                .contains("doesn't exist")
        );
        assert_eq!(started_id(r#"{"threadId":"new-id"}"#), "new-id");
        assert_eq!(started_id("invalid reply"), "");
    }

    #[test]
    fn thread_states_and_unsettled_items_match_t3() {
        for (statuses, label) in [
            ("running queued preparing starting", "working"),
            ("waiting", "needs you"),
            ("completed", "done"),
            ("failed", "failed"),
            ("cancelled interrupted rolled_back", "stopped"),
            ("idle unknown", "new"),
        ] {
            for status in statuses.split_whitespace() {
                assert_eq!(state(status), label);
            }
        }
        let data = json!([
            {"threadId":"t","title":"Current","status":"running","updatedAt":"now"},
            {"threadId":"archived","title":"Finished","settled": true},
            {"threadId":"--flag","title":"Bad"},
            {"threadId":5,"title":"Numeric ID"},
            {"threadId":"other","title":"Idle"},
            null
        ]);
        let found = parse_threads(&project("p"), &data.to_string()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].project, project("p"));
        assert_eq!(found[0].state, "working");
        assert_eq!(json!(found[0])["updatedAt"], "now");
        assert_eq!(found[1].status, "idle");
        assert!(
            parse_threads(&project("p"), "junk")
                .unwrap_err()
                .contains("can't read")
        );
        assert!(parse_threads(&project("p"), "{}").unwrap().is_empty());
    }

    #[tokio::test]
    async fn four_projects_can_be_listed_at_a_time() {
        use std::cell::Cell;
        let active = Cell::new(0);
        let peak = Cell::new(0);
        let projects = (0..10).map(|n| project(&n.to_string())).collect();
        merge_threads(projects, |_| async {
            active.set(active.get() + 1);
            peak.set(peak.get().max(active.get()));
            tokio::task::yield_now().await;
            active.set(active.get() - 1);
            Ok(Vec::new())
        })
        .await
        .unwrap();
        assert_eq!(peak.get(), 4);
    }

    #[tokio::test]
    async fn recent_threads_accept_partial_results_and_surface_a_total_failure() {
        let list = |p: Project| async move {
            match p.id.as_str() {
                "bad" => Err("offline".to_owned()),
                "empty" => Ok(vec![]),
                _ => parse_threads(
                    &p,
                    &json!([{"threadId":"thread","title":"Title","updatedAt":p.id}]).to_string(),
                ),
            }
        };
        let found = merge_threads(vec![project("2025"), project("bad"), project("2026")], list)
            .await
            .unwrap();
        assert_eq!(
            found
                .iter()
                .map(|t| t.project.id.as_str())
                .collect::<Vec<_>>(),
            ["2026", "2025"]
        );
        assert_eq!(
            merge_threads(vec![project("empty"), project("bad")], list)
                .await
                .unwrap_err(),
            "offline"
        );
        assert!(merge_threads(vec![], list).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn failures_report_the_reason_and_a_pending_command_times_out() {
        assert_eq!(TIMEOUT.as_secs(), 30);
        assert_eq!(
            read_reply(std::future::pending(), Duration::from_millis(1))
                .await
                .unwrap_err(),
            TIMEOUT_MESSAGE
        );
        assert_eq!(
            failure("No running T3 Code server\nextra"),
            "T3 Code isn't running. Open it, then send again."
        );
        assert!(failure("No T3 Code project matches '.'").contains("choose another folder"));
        assert_eq!(
            failure("warming up\n waiting for an answer \n"),
            "waiting for an answer"
        );
        assert_eq!(failure("  "), "T3 Code didn't take it.");
        assert_eq!(failure(&"界".repeat(430)).chars().count(), 300);
    }
}
