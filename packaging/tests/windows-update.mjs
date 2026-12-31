// Install an older build, then update it through its own window from a local feed.
// First a broken release, which must roll back, then a good one. CI runners only:
// this installs the app and changes the user's profile and registry.
import { execFile, spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, createReadStream, cpSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { promisify } from "node:util";
import { basename, join, resolve } from "node:path";

if (process.env.GITHUB_ACTIONS !== "true" || process.env.RUNNER_ENVIRONMENT !== "github-hosted")
  throw new Error("Run this only on a disposable GitHub-hosted runner.");

const [setup, oldVersion, goodZip, goodVersion, brokenZip, brokenVersion] = process.argv.slice(2);
const out = resolve("out/update-test");
mkdirSync(out, { recursive: true });
const app = join(process.env.LOCALAPPDATA, "Programs", "OpenWhisper-Rust");
const data = join(process.env.LOCALAPPDATA, "OpenWhisper-Rust");
const uninstallKey = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}_is1";
const sleep = ms => new Promise(done => setTimeout(done, ms));

function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${ok ? "" : ` ${detail}`}`);
  if (!ok) throw new Error(`${name} ${detail}`);
}

async function until(what, seconds, probe) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    try { const value = await probe(); if (value) return value; } catch (err) { last = err; }
    await sleep(500);
  }
  throw new Error(`Timed out waiting for ${what}. ${last ?? ""}`);
}

let offered;
let origin;
const server = createServer((req, res) => {
  if (req.url === "/releases/latest") {
    const name = basename(offered.zip);
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify([{
      tag_name: `v${offered.version}`, prerelease: true, draft: false, html_url: "", body: "Update test notes",
      assets: [{
        name, state: "uploaded", size: statSync(offered.zip).size,
        digest: `sha256:${createHash("sha256").update(readFileSync(offered.zip)).digest("hex")}`,
        browser_download_url: `${origin}/download/${name}`,
      }],
    }]));
  } else if (req.url === `/download/${basename(offered.zip)}`) {
    res.setHeader("content-length", statSync(offered.zip).size);
    createReadStream(offered.zip).pipe(res);
  } else { res.statusCode = 404; res.end(); }
});
await new Promise(done => server.listen(0, "127.0.0.1", done));
origin = `http://127.0.0.1:${server.address().port}`;

const displayVersion = () =>
  /DisplayVersion\s+REG_SZ\s+(\S+)/.exec(spawnSync("reg", ["query", uninstallKey, "/v", "DisplayVersion"], { encoding: "utf8" }).stdout)?.[1];
const pids = () => [...spawnSync("tasklist", ["/fi", "imagename eq openwhisper.exe", "/fo", "csv", "/nh"], { encoding: "utf8" })
  .stdout.matchAll(/"openwhisper\.exe","(\d+)"/gi)].map(m => m[1]);

// Keep the local HTTP feed responsive while UI Automation waits for Rune.
const run = promisify(execFile);
const profile = join(data, "openwhisper_settings.json");
async function ui(name, action = "Wait", capture) {
  const args = ["-NoProfile", "-File", resolve("packaging/tests/windows-update-ui.ps1"),
    "-Name", name, "-Action", action];
  if (capture) args.push("-Capture", join(out, `${capture}.png`));
  try {
    console.log((await run("powershell.exe", args, { timeout: 100_000 })).stdout.trim());
  } catch (err) {
    console.log(err.stdout, err.stderr);
    throw err;
  }
}

async function openUpdates() {
  // The navigation rail exposes checked buttons as UIA toggles.
  await ui("Settings", "Toggle");
  await ui("Software Updates", "Press");
}

async function applyOffer(label) {
  const before = pids();
  await ui(`RustyWhisper ${offered.version} is available`, "Wait", `${label}-offer`);
  await ui("Download & Install", "Press");
  await ui("Quit to Restart", "Press");
  await until("the app to quit and start again", 240, () => {
    const now = pids();
    return now.length && now.every(pid => !before.includes(pid));
  });
  // UI Automation will wait for a real window, ignoring the DB health probe.
}

try {
  const install = spawnSync(resolve(setup), ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"], { timeout: 180_000 });
  check("the older version installs", install.status === 0, String(install.error ?? install.status));
  check("Windows lists the older version", displayVersion() === oldVersion, displayVersion());

  mkdirSync(data, { recursive: true });
  writeFileSync(profile, JSON.stringify({ guided_setup_state: "completed", update_beta_track_enabled: false }));

  offered = { zip: resolve(brokenZip), version: brokenVersion };
  spawn(join(app, "openwhisper.exe"), [], {
    detached: true, stdio: "ignore", cwd: app,
    env: {
      ...process.env,
      OPENWHISPER_UPDATE_FEED_URL: `${origin}/releases/latest`,
    },
  }).unref();
  await openUpdates();
  await ui(`Installed version: v${oldVersion}`);
  await ui("No stable release has been published yet. Turn on Get beta updates to receive test releases.");
  await ui("Beta channel", "Toggle");
  await until("beta preference saved", 15, () => JSON.parse(readFileSync(profile, "utf8")).update_beta_track_enabled);
  // The footer changes as soon as the automatic check finds a release.
  await ui("Close", "Press");
  await ui("Close", "Press");
  await ui(`Update ${brokenVersion} available`, "Press");
  await applyOffer("broken");
  await ui("Previous update failed and was rolled back", "Wait", "broken-rolled-back");
  await ui(`Installed version: v${oldVersion}`);
  check("broken: Windows still lists the previous version", displayVersion() === oldVersion, displayVersion());

  offered = { zip: resolve(goodZip), version: goodVersion };
  await ui("Check Again", "Press");
  await applyOffer("good");
  await openUpdates();
  await ui(`Installed version: v${goodVersion}`);
  await ui("RustyWhisper is up to date", "Wait", "good-updated");
  check("good: Windows lists the new version", displayVersion() === goodVersion, displayVersion());
  check("good: beta preference kept", JSON.parse(readFileSync(profile, "utf8")).update_beta_track_enabled);
  check("good: the uninstaller is kept", existsSync(join(app, "unins000.exe")));
} catch (err) {
  // Artifacts are awkward to read from a failed run, so leave the evidence in the log.
  console.log(spawnSync("powershell", ["-NoProfile", "-Command",
    "Get-CimInstance Win32_Process | Where-Object Name -match 'openwhisper' | Format-List Name,ProcessId,CommandLine | Out-String -Width 2000"],
    { encoding: "utf8" }).stdout);
  for (const dir of [join(data, "logs"), join(data, "updates")])
    for (const name of existsSync(dir) ? readdirSync(dir) : [])
      if (/\.(log|txt|json)$/.test(name)) console.log(`--- ${name}\n${readFileSync(join(dir, name), "utf8").slice(-4000)}`);
  throw err;
} finally {
  if (existsSync(join(data, "logs"))) cpSync(join(data, "logs"), join(out, "logs"), { recursive: true });
  spawnSync("taskkill", ["/f", "/im", "openwhisper.exe"]);
  server.close();
}
process.exit(0);
