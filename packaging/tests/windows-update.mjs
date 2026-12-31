// Install an older build, then update it through its own window from a local feed.
// First a broken release, which must roll back, then a good one. CI runners only:
// this installs the app and changes the user's profile and registry.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, createReadStream, cpSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { basename, join, resolve } from "node:path";

if (process.env.GITHUB_ACTIONS !== "true" || process.env.RUNNER_ENVIRONMENT !== "github-hosted")
  throw new Error("Run this only on a disposable GitHub-hosted runner.");

const [setup, oldVersion, goodZip, goodVersion, brokenZip, brokenVersion] = process.argv.slice(2);
const { chromium } = createRequire(join(process.env.PLAYWRIGHT_DIR, "package.json"))("playwright-core");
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

let browser;
async function connect() {
  return until("the app window", 120, async () => {
    await browser?.close().catch(() => {});
    browser = await chromium.connectOverCDP("http://127.0.0.1:9333", { timeout: 5000 });
    for (const page of browser.contexts().flatMap(c => c.pages())) {
      if (await page.locator(".ow-titlebar__right").count().catch(() => 0)) return page;
    }
  });
}
const invoke = (page, command, args = {}) =>
  page.evaluate(([c, a]) => window.__TAURI_INTERNALS__.invoke(c, a), [command, args]);
const runningVersion = async page => (await invoke(page, "check_for_updates")).currentVersion;

// The automatic check after launch puts a notice in the title bar.
async function openNotice(page) {
  const notice = page.locator("#updateNoticeButton");
  await notice.waitFor({ timeout: 60_000 });
  check(`the title bar offers ${offered.version}`, (await notice.innerText()).includes(offered.version));
  await notice.click();
}
// The next automatic check is hours away, so ask for one.
async function openMenu(page) {
  await page.getByRole("button", { name: "Help", exact: true }).or(page.getByRole("menuitem", { name: "Help", exact: true })).click();
  await page.getByRole("menuitem", { name: "Check for Updates..." }).click();
}

async function applyOffer(page, label, open) {
  const before = pids();
  await open(page);
  await page.getByText(`OpenWhisper ${offered.version} is available`).waitFor({ timeout: 60_000 });
  check(`${label}: the update window offers ${offered.version}`, true);
  await page.screenshot({ path: join(out, `${label}-offer.png`) });
  await page.getByRole("button", { name: "Download and install" }).click();
  await until("the app to quit and start again", 240, () => {
    const now = pids();
    return now.length && now.every(pid => !before.includes(pid));
  });
  // The health check is a short-lived process of the same name. Wait for the real window.
  return until("the restarted window", 240, async () => {
    const next = await connect();
    await invoke(next, "check_for_updates");
    return next;
  });
}

try {
  const install = spawnSync(resolve(setup), ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"], { timeout: 180_000 });
  check("the older version installs", install.status === 0, String(install.error ?? install.status));
  check("Windows lists the older version", displayVersion() === oldVersion, displayVersion());

  // Runners are elevated, where WebView2 takes extra arguments only from machine policy.
  const policy = spawnSync("reg", ["add", "HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments",
    "/v", "openwhisper.exe", "/t", "REG_SZ", "/d", "--remote-debugging-port=9333", "/f"], { encoding: "utf8" });
  check("the test can watch the window", policy.status === 0, policy.stderr);

  offered = { zip: resolve(brokenZip), version: brokenVersion };
  spawn(join(app, "openwhisper.exe"), [], {
    detached: true, stdio: "ignore", cwd: app,
    env: {
      ...process.env,
      OPENWHISPER_UPDATE_FEED_URL: `${origin}/releases/latest`,
    },
  }).unref();
  let page = await connect();
  const stable = await invoke(page, "check_for_updates");
  check("the older version is running", stable.currentVersion === oldVersion, stable.currentVersion);
  check("beta updates off: no alpha is offered", !stable.updateAvailable && stable.channel === "stable", JSON.stringify(stable));

  await invoke(page, "update_settings", { patch: { guidedSetupState: "completed", betaChannel: true } });
  await page.reload();
  page = await connect();

  page = await applyOffer(page, "broken", openNotice);
  check("broken: the previous version is running again", await runningVersion(page) === oldVersion);
  check("broken: Windows still lists the previous version", displayVersion() === oldVersion, displayVersion());
  await page.getByText("Previous update failed and was rolled back").waitFor({ timeout: 30_000 });
  await page.screenshot({ path: join(out, "broken-rolled-back.png") });

  offered = { zip: resolve(goodZip), version: goodVersion };
  await page.reload();
  page = await connect();
  page = await applyOffer(page, "good", openMenu);
  check("good: the new version is running", await runningVersion(page) === goodVersion);
  check("good: Windows lists the new version", displayVersion() === goodVersion, displayVersion());
  const settled = await invoke(page, "check_for_updates");
  check("good: settings are kept and nothing newer is offered", settled.channel === "beta" && !settled.updateAvailable, JSON.stringify(settled));
  check("good: the uninstaller is kept", existsSync(join(app, "unins000.exe")));
  await page.screenshot({ path: join(out, "good-updated.png") });
} catch (err) {
  // Artifacts are awkward to read from a failed run, so leave the evidence in the log.
  console.log(spawnSync("powershell", ["-NoProfile", "-Command",
    "Get-CimInstance Win32_Process | Where-Object Name -match 'openwhisper|msedgewebview2' | Format-List Name,ProcessId,CommandLine | Out-String -Width 2000"],
    { encoding: "utf8" }).stdout);
  for (const dir of [join(data, "logs"), join(data, "updates")])
    for (const name of existsSync(dir) ? readdirSync(dir) : [])
      if (/\.(log|txt|json)$/.test(name)) console.log(`--- ${name}\n${readFileSync(join(dir, name), "utf8").slice(-4000)}`);
  throw err;
} finally {
  await browser?.contexts().flatMap(c => c.pages())[0]?.screenshot({ path: join(out, "last.png"), timeout: 5000 }).catch(() => {});
  if (existsSync(join(data, "logs"))) cpSync(join(data, "logs"), join(out, "logs"), { recursive: true });
  spawnSync("taskkill", ["/f", "/im", "openwhisper.exe"]);
  await browser?.close().catch(() => {});
  server.close();
}
process.exit(0);
