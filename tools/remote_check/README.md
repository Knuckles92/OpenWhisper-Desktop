# Remote checks

Runs the checks from `.github/workflows/ci.yml` on your own Windows, macOS and Linux machines
over SSH, all at once, without pushing the branch first.

```
python tools/remote_check/remote_check.py                  # the current commit
python tools/remote_check/remote_check.py my-branch --only windows,linux
python tools/remote_check/remote_check.py --worktree       # include uncommitted files
```

It prints each check as it finishes, shows the errors from a failed one, and exits with 1 if any
machine failed. Full logs stay on the machine in `~/ow-check/logs` until the next run.

## Setup

Tell git which SSH host to use for each system. Leave out any you don't have.

```
git config owcheck.windows <ssh-host>
git config owcheck.macos <ssh-host>
git config owcheck.linux <ssh-host>
```

Use `local` instead of a host to run on the computer you are typing on.

Each host needs SSH key login, git, Python 3.9 or newer, Node 22 or newer, stable Rust with
`clippy` and `rustfmt`, and the platform's C++ build tools. Linux also needs the libraries that
the CI workflow installs, and Windows needs PowerShell 7.

Everything lives in `~/ow-check` on the host. Rust in `~/ow-check/rustup` and `~/ow-check/cargo`,
or Node in `~/ow-check/node`, is used ahead of the system's own. Delete the folder to undo it all.

## What to know

- Builds are kept between runs, so only changed crates are rebuilt.
- A machine takes one run at a time. A second run waits for the first.
- Builds run at low priority. The tests get their own app data folder, and on macOS and Linux
  no desktop session.
- The checks run as your user on that machine, so only run code you trust. Read a stranger's pull
  request before checking it here. This is also why these machines aren't GitHub runners.
- Over SSH, Windows skips one updater test that needs a desktop session. A `local` run and GitHub
  still run it.
- A machine with under 8 GB free starts its build from scratch to make room.
- GitHub's Mac is Apple silicon. An Intel Mac doesn't cover code that is specific to it.
- When you change the checks in `ci.yml`, change `Runner.checks` to match.
