// Run after npm run ui:build with Playwright and its Chromium browser installed.
// No Tauri bridge or web server. This exercises only the browser preview with
// synthetic data and writes screenshots to target/ui-check when requested.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

const root = path.resolve(__dirname, "../..");
const dist = path.join(root, "ui", "dist");
const screenshots = process.argv.includes("--screenshots");

// Exercise the real Python widgets beside the Rust app's browser preview.
// Compare logical geometry so different Qt / Chromium glyph hinting is fine.
async function comparePython(browser, page) {
  const fs = require("node:fs");
  const out = path.join(root, "target", "ui-check");
  const python = process.env.OW_QT_PYTHON;
  assert(python && process.env.OW_QT_SOURCE, "Set OW_QT_PYTHON and OW_QT_SOURCE for --compare-python");
  fs.mkdirSync(out, {recursive: true});
  require("node:child_process").execFileSync(python,
    ["-I", "-B", path.join(__dirname, "quick_record_peer.py"), out], {timeout: 300_000});
  const expected = JSON.parse(fs.readFileSync(path.join(out, "quick-record-python.json"), "utf8"));
  const selectors = {start:"#successButton", engine:".ow-qr-engine-summary",
    options:'[aria-label="Recording options"]', upload:"#dropZone", stage:".ow-qr-stage"};
  const reference = fs.readFileSync(path.join(out, "quick-record-python.png"));
  const preview = await page.screenshot({scale:"css"});
  const pair = await browser.newPage({viewport:{width:2608,height:756}});
  await pair.setContent(`<!doctype html><meta charset="utf-8"><style>
    body{margin:0;display:flex;background:#111113;color:#eee;padding:16px;gap:16px;font:21px "Segoe UI"}
    figure{margin:0}figcaption{display:flex;justify-content:space-between;line-height:52px}
    small{color:#bbb;font-size:16px}img{display:block}
    </style>
    <figure><figcaption>Python · PyQt6<small>1280 × 672 · Simulated host</small></figcaption>
      <img src="data:image/png;base64,${reference.toString("base64")}"></figure>
    <figure><figcaption>Rust · React<small>1280 × 672 · Simulated host and sample history</small></figcaption>
      <img src="data:image/png;base64,${preview.toString("base64")}"></figure>`);
  await pair.screenshot({path:path.join(out, "quick-record-comparison.png")});
  await pair.close();
  for (const [name, selector] of Object.entries(selectors)) {
    const {x, y, width, height} = await page.locator(selector).boundingBox();
    const delta = [x, y, width, height].map((value, i) => Math.round(value) - expected[name][i]);
    console.log(name, "Rust minus Python [x, y, width, height]", delta);
    assert(delta.every(d => Math.abs(d) <= 5), name + " differs from Python by more than 5 logical pixels");
  }
}

async function exercise(browser, width, height, scale, deviceScaleFactor = 1, quickOnly = false) {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor, reducedMotion: "reduce" });
  const errors = [];
  const scripts = new Set();
  page.on("pageerror", (err) => errors.push(err.message));
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    const file = url.pathname === "/" ? "index.html" : url.pathname.slice(1);
    if (file !== "index.html" && !file.startsWith("assets/")) return route.abort();
    if (file.endsWith(".js")) scripts.add(file);
    return route.fulfill({ path: path.join(dist, file) });
  });
  // Keep the production build unchanged. Capture the browser preview bus
  // from its subscription to deliver test revisions like Tauri would.
  await page.addInitScript(() => {
    const listen = EventTarget.prototype.addEventListener;
    EventTarget.prototype.addEventListener = function (event, ...args) {
      if (event === "walkthrough:ready") {
        window.sendReady = detail => this.dispatchEvent(new CustomEvent(event, { detail }));
      }
      if (event === "dictation:preview") {
        window.sendEvent = (name, detail) => this.dispatchEvent(new CustomEvent(name, {detail}));
        window.sendPreview = (text) => this.dispatchEvent(new CustomEvent(event, {
          detail: { text, stable: text, tail: "" },
        }));
        window.sendRemoteStatus = (status) => this.dispatchEvent(new CustomEvent("remote:status_changed", {
          detail: { pairedHostName: "Studio computer", connected: false, connectedClients: [], ...status },
        }));
        EventTarget.prototype.addEventListener = listen;
      }
      return listen.call(this, event, ...args);
    };
  });
  if (process.argv.includes("--walkthrough-ready")) {
    await checkReady(page, scale, errors);
    await page.close();
    return;
  }
  if (process.argv.includes("--waveform")) {
    await checkWaveform(page, deviceScaleFactor, errors);
    await page.close();
    return;
  }
  if (process.argv.includes("--profile-import")) {
    await page.addInitScript(() => {
      localStorage.setItem("openwhisper.ui.mock.settings.v1", JSON.stringify({
        remotePairedHost: "Studio PC", remoteConnected: true,
      }));
    });
  }
  await page.goto("http://localhost/?pairedRecords=1");
  page.setDefaultTimeout(15000);
  await page.waitForSelector('[role="tab"]');
  if (process.argv.includes("--startup")) {
    const {statSync} = require("node:fs");
    const total = () => [...scripts].reduce((size, file) => size + statSync(path.join(dist, file)).size, 0);
    const quickBytes = total();
    const initial = [...scripts].map(file => path.basename(file));
    console.log("Quick Record JS", quickBytes, initial);
    const secondary = /^(page-(settings|setup)|MeetingModeTab|Walkthrough(Tab|LibraryModal|Review|Column|ReadyWindow|Send)|SnapCanvas|Scratchpad(View|Modal))-/;
    assert.deepEqual(initial.filter(name => secondary.test(name)), [], "Quick Record loaded an unused page");
    const loaded = chunk => [...scripts].some(file => path.basename(file).startsWith(chunk + "-"));
    await page.keyboard.press("Control+,");
    await page.waitForSelector(".ow-sd-window");
    console.log("Settings JS added", total() - quickBytes);
    assert([...scripts].some(name => name.includes("page-settings-")));
    assert(![...scripts].some(name => name.includes("page-setup-")));
    await page.locator(".ow-sd-footer").getByRole("button", { name:"Close" }).click();
    await page.waitForSelector(".ow-sd-window", {state:"detached"});
    await page.keyboard.press("Control+,");
    await page.waitForSelector(".ow-sd-window");
    await page.getByRole("button", {name:"Run guided setup"}).click();
    const setup = page.getByRole("dialog", {name:"Set up OpenWhisper"});
    await setup.waitFor();
    if (screenshots) await setup.screenshot({path:path.join(root,"target","ui-check","startup-setup.png")});
    assert([...scripts].some(name => name.includes("page-setup-")));
    await page.getByRole("button", {name:"All settings",exact:true}).click();
    await page.waitForSelector(".ow-sd-window");
    await page.locator(".ow-sd-footer").getByRole("button", { name:"Close" }).click();
    await page.waitForSelector(".ow-sd-window", {state:"detached"});

    // The mode rail must keep keyboard focus even on the first visit to a deferred tab.
    const mode = name => page.getByRole("tab", {name, exact:true});
    const next = async (from, to, controls) => {
      await mode(from).press("ArrowDown");
      await page.locator(controls).waitFor();
      assert.equal(await mode(to).getAttribute("aria-selected"), "true");
      assert(await mode(to).evaluate(el => el === document.activeElement));
    };
    assert(!loaded("WalkthroughTab") && !loaded("MeetingModeTab"));
    await next("Quick Record", "Walkthrough", "#walkthroughColumn");
    assert(loaded("WalkthroughTab") && !loaded("MeetingModeTab") && !loaded("WalkthroughLibraryModal"));
    await next("Walkthrough", "Meeting Mode", "#meetingColumn");
    assert(loaded("MeetingModeTab"));
    await next("Meeting Mode", "Quick Record", ".ow-qr-column");
    assert(!loaded("ScratchpadView"));
    const openDraft = async () => {
      await page.getByRole("menuitem", {name:"View", exact:true}).click();
      await page.getByRole("menuitem", {name:"Scratchpad", exact:true}).click();
      const editor = page.getByRole("dialog", {name:"Scratchpad"}).locator("textarea");
      await editor.waitFor();
      return editor;
    };
    const draft = await openDraft();
    await draft.fill("Retain my draft");
    assert(loaded("ScratchpadView"));
    await page.getByRole("button", {name:"Close Scratchpad"}).click();
    const reopened = await openDraft();
    assert.equal(await reopened.inputValue(), "Retain my draft");
    await page.getByRole("button", {name:"Close Scratchpad"}).click();
    const expectSaved = (id) => page.waitForFunction((id) =>
      JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1") ?? "{}").lastTabIndex === id, id);
    const reopen = async (label) => {
      await page.reload();
      await page.getByRole("tab", {name:label,selected:true}).waitFor();
    };
    await mode("Walkthrough").click();
    await expectSaved(3);
    await reopen("Walkthrough");
    await mode("Meeting Mode").click();
    await expectSaved(2);
    await reopen("Meeting Mode");
    await page.evaluate(() => window.sendEvent("openwhisper://navigate",{destination:"quick_record"}));
    await expectSaved(0);
    const seed = (id,notice=null) => page.evaluate(([id, notice]) => {
      const key="openwhisper.ui.mock.settings.v1";
      localStorage.setItem(key, JSON.stringify({...JSON.parse(localStorage.getItem(key)),
        lastTabIndex:id, meetingModeNotice:notice}));
    }, [id,notice]);
    await seed(1);
    await reopen("Quick Record");
    await seed(2,"linux_preview");
    await reopen("Quick Record");
    await mode("Meeting Mode").click();
    const notice=page.getByRole("dialog",{name:"Meeting Mode on Linux"});
    await notice.getByRole("button",{name:"Cancel"}).click();
    assert.equal(await mode("Quick Record").getAttribute("aria-selected"),"true");
    await mode("Meeting Mode").click();
    await notice.getByRole("button",{name:"Continue"}).click();
    await page.locator("#meetingColumn").waitFor();
    await reopen("Meeting Mode");
    console.log("First tab visits, keyboard focus, drafts, saved modes and preview acknowledgement passed");
    assert.deepEqual(errors, []);
    await page.close();
    return;
  }
  const setScale = () => page.evaluate((factor) => {
    document.documentElement.style.setProperty("--ow-font-scale", String(factor));
  }, scale);
  await setScale();

  const button = (name) => page.getByRole("button", { name, exact: typeof name === "string" });
  const tab = async (name) => {
    await page.getByRole("tab", { name, exact: true }).click();
    await page.locator({ "Quick Record": ".ow-qr-column", Walkthrough: "#walkthroughColumn", "Meeting Mode": "#meetingColumn" }[name]).waitFor();
  };
  async function check(view, selector = "body", capture = true) {
    const clipped = await page.locator(selector).evaluate(async (container) => {
      await document.fonts.ready;
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      return [container, ...container.querySelectorAll("*")]
        .filter((el) => el.clientWidth && el.scrollWidth > el.clientWidth + 4
          && !el.matches("select, textarea, input")
          && getComputedStyle(el).textOverflow !== "ellipsis")
        .map((el) => el.className || el.tagName);
    });
    if (screenshots && capture) {
      await page.screenshot({
        path: path.join(root, "target", "ui-check", `studio-${width}-${view}.png`),
        animations: "disabled",
      });
    }
    assert.deepEqual(clipped, [], `${width}px ${view} overflow in ${clipped.join(", ")}`);
    assert.deepEqual(errors, []);
  }

  if (process.argv.includes("--busy-quit")) {
    await page.keyboard.press("Control+,");
    const settings = page.locator(".ow-sd-window");
    await settings.waitFor();
    const prompt = page.getByRole("dialog", {name:"Quit OpenWhisper?"});
    const keep = prompt.getByRole("button", {name:"Keep working"});
    for (const key of ["Escape", "Enter"]) {
      await page.evaluate(requestId => window.sendEvent("consent:request", {
        requestId, kind:"quit_busy", title:"Quit OpenWhisper?",
        destination:"a recording, a transcription, a component download",
        detail:"Quitting now will stop this work before it finishes.",
        allowLabel:"Quit anyway", denyLabel:"Keep working",
      }), "quit-" + key);
      await keep.waitFor();
      await check("busy-quit", ".ow-modal", key === "Escape");
      assert(await keep.evaluate(el => document.activeElement === el));
      await keep.click({trial:true});
      await page.keyboard.press(key);
      await prompt.waitFor({state:"hidden"});
      assert(await settings.isVisible(), "closing the prompt also closed Settings");
    }
    console.log("Confirmed safe Quit focus over Settings", width, height, scale, deviceScaleFactor);
    await page.close();
    return;
  }

  if (process.argv.includes("--profile-import")) {
    await page.keyboard.press("Control+,");
    await page.waitForSelector(".ow-sd-window");
    const input = page.getByRole("textbox", {name:"OpenWhisper data folder"});
    const pick = page.getByRole("checkbox", {name:/Meeting recordings/});
    await button("Run guided setup").click();
    await button(/Bring over existing OpenWhisper data/).click();
    await input.fill("D:/Setup profile");
    await button("Review import").click();
    assert(!await pick.isChecked());
    await pick.check();
    await button("Prepare import").scrollIntoViewIfNeeded();
    await check("setup-import", ".ow-profile-import");
    await button("Cancel").click();
    await button("All settings").click();
    await page.waitForSelector(".ow-sd-window");
    const open = async (id) => {
      const menu = page.locator(".ow-sd-choose select");
      if (await menu.isVisible()) await menu.selectOption(id);
      else {
        const groups = await menu.locator("optgroup").evaluateAll(nodes =>
          nodes.map(node => [...node.children].map(option => option.value)));
        const group = groups.findIndex(ids => ids.includes(id));
        assert(group >= 0, id);
        await page.locator(".ow-sd-rail__item").nth(group + 1).click();
        // Opening Downloads can replace the rail with the compact selector.
        if (await menu.isVisible()) await menu.selectOption(id);
        else await page.locator(".ow-sd-rail__child").nth(groups[group].indexOf(id)).click();
      }
      assert.equal(await menu.inputValue(), id);
    };
    await open("backup");
    await input.fill("D:/Old profile");
    await button("Review import").click();
    assert(!await pick.isChecked());
    await pick.check();
    await input.fill("D:/Another profile");
    assert.equal(await button("Prepare import").count(), 0);
    await button("Review import").click();
    assert(!await pick.isChecked());
    await pick.check();
    await button("Prepare import").scrollIntoViewIfNeeded();
    await check("profile-import", ".ow-sd-scroll");
    await button("Prepare import").click();
    await page.getByText("Ready to import on restart").waitFor();
    await page.getByText(/42 transcripts .*3 meetings .*14 dictionary terms/).waitFor();
    await open("actions");
    const setup = page.locator(".ow-action-agent");
    await setup.getByRole("button", {name:/Paired host/}).click();
    await button("Set it up").click();
    await setup.getByText(/Quick answers send your request to Studio PC/).waitFor();
    assert(await setup.getByRole("radio", {name:"Open a session"}).isDisabled());
    assert.equal(await setup.getByRole("radio", {name:"Quick answer"}).getAttribute("aria-checked"), "true");
    await setup.getByLabel("Model (optional)").scrollIntoViewIfNeeded();
    if (screenshots) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
    await check("paired-answer", ".ow-sd-scroll");
    console.log("Reviewed import and paired quick answers", width, height, scale, deviceScaleFactor);
    await page.close();
    return;
  }

  if (process.argv.includes("--record-once")) {
    const normal = page.getByRole("radio", {name:/Plain dictation/});
    await normal.click();
    await button("Email options").click();
    await check("profile-menu", ".ow-qr-column");
    await page.getByRole("menuitem", {name:"Record once with this profile"}).click();
    const format = page.locator(".ow-qr-column > .ow-qr-format strong");
    await format.filter({hasText:"Email"}).waitFor();
    await check("profile-recording");
    await button(/^Stop/).click();
    const result = page.getByRole("region", {name:"Transcription output"});
    const title = result.locator(".ow-stage-heading");
    await title.filter({hasText:"Email"}).waitFor();
    const styles = result.getByRole("combobox", {name:"Another style"});
    assert(!(await styles.locator("option").allTextContents()).includes("Email"));
    const text = result.locator(".ow-qr-transcript-body");
    await result.getByRole("tab", {name:"Raw"}).click();
    const original = await text.innerText();
    assert(original.trim());
    await styles.selectOption({label:"Support ticket"});
    await title.filter({hasText:"Support ticket"}).waitFor();
    assert.equal(await text.innerText(), "Support ticket\n\n" + original);
    await check("profile-preview", ".ow-qr-transcript-section");
    await styles.selectOption({label:"Standard cleanup"});
    await title.filter({hasText:"Standard cleanup"}).waitFor();
    assert.equal((await text.innerText()).toLowerCase(), original);
    await result.getByRole("tab", {name:"Raw"}).click();
    assert.equal(await text.innerText(), original);
    await result.getByRole("button", {name:"Done", exact:true}).click();
    await normal.waitFor();
    assert.equal(await normal.getAttribute("aria-checked"), "true");
    await format.filter({hasText:"Plain dictation"}).waitFor();
    await page.locator(".ow-recent__profile[aria-label=Email]").first().waitFor();
    const editEmail = async () => {
      await button("Email options").click();
      await page.getByRole("menuitem", {name:/Edit profile/}).click();
      await page.locator(".ow-profile-editor").waitFor();
      assert.equal(await page.getByLabel("Name", {exact:true}).inputValue(), "Email");
    };
    const closeSettings = async () => {
      await page.keyboard.press("Escape");
      await page.locator(".ow-sd-window").waitFor({state:"hidden"});
    };
    await editEmail();
    const editor = page.locator(".ow-profile-editor");
    const directions = editor.getByLabel("Output instructions");
    assert.notEqual(await directions.inputValue(), "A test draft");
    await directions.fill("A test draft");
    await editor.getByLabel("Words to try this profile on").fill("draft words");
    await button("Try it").click();
    await editor.getByLabel("What this profile wrote").filter({hasText:"draft words"}).waitFor();
    await check("profile-trial", ".ow-sd-scroll");
    await closeSettings();
    await editEmail();
    assert.equal(await directions.inputValue(), "A test draft", "Closing Settings saves a valid draft");
    const app = editor.getByLabel("Use automatically in apps or sites");
    await app.fill("Example.exe");
    await app.press("Enter");
    assert.equal(await app.inputValue(), "");
    await button("Remove Example.exe").click();
    await editor.getByRole("button", {name:"Delete", exact:true}).click();
    const prompt = page.getByRole("dialog", {name:"Delete profile?"});
    await prompt.getByRole("button", {name:"Cancel"}).click();
    await editor.waitFor();
    await check("profile-editor", ".ow-sd-scroll");
    await button("Profile color teal").click();
    await button("Profile icon").click();
    await check("profile-icons", ".ow-sd-scroll");
    await button("Icon star").click();
    await button("Save profile").click();
    await page.getByText(/Saved profile "Email"/).waitFor();
    await button("All profiles").click();
    await check("profile-library", ".ow-sd-scroll");
    const card = editor.locator(":scope > .ow-sd-home-card").first();
    for (const motion of ["no-preference", "reduce"]) {
      await page.emulateMedia({ reducedMotion: motion });
      await button("Edit Email").click();
      const animating = await card.evaluate(async el => {
        const animations = el.getAnimations().filter(a => a.effect.getTiming().duration === 340);
        await Promise.all(animations.map(a => a.finished));
        return animations.length;
      });
      assert.equal(animating, motion === "reduce" ? 0 : 1);
      assert.equal(await directions.inputValue(), "A test draft");
      if (motion !== "reduce") await button("All profiles").click();
    }
    await closeSettings();
    const tile = page.locator('[data-upload-profile="email"]');
    await tile.locator('[data-profile-icon="star"]').waitFor();
    assert.equal(await tile.locator("..").getAttribute("data-profile-color"), "teal");
    await page.locator("input[type=file]").first().setInputFiles({
      name: "waiting.wav", mimeType: "audio/wav", buffer: Buffer.from("browser preview"),
    });
    const queue = page.locator("#uploadFileCard");
    await queue.waitFor();
    await button(/Start Recording/i).click();
    await button(/^Stop/).click();
    await result.waitFor();
    assert(await queue.isHidden());
    await result.getByRole("button", {name:"Done", exact:true}).click();
    await queue.waitFor();
    assert((await queue.innerText()).includes("waiting.wav"));
    assert.deepEqual(errors, []);
    console.log("One-time profile, original words and unchanged default passed at", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--walkthrough-writing")) {
    await tab("Walkthrough");
    await page.locator(".ow-recent-row").filter({ hasText: "Configure Parakeet" }).click();
    const review = page.locator(".ow-wt-review").last();
    const regenerate = review.getByRole("button", { name: "Regenerate", exact: true });
    await regenerate.waitFor();
    const cancel = review.getByRole("button", { name: "Cancel write-up", exact: true });
    const original = review.getByText("Version 1 of 1", { exact: true });
    await original.waitFor();
    const simulateWriting = async () => {
      await page.evaluate(() => {
        window.stopped = [];
        window.__TAURI_INTERNALS__ = { invoke: async (command, args) => {
          if (command === "generate_walkthrough_writeup") {
            window.job = {id: args.id, operation: args.operation, automatic: false, stopping: false};
            window.sendEvent("walkthrough:writing", window.job);
            return new Promise((_, reject) => { window.resolveStop = () => {
              delete window.__TAURI_INTERNALS__;
              window.sendEvent("walkthrough:writing", null);
              reject("canceled");
            }; });
          }
          if (command === "cancel_walkthrough_writeup") {
            window.stopped.push(args);
            window.sendEvent("walkthrough:writing", {...window.job, stopping:true});
            return true;
          }
          throw Error("Unexpected writer IPC " + command);
        }};
      });
    };
    const start = async () => {
      await simulateWriting();
      await regenerate.click();
      await cancel.waitFor();
      assert(await review.getByRole("button", {name:/Generating/}).isDisabled());
    };
    const verifyStop = async () => {
      await review.getByText(/Stopping the write-up/).waitFor({timeout:2000});
      const state = await page.evaluate(() => ({stopped: window.stopped, job: window.job}));
      assert(state.job.operation.length > 10);
      assert.deepEqual(state.stopped, [{id: state.job.id, operation: state.job.operation}]);
      assert(await cancel.isDisabled());
      await page.evaluate(() => window.resolveStop());
      await cancel.waitFor({state:"hidden"});
      await original.waitFor();
      await page.waitForFunction(() => !document.querySelector(".ow-wt-writing"));
      return state.job.operation;
    };
    await start();
    await check("writing", ".ow-wt-review");
    await cancel.click();
    const initial = await verifyStop();
    await button("Open library").click();
    const library = page.getByRole("dialog", {name:"Walkthrough Library"});
    await library.getByRole("button", {name:"Regenerate"}).waitFor();
    await start();
    await page.keyboard.press("Escape");
    assert.notEqual(await verifyStop(), initial);
    assert(await library.isVisible());
    await start();
    await library.getByRole("button", {name:"Close", exact:true}).click();
    await verifyStop();
    assert(await library.isVisible());
    await library.getByRole("button", {name:"Close", exact:true}).click();
    await library.waitFor({state:"hidden"});

    await page.evaluate(() => window.sendEvent("walkthrough:writing", {
      id:"wt-301", operation:"automatic", automatic:true, stopping:false,
    }));
    await page.getByText("Your as-spoken walkthrough is saved.").waitFor();
    assert(await button("Start Walkthrough").isDisabled());
    await check("writing-auto");
    await page.evaluate(() => window.sendEvent("walkthrough:writing", null));
    await regenerate.waitFor();
    assert.deepEqual(errors, []);
    console.log("Walkthrough automatic and retry controls passed at", width);
    await page.close();
    return;
  }

  async function prepareFirstMeeting() {
    const dialog = page.getByRole("dialog", { name: "Set up Meeting Mode" });
    await dialog.waitFor();
    const command = name => dialog.getByRole("button", { name, exact: true });
    await dialog.getByText("Speech transcription", {exact: true}).waitFor();
    assert(await command("Start Meeting").isDisabled());
    await check("meeting-setup", ".ow-meeting-setup");
    if (await command("Download missing files").isVisible()) {
      await command("Download missing files").click();
      await dialog.getByText("Local model installed").waitFor();
    }
    await command("Check audio").click();
    await dialog.getByText(/Say a few words/).waitFor();
    await check("meeting-input", ".ow-meeting-setup");
    await dialog.getByText(/Checking system audio with a short tone/).waitFor();
    await dialog.getByText("Ready to start a meeting.").waitFor();
    await check("meeting-ready", ".ow-meeting-setup");
    await command("Start Meeting").click();
    await dialog.waitFor({state:"hidden"});
  }

  async function exerciseMeetingAgent() {
    await page.evaluate(() => {
      window.agentCopies = [];
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        async writeText(text) {
          if (window.clipboardBusy) throw Error("Test clipboard is busy");
          window.agentCopies.push(text);
        }
      }});
    });
    const own = page.getByRole("radio", { name: /My own agent/ });
    const copy = button("Copy prompt for your own agent");
    const dialog = page.getByRole("dialog", {name: "Copy meeting agent prompt"});
    await copy.click();
    await dialog.waitFor();
    assert(await dialog.getByRole("checkbox").isChecked());
    assert(await dialog.getByText("http://127.0.0.1:8767/mcp").isVisible());
    await check("agent-setup");
    await dialog.getByRole("button", {name:"Cancel"}).click();
    assert.equal(await page.evaluate(() => window.agentCopies.length),0);
    assert.equal(await own.isChecked(), false);
    await button("Allow writes").click();
    await dialog.getByRole("checkbox").uncheck();
    await button("Enable MCP and copy prompt").click();
    await button("Writes on").waitFor();
    assert.equal(await own.isChecked(),false);
    const first = await page.evaluate(() => window.agentCopies[0]);
    assert(first.includes("get_meeting_intelligence_context") && !first.includes("127.0.0.1"));
    await own.click();
    await button("MCP permissions").waitFor();
    await check("agent-ready");
    await button("Meeting agent connection details").click();
    await dialog.getByRole("checkbox").check();
    await dialog.getByRole("button",{name:"Copy prompt", exact:true}).click();
    await dialog.waitFor({state:"hidden"});
    assert((await page.evaluate(() => window.agentCopies[1])).includes("127.0.0.1:8767/mcp"));
    await button("Writes on").click();
    await button("Allow writes").waitFor();
    await button("Allow writes").click();
    await button("Writes on").waitFor();
    assert.equal(await page.evaluate(() => window.agentCopies.length),2);
    await page.evaluate(() => window.clipboardBusy = true);
    await copy.click();
    await page.getByText(/Test clipboard is busy/).waitFor();
    await page.evaluate(() => window.clipboardBusy = false);
    await copy.click();
    await page.waitForFunction(() => window.agentCopies.length === 3);
    assert.equal(await page.evaluate(() => window.agentCopies[2]),first);
    assert(await own.isChecked());
    await button("Writes on").click();
    await button("Allow writes").waitFor();
    await page.evaluate(() => { delete navigator.clipboard; });
  }
  async function exerciseMcpSetup() {
    const card = page.locator(".ow-sd-mcp-grid").locator(".ow-sd-home-card").first();
    const toggle = page.getByRole("switch", { name: "Toggle Local MCP Server Session" });
    await card.getByRole("button", {name: "Copy Claude Code command", disabled: false}).waitFor();
    assert(await toggle.isChecked());
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        async writeText(text) { window.lastSetup = text; },
      }});
    });
    const preview = card.locator(".ow-sd-code-box");
    const address = card.getByLabel("Local MCP address");
    const url = await address.innerText();
    assert.equal(url, "http://127.0.0.1:8767/mcp");
    for (const [label, copyLabel, prefix] of [
      ["Claude Code", "Copy Claude Code command", "claude mcp add"],
      ["Setup prompt", "Copy setup prompt", "Register OpenWhisper"],
      ["Cursor", "Copy Cursor JSON", "mcpServers"],
      ["ChatGPT", "Copy ChatGPT config", "[mcp_servers.openwhisper]"],
    ]) {
      await card.getByRole("radio", { name: label, exact: true }).click();
      await preview.filter({ hasText: prefix }).waitFor();
      const masked = await preview.innerText();
      assert(masked.includes("Bearer ••••••••••••") && masked.includes(url));
      assert(!masked.includes("preview-access-token"));
      if (label === "Claude Code") {
        if (screenshots) await page.locator(".ow-toast").first().waitFor({ state: "hidden" });
        await address.evaluate(el => el.scrollIntoView({block: "start"}));
        await check("mcp-setup", ".ow-sd-scroll");
      }
      await button(copyLabel).click();
      const copied = await page.evaluate(() => window.lastSetup);
      assert(copied.includes(prefix) && copied.includes("Bearer preview-access-token") && copied.includes(url));
      if (label === "Cursor") assert.equal(JSON.parse(copied).mcpServers.openwhisper.url, url);
    }
    await button("Advanced connection").click();
    const port = card.getByRole("spinbutton", {name:"Loopback port"});
    assert(await port.isDisabled());
    await button("Copy token").click();
    assert.equal(await page.evaluate(() => window.lastSetup), "preview-access-token");
    await card.getByRole("radio", { name: "Another computer" }).click();
    await card.getByText(/This address only works/).waitFor();
    assert.equal(await button("Copy token").count(), 0);
    assert.equal(await preview.count(), 0);
    await card.getByRole("radio", { name: "This computer" }).click();
    await toggle.click();
    await card.getByRole("button",{ name: "Copy ChatGPT config", disabled:true }).waitFor();
    assert(await button("Copy address").isDisabled());
    assert.equal(await preview.count(), 0);
    assert.equal(await button("Copy token").count(), 0);
    await port.fill("9887");
    await port.press("Tab");
    await address.filter({ hasText: "127.0.0.1:9887/mcp" }).waitFor();
    await toggle.click();
    const confirm = page.getByRole("dialog", {name:"Start Local MCP Server Session?"});
    await confirm.getByText(/127.0.0.1:9887/).waitFor();
    await confirm.getByRole("button",{name:"Start session"}).click();
    await preview.filter({ hasText: "127.0.0.1:9887/mcp" }).waitFor();
    await button("Copy ChatGPT config").click();
    assert((await page.evaluate(() => window.lastSetup)).includes("127.0.0.1:9887/mcp"));
    assert(!(await card.innerText()).includes("preview-access-token"));
    await page.evaluate(() => { delete navigator.clipboard; delete window.lastSetup; });
  }
  async function checkOverlay() {
    const toggle = name => page.getByRole("switch", { name, exact: true });
    const panel = page.locator(".ow-look-layout");
    await panel.waitFor();
    const stage = panel.getByLabel("Preview stage");
    const picker = page.getByRole("button", { name: /Bait ball/ }).locator("..");
    const options = picker.locator("button.ow-segmented__btn");
    assert.equal(await options.count(), 11);
    assert.match(await picker.locator('[aria-pressed="true"]').innerText(), /Bars/);
    await stage.selectOption("Recording");
    await panel.locator("canvas").waitFor();
    assert.equal(await page.locator(".ow-sd-scroll canvas").count(), 1);
    const selected = () => page.evaluate(() =>
      JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).overlayLabelParts);
    await toggle("Recording label").click();
    assert.deepEqual(await selected(), {dot:true,status:false,timer:true});
    await toggle("Live dot").click();
    assert.deepEqual(await selected(), {dot:false,status:false,timer:true});
    await toggle("Elapsed time").click();
    assert.deepEqual(await selected(), {dot:false,status:false,timer:false});
    for (const name of ["Recording label","Live dot","Elapsed time"]) await toggle(name).click();
    await panel.evaluate(el => el.scrollIntoView({block:"center"}));
    await check("overlay-settings", ".ow-sd-scroll");
    await stage.selectOption("MomentCanceled");
    await panel.locator('[data-phase="MomentCanceled"]').waitFor();
    await stage.selectOption("Streaming");
    await panel.getByText("as you speak.").waitFor();
    await stage.selectOption("loop");
    // The browser preview uses simulated levels. Never request a real device.
    await button("Try with my microphone").click();
    await panel.getByText("Simulating microphone levels.").waitFor();
    await button("Stop microphone").click();
    await panel.getByText("Playing a sample voice.").waitFor();
    await toggle("Hide recording overlay").click();
    assert.equal(await panel.locator("canvas").count(),0);
    assert(await toggle("Live dot").isDisabled());
    await toggle("Hide recording overlay").click();
    await panel.locator("canvas").waitFor();
    if (process.argv.includes("--overlay") && width === 1315) {
      for (const option of await options.all()) {
        await option.click();
        await page.waitForFunction(() => !!document.querySelector(".ow-look-preview__stage canvas"));
        await option.evaluate(el => new Promise((resolve,reject) => {
          const deadline=performance.now()+3000;
          function painted() {
            const canvas=document.querySelector(".ow-look-preview__stage canvas");
            if (el.getAttribute("aria-pressed")==="true" && canvas && canvas.getContext("2d")
              .getImageData(0,0,canvas.width,canvas.height).data.some(v => v)) return resolve();
            if (performance.now()>deadline) return reject(Error("No animation for "+el.innerText));
            requestAnimationFrame(painted);
          }
          painted();
        }));
        assert.equal(await toggle("Recording label").isDisabled(), (await option.innerText()).includes("Classic"));
      }
    }
    console.log(`Overlay labels, preview and mic toggle passed at ${width}x${height}`);
  }

  if (process.argv.includes("--overlay")) {
    await page.keyboard.press("Control+,");
    await page.waitForSelector(".ow-sd-window");
    const menu = page.locator(".ow-sd-choose select");
    if (await menu.isVisible()) await menu.selectOption("appearance");
    else {
      await page.locator(".ow-sd-rail__item").last().click();
      await page.locator(".ow-sd-rail__child").filter({hasText:"Appearance"}).click();
    }
    await checkOverlay();
    await page.close();
    return;
  }

  async function historyVersions() {
    const localEntry = page.locator(".ow-hist-card", {hasText: "Tauri v2 IPC architecture review"});
    const modal = page.locator(".ow-entry-modal");
    const versionButton = (name) => modal.getByRole("button", {name, exact:true});
    const shownText = modal.locator(".ow-entry-modal__text");
    const closeEntry = () => page.locator(".ow-entry-modal__footer").getByRole("button", {name:"Close",exact:true}).click();
    await localEntry.click();
    const aiVersion = await shownText.innerText();
    await versionButton("Original").click();
    const rawVersion = await shownText.innerText();
    assert.notEqual(aiVersion, rawVersion);
    await check("history-preview");
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        writeText: async text => { window.copiedPreview = text; }
      }});
    });
    await page.locator(".ow-entry-modal__footer").getByRole("button", {name:"Copy", exact:true}).click();
    assert.equal(await page.evaluate(() => window.copiedPreview), rawVersion);
    await page.evaluate(() => { delete navigator.clipboard; delete window.copiedPreview; });
    await closeEntry();
    await localEntry.click();
    assert.equal(await shownText.innerText(), aiVersion, "Preview must not change History");
    await versionButton("Original").click();
    await versionButton("Use this version").click();
    await localEntry.getByText("Original", {exact:true}).waitFor();
    await page.locator(".ow-recent__text").filter({hasText:rawVersion}).first().waitFor({state:"attached"});
    await closeEntry();
    await localEntry.click();
    assert.equal(await shownText.innerText(), rawVersion);
    await versionButton("AI").click();
    assert.equal(await shownText.innerText(), aiVersion, "Switching must retain the AI alternative");
    await versionButton("Use this version").click();
    await localEntry.getByText("AI cleaned", {exact:true}).waitFor();
    await closeEntry();
    await localEntry.getByRole("button", { name:"Undo AI edit" }).click();
    await localEntry.getByRole("button", { name:"Use AI version" }).click();
    await localEntry.getByText("AI cleaned", {exact:true}).waitFor();
    await modal.waitFor({state:"hidden"});
    await page.locator(".ow-recent__text").filter({hasText:aiVersion}).first().waitFor({state:"attached"});
  }
  if (process.argv.includes("--history-version")) {
    await tab("Quick Record");
    await page.keyboard.press("Control+h");
    await historyVersions();
    await check("history-saved");
    await page.close();
    console.log("History versions passed at", width, height, scale, deviceScaleFactor);
    return;
  }
  if (process.argv.includes("--walkthrough-paste")) {
    await page.keyboard.press("Control+,");
    await page.waitForSelector(".ow-sd-window");
    const menu = page.locator(".ow-sd-choose select");
    async function select(id) {
      // Drive the shared selector at both wide and narrow sizes.
      await menu.selectOption(id, {force:true});
      await page.locator(".ow-hotkey-row").filter({hasText:"Paste latest walkthrough"}).waitFor();
    }
    const row = page.locator(".ow-hotkey-row").filter({hasText:"Paste latest walkthrough"});
    const editor = row.locator(".ow-hotkey-btn");
    await select("walkthroughs");
    const initial = await editor.innerText();
    assert.equal(initial, "Ctrl+Shift+F12");
    const clear = button("Clear Paste latest walkthrough");
    const box = await editor.boundingBox();
    const clearBox = await clear.boundingBox();
    assert(clearBox.y < box.y + box.height, "Clear wrapped below the shortcut");
    await check("walkthrough-shortcuts", ".ow-sd-scroll");
    await editor.click();
    await page.keyboard.press("F9");
    await editor.getByText("F9", {exact:true}).waitFor();
    await select("hotkeys");
    await editor.getByText("F9", {exact:true}).waitFor();
    await row.evaluate(el => el.scrollIntoView({block:"center"}));
    await check("paste-rebound", ".ow-sd-scroll");
    await select("walkthroughs");
    await button("Clear Paste latest walkthrough").click();
    await editor.getByText("Unassigned").waitFor();
    await button("Reset Paste latest walkthrough to default").click();
    await editor.getByText(initial, {exact:true}).waitFor();
    const format = page.locator("select").filter({has:page.locator('option[value="agent_task"]')});
    await format.selectOption("agent_task");
    await page.getByText(/Auto-paste is on/).waitFor();
    await check("walkthrough-paste", ".ow-sd-scroll");
    await page.close();
    console.log(`Walkthrough paste shortcut and Agent mode passed at ${width}x${height}`);
    return;
  }

  if (process.argv.includes("--meeting-finish") && !quickOnly) {
    const dialog = page.getByRole("dialog", { name: "Set up Meeting Mode" });
    if (width === 1216) {
      await page.evaluate(() => {
        const key = "openwhisper.ui.mock.settings.v1";
        localStorage.setItem(key, JSON.stringify({...JSON.parse(localStorage.getItem(key) || "{}"), meetingModeIntroSeen: false}));
      });
      await page.reload();
      await setScale();
      await tab("Meeting Mode");
      const intro = page.getByRole("dialog", {name:"Welcome to Meeting Mode"});
      await intro.waitFor();
      await check("meeting-intro", ".ow-meeting-setup");
      await page.keyboard.press("Escape");
      await intro.waitFor({state:"hidden"});
      await page.waitForFunction(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).meetingModeIntroSeen);
      await tab("Quick Record");
      await page.evaluate(() => window.sendEvent("openwhisper://navigate", {destination:"meeting_setup"}));
      await dialog.waitFor();
      await dialog.getByRole("button", {name:"Back", exact:true}).click();
      await dialog.waitFor({state:"hidden"});
      assert(!await intro.isVisible());
      const output = page.getByRole("switch", {name:"Capture system audio loopback"});
      await output.click();
      await button("Start Meeting").click();
      await dialog.getByText("Off for this meeting").waitFor();
      assert.equal(await dialog.getByText(/short tone/).count(), 0);
      await button("Check audio").click();
      await dialog.getByText("Signal detected").waitFor();
      await dialog.getByRole("button", {name:"Back", exact:true}).click();
      await output.click();
    }
    await tab("Meeting Mode");
    await button("Meeting setup \u2192").click();
    await dialog.getByText("Speech transcription", {exact:true}).waitFor();
    assert(await dialog.getByRole("button", {name:"Done"}).isDisabled());
    await button("Check audio").click();
    await dialog.getByText(/Say a few words/).waitFor();
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    assert.equal(await button("End").count(), 0);
    await page.getByRole("radio", {name:/OpenWhisper/}).click();
    await button("Start Meeting").click();
    await prepareFirstMeeting();
    await button("Approve for this meeting").click();
    const workspace = page.locator(".ow-mtg-live-workspace");
    const session = await workspace.getAttribute("data-meeting-id");
    assert(session);
    await tab("Quick Record");
    await page.getByRole("region", {name:"Meeting microphone"}).waitFor();
    assert(await page.getByRole("region", {name:"Recording options"}).isHidden());
    assert(await button(/Start Recording/i).isEnabled());
    await page.locator('[data-upload-profile="email"]').evaluate(el => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(["test"], "during.wav", {type:"audio/wav"}));
      el.dispatchEvent(new DragEvent("drop", {bubbles:true, cancelable:true, dataTransfer}));
    });
    await check("meeting-quick-record", ".ow-qr-column");
    assert(await page.locator("#uploadFileCard").isHidden());
    await tab("Meeting Mode");
    await workspace.waitFor();
    const updateCapture = (meetingId, message) => page.evaluate(([meetingId, message]) =>
      window.sendEvent("meeting:capture", {meetingId, capture: {
        message, mic_receiving: !message, loopback_receiving: true
      }}), [meetingId, message]);
    const notice = page.locator(".ow-mtg-capture-status");
    await updateCapture(session, "Microphone is connected but no audio blocks are arriving. Check the selected input device.");
    await notice.getByText(/Microphone is connected/).waitFor();
    await check("meeting-capture", "#meetingStagePane");
    await updateCapture("previous", "");
    await page.waitForTimeout(80);
    assert(await notice.isVisible());
    await updateCapture(session, "");
    await notice.waitFor({state: "detached"});
    const drafts = workspace.locator(".ow-mtg-caption");
    const preview = (meetingId, channels) => page.evaluate(([meetingId, channels]) =>
      window.sendEvent("meeting:captions", {meetingId, captions: channels.map(channel => ({
        channel, start_s: 0, end_s: 1.25, final: false,
        text: channel === "mic" ? "Can you hear the mix?" : "Yes, the levels sound good."
      }))}), [meetingId, channels]);
    await preview("previous", ["mic"]);
    await preview(session, ["mic", "loopback"]);
    await drafts.nth(1).getByText("Others").waitFor();
    await drafts.first().getByText("Me").waitFor();
    await check("meeting-captions", "#meetingStagePane");
    assert(await drafts.evaluateAll(rows => rows.every(el => {
      const bounds = el.getBoundingClientRect();
      return bounds.top >= 0 && bounds.bottom <= innerHeight && bounds.right <= innerWidth;
    })), "Both captions should be on screen at " + width);
    await preview("previous", []);
    await page.waitForTimeout(80);
    assert.equal(await drafts.count(), 2);
    await preview(session, ["loopback"]);
    await drafts.first().getByText("Others").waitFor();
    assert.equal(await drafts.count(), 1);
    await preview(session, []);
    await drafts.first().waitFor({state:"detached"});
    const take = button("Take a meeting screenshot");
    const viewShots = button("View meeting screenshots");
    await button("Pause").click();
    await button("Resume").waitFor();
    assert(await take.isDisabled());
    await button("Resume").click();
    await take.click();
    await viewShots.waitFor();
    await take.click();
    await viewShots.filter({hasText:"2"}).waitFor();
    await viewShots.click();
    const gallery = page.getByRole("dialog", { name: "Meeting screenshots" });
    const photo = gallery.locator("img");
    await photo.waitFor();
    assert.equal(await gallery.getByRole("option", {selected:true}).textContent().then(t => t[0]), "2");
    const previousImage = await photo.getAttribute("src");
    await page.keyboard.press("ArrowUp");
    await page.waitForFunction(old => {
      const img = document.querySelector(".ow-shot-gallery img");
      return img?.naturalWidth === 960 && img.src !== old;
    }, previousImage);
    await check("meeting-gallery", ".ow-shot-gallery");
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        async write([item]) {
          const image = await createImageBitmap(await item.getType("image/png"));
          window.meetingShotSize = [image.width, image.height];
        },
      }});
    });
    await gallery.getByRole("button", {name:"Copy image"}).click();
    await gallery.getByText("Image copied").waitFor();
    assert.deepEqual(await page.evaluate(() => window.meetingShotSize), [960,540]);
    await page.evaluate(() => { delete navigator.clipboard; });
    const savedFile = page.waitForEvent("download");
    await gallery.getByRole("button", {name:/Save as/}).click();
    assert.equal((await savedFile).suggestedFilename(), "meeting-1.png");
    await page.keyboard.press("Escape");
    await gallery.waitFor({state:"hidden"});
    await workspace.getByText("Notes & Insights", {exact: true}).click();
    const note = workspace.getByRole("textbox", {name: "Add a timestamped note"});
    const captured = workspace.locator(".ow-selectable").first();
    const savedNotes = ["Review objectives", "Decide timing", "Share minutes"];
    for (const words of savedNotes) {
      await note.fill(words);
      await note.press("Enter");
      await captured.filter({hasText: words}).waitFor();
      assert.equal(await note.inputValue(), "");
    }
    const notesText = await captured.innerText();
    for (const words of savedNotes) assert.equal(notesText.split(words).length, 2, words);
    await check("meeting-notes", "#meetingStagePane");
    await button("End").click();
    const panel = page.getByRole("region", {name:"Meeting progress"});
    await panel.getByText("Step 1 of 6").waitFor();
    assert(await button("Start Meeting").isDisabled());
    assert.equal(await button("End").count(), 0);
    assert.equal(await button("Continue in the background").count(), 0);
    await panel.getByText("Step 4 of 6").waitFor();
    assert(await button("Start Meeting").isEnabled());
    await check("meeting-finishing", "#meetingStagePane");
    if (width === 1216) {
      await tab("Quick Record");
      await tab("Meeting Mode");
      await panel.getByText("Step 4 of 6").waitFor();
      await button("Continue in the background").click();
      await button(/View background progress/).waitFor();
      await button("Start Meeting").click();
      await button("End").waitFor();
      await page.waitForTimeout(1800);
      assert(await button("End").isVisible(), "Background completion must leave the new meeting on screen");
      await button("End").click();
    }
    await button("Close meeting wrap-up").waitFor();
    assert.equal(await page.locator(".ow-mtg-step-row").count(), 6);
    assert.equal(await page.locator(".ow-mtg-step-row[data-status=skipped]").count(), width === 1216 ? 4 : 3);
    await check("meeting-finished", "#meetingStagePane");
    await button(/Read meeting/).click();
    const reader = page.locator(".ow-viewer-dialog");
    await reader.waitFor();
    if (width === 1216) {
      // The second meeting did not capture pictures.
      assert.equal(await reader.getByRole("button", {name:"View meeting screenshots"}).count(), 0);
    } else {
      await reader.getByRole("button", {name:"View meeting screenshots"}).click();
      await photo.waitFor();
      assert.equal(await gallery.getByRole("option").count(), 2);
      await page.keyboard.press("Escape");
      await gallery.waitFor({state:"hidden"});
      assert(await reader.isVisible());
      await reader.getByRole("button", {name:"Full Document", exact:true}).click();
      for (const words of savedNotes) assert((await reader.innerText()).includes(words), words);
      await reader.getByRole("button", {name:"Transcript", exact:true}).click();
      await check("meeting-reader", ".ow-viewer-dialog");
      const tabButton = reader.getByRole("button", {name:"Transcript", exact:true});
      await reader.getByRole("button", {name:"Edit", exact:true}).click();
      const edit = page.getByRole("dialog", {name:"Edit meeting", exact:true});
      await edit.getByLabel("Meeting title").fill("Edited team meeting");
      await edit.getByLabel("New speaker", {exact:true}).fill("Riley");
      await edit.getByRole("button", {name:"Add speaker", exact:true}).click();
      await edit.getByRole("combobox", {name:"Transcript line", exact:true}).selectOption({index:1});
      await edit.getByLabel("Who said it").fill("Riley");
      await edit.getByLabel("What was said").fill("The next check is on Tuesday.");
      await check("meeting-edit", ".ow-reader-editor");
      await edit.getByRole("button", {name:"Save changes"}).click();
      await edit.waitFor({state:"hidden"});
      await reader.getByText(/The next check is on Tuesday/).first().waitFor();
      assert((await reader.innerText()).includes("Riley"));
      assert.equal(await tabButton.getAttribute("aria-pressed"), "true");
      const annotation = reader.getByRole("button", {name:"Agent Notes"});
      await annotation.click();
      const agent = page.getByRole("dialog", {name:"Agent Notes", exact:true});
      await agent.getByLabel("Summary").fill("Next steps");
      await agent.getByRole("textbox", {name:"Notes", exact:true}).fill("Internal note for the agent");
      await agent.getByLabel("Tags (comma-separated)").fill("schedule, test");
      await check("meeting-annotation", ".ow-reader-editor");
      await agent.getByRole("button", {name:"Save", exact:true}).click();
      await agent.waitFor({state:"hidden"});
      await tabButton.focus();
      await page.keyboard.press("F5");
      await annotation.click();
      assert.equal(await agent.getByRole("textbox", {name:"Notes", exact:true}).inputValue(), "Internal note for the agent");
      await page.keyboard.press("Escape");
      await agent.waitFor({state:"hidden"});
      assert.equal(await tabButton.getAttribute("aria-pressed"), "true");
      await reader.getByRole("button", {name:"View meeting screenshots"}).waitFor();
      const save = async (label, ext) => {
        await reader.getByRole("button", {name:/^Save/}).click();
        const download = page.waitForEvent("download");
        await reader.getByRole("menuitem", {name:label}).click();
        const file = await download;
        assert(file.suggestedFilename().endsWith(ext));
        return require("node:fs").readFileSync(await file.path());
      };
      const md = (await save(/Save Full Meeting/, ".md")).toString();
      assert(md.includes("## Transcript"));
      assert(md.includes("Edited team meeting") && md.includes("The next check is on Tuesday."));
      assert(!md.includes("Internal note for the agent"));
      for (const words of savedNotes) assert(md.includes(words), words);
      const pdf = await save(/Export full meeting/, ".pdf");
      assert.equal(pdf.subarray(0, 5).toString(), "%PDF-");
      assert(pdf.subarray(-16).includes("%%EOF"));
      if (screenshots) {
        require("node:fs").writeFileSync(path.join(root, "target", "ui-check", "reader-" + width + ".pdf"), pdf);
      }
      // Inspect only the isolated print document. Never open a system print dialog.
      await page.evaluate(() => {
        const create = document.createElement.bind(document);
        document.createElement = (tag, ...args) => {
          const el = create(tag, ...args);
          if (tag === "iframe") {
            document.createElement = create;
            el.addEventListener("load", () => {
              el.contentWindow.print = () => {
                window.previewText = el.contentDocument.body.innerText;
                el.contentWindow.dispatchEvent(new Event("afterprint"));
              };
            }, {once:true});
          }
          return el;
        };
      });
      await reader.getByRole("button", {name:/^Save/}).click();
      await reader.getByRole("menuitem", {name:/Print full meeting/}).click();
      await page.waitForFunction(() => window.previewText?.includes("Transcript"));
      const printed = await page.evaluate(() => window.previewText);
      for (const words of savedNotes) assert(printed.includes(words));
      assert(!printed.includes("Open Web") && !printed.includes("Copy full meeting"));
    }
    await button("Close viewer").click();
    await reader.waitFor({state:"hidden"});
    assert.deepEqual(errors, []);
    console.log("Meeting finalization passed at",width,height,scale,deviceScaleFactor);
    await page.close();
    return;
  }

  if (process.argv.includes("--meeting-recovery") && !quickOnly) {
    await tab("Meeting Mode");
    await page.evaluate(() => {
      const meetings = ["Design review", "EngineeringSyncWithTheAccessibilityAndInfrastructureTeams"].map((title, i) => ({
        id: "interrupted_" + i, title, startedAt: "2026-12-20T16:30:00Z",
        audioBytes: i ? 460800000 : 12311112, spoolPath: "",
      }));
      window.sendEvent("meeting:recoverable", { count: meetings.length, meetings });
    });
    const dialog = page.getByRole("dialog", {name:"Some meetings did not finish"});
    await dialog.waitFor();
    assert.equal(await dialog.getByRole("button", {name:"Finalize", exact:true}).count(), 2);
    assert.equal(await dialog.getByRole("button", {name:"Discard", exact:true}).count(), 2);
    await check("meeting-recovery", ".ow-modal");
    await dialog.getByRole("button", {name:"Discard", exact:true}).last().click();
    const confirm = page.getByRole("dialog", {name:"Discard interrupted meeting?"});
    await confirm.getByText(/EngineeringSync/).waitFor();
    const keep = confirm.getByRole("button", {name:"Keep meeting"});
    assert.ok(await keep.evaluate((el) => el === document.activeElement), "Keep must have default focus");
    await check("meeting-discard-confirm", ".ow-modal");
    await keep.click();
    assert.equal(await dialog.getByRole("button", {name:"Discard", exact:true}).count(), 2);
    await dialog.getByRole("button", {name:"Close", exact:true}).click();
    await dialog.waitFor({state:"hidden"});
    await button("Recover (2)").click();
    await dialog.getByRole("button", {name:"Close", exact:true}).click();
    await dialog.waitFor({state:"hidden"});
    console.log("Meeting recovery passed at", width, height, scale, deviceScaleFactor);
    await page.close();
    return;
  }

  if (process.argv.includes("--meeting-agent") && !quickOnly) {
    await page.evaluate(() => window.sendEvent("openwhisper://navigate",
      { destination: "settings", category: "meeting_voice" }));
    await page.getByLabel("Speaker identification", {exact:true}).selectOption("local");
    const installModel = page.getByRole("button", { name: /Install locally/ });
    await installModel.click();
    await check("speaker-confirm", ".ow-sd-scroll");
    await page.locator(".ow-tile", {hasText: "Local speaker model"}).getByRole("button", {name:"Cancel"}).click();
    await installModel.click();
    await button("Allow once and install").click();
    await page.getByText("Ready on this computer", {exact:true}).waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".ow-sd-window").waitFor({state:"hidden"});
    const openNotes = async () => {
      await page.evaluate(() => window.sendEvent("openwhisper://navigate",
        { destination: "settings", category: "meeting_intelligence" }));
      await page.getByText("Who takes the notes", {exact:true}).waitFor();
    };
    await openNotes();
    await page.getByText("A coding agent", {exact:true}).click();
    const field = (name) => page.locator("label.ow-field")
      .filter({ has: page.getByText(name, { exact: true }) }).locator("select, input");
    const backup = field("Backup agent");
    await backup.selectOption("codex");
    assert.equal(await backup.locator('option[value="claude_code"]').count(), 0);
    await field("Backup model").fill("test-mini");
    await field("During the meeting").selectOption("medium");
    await field("Final report").selectOption("max");
    await field("During the meeting").scrollIntoViewIfNeeded();
    await check("meeting-taker");
    await page.keyboard.press("Escape");
    await backup.waitFor({state:"hidden"});
    await openNotes();
    await field("Final report").waitFor();
    assert.equal(await backup.inputValue(), "codex");
    assert.equal(await field("Backup model").inputValue(), "test-mini");
    assert.equal(await field("During the meeting").inputValue(), "medium");
    assert.equal(await field("Final report").inputValue(), "max");
    await field("Agent").selectOption("codex");
    await page.waitForFunction(() => !document.querySelector('#meeting-backup-models'));
    assert.equal(await backup.inputValue(), "");
    await page.keyboard.press("Escape");
    await backup.waitFor({state:"hidden"});
    await page.evaluate(() => window.sendEvent("consent:request", {
      requestId:"backup", kind:"meeting_backup", title:"Switch to Codex?", destination:"Codex",
      detail:"Recording will continue.", allowLabel:"Switch", denyLabel:"Decline",
    }));
    const switchPrompt = page.getByText("Switch to Codex?", {exact:true});
    await switchPrompt.waitFor();
    await page.evaluate(() => window.sendEvent("consent:closed", {requestId:"backup"}));
    await switchPrompt.waitFor({state:"hidden"});
    await tab("Meeting Mode");
    await exerciseMeetingAgent();
    await button("MCP permissions").click();
    await exerciseMcpSetup();
    console.log("Meeting agent and MCP setup passed at", width, height, scale, deviceScaleFactor);
    await page.close();
    return;
  }

  const commandHint = page.getByText(/Set a Command Mode shortcut|Select text, then say how to change it/i);
  assert.equal(await commandHint.count(), 0);
  if (quickOnly) {
    if (width === 1335) await check("record-local");
    await page.evaluate((scale) => {
      const key = "openwhisper.ui.mock.settings.v1";
      const settings = JSON.parse(localStorage.getItem(key) ?? "{}");
      localStorage.setItem(key, JSON.stringify({ ...settings, selectedBackend: "remote",
        remotePairedHost: "Studio computer", remoteConnected: true, streamingEnabled: true,
        remoteHostAddress: "studio.ts.net:47821", fontScale: Math.round(100 * scale),
        recordMode: "hold", recordToggleHotkey: "kp *", cancelHotkey: "kp -", commandModeHotkey: "ctrl+alt+c", globalHotkeysEnabled: true }));
    }, scale);
    await page.reload();
    await page.getByText("Remote host", { exact: true }).waitFor();
    await page.getByText("Drop on a profile to use it", { exact: true }).waitFor();
    await page.getByText("3 ms latency", { exact: true }).waitFor();
    await setScale();
    assert.equal(await commandHint.count(), 0);
    await check("record-remote");
    const sizes = await page.evaluate(() => {
      const rect = (name) => document.querySelector(name).getBoundingClientRect();
      return { title: rect(".ow-titlebar").height, column: rect(".ow-qr-column").width,
        bottom: rect("#dropZone").bottom, top: rect("#dropZone").top };
    });
    console.log(width, height, scale, sizes);
    assert.equal(sizes.title, 32);
    assert.equal(sizes.column, Math.round(320 * scale));
    assert(sizes.bottom <= height, "Upload control should fit without scrolling");
    // PyQt Quick Record at 1280 × 672 with the same paired model.
    if (width === 1280 && scale === 1) {
      if (process.argv.includes("--compare-python")) await comparePython(browser, page);
      assert(Math.abs(sizes.top - 565) <= 5 && Math.abs(sizes.bottom - 645) <= 5,
        "Keep the Python upload position and bottom margin at 150% Windows scaling");
    }
    // Host reconnects and model changes arrive without a settings change.
    const setHost = (details) => page.evaluate(data => window.sendRemoteStatus({
      connected: true, viaTailscale: true, linkLatencyMs: 3, ...data,
    }), details);
    const hardware = page.locator(".ow-qr-link__compute");
    const host = {linkEngine: "Whisper large-v3", linkGpuName: "NVIDIA GeForce RTX 4090 Laptop GPU", linkGpuMemoryMib: 16384};
    await setHost({...host, linkDevice: "cuda", linkComputeType: "float16"});
    await page.getByText(host.linkEngine, {exact: true}).first().waitFor();
    await hardware.getByText("CUDA · FP16").waitFor();
    assert.equal(await hardware.getByText("16 GB").count(), 1);
    assert.equal(await hardware.getByText(host.linkGpuName).count(), 1);
    await check("record-remote-cuda");
    const upload = await page.locator("#dropZone").boundingBox();
    assert(upload.y + upload.height <= height, "CUDA details should leave the entire upload target visible");
    await setHost({...host, linkDevice: "cpu", linkComputeType: "float32"});
    await hardware.getByText("CPU · FP32").waitFor();
    assert.equal(await hardware.count(), 1);
    await setHost({linkEngine: "", linkDevice: "", linkComputeType: ""});
    await hardware.first().waitFor({state:"detached"});
    assert.equal(await page.getByText(host.linkEngine, {exact: true}).count(), 0);
    // Quick Record receives the same measured result via the hotkey event
    // as the button gets from stop_dictation, even for subsecond clips.
    const wire = page.locator(".ow-qr-link .ow-remote-wire");
    await page.evaluate(() => {
      window.sendEvent("dictation:state", {state: "transcribing"});
      window.sendEvent("remote:activity", {busy:true, waitingForRoom:true, replies:0});
    });
    await page.getByRole("heading", {name:"Waiting for the host…"}).waitFor();
    await wire.locator(".ow-remote-wire__send").first().waitFor({state:"attached"});
    assert.equal(await wire.evaluate(n => n.getAnimations({subtree:true}).length), 0);
    await page.getByRole("button",{name:"Cancel",exact:true}).waitFor();
    assert.equal(await page.getByText("Your words appear here as you speak.").count(), 0);
    await check("remote-busy");
    await page.evaluate(() => window.sendEvent("remote:activity", {busy:true, waitingForRoom:false, replies:0}));
    await page.getByRole("heading", {name:"Transcribing..."}).waitFor();
    assert(await page.getByRole("button", {name:"Cancel", exact:true}).isVisible());
    if (width === 1280) {
      await page.emulateMedia({reducedMotion:"no-preference"});
      await page.waitForFunction(() => document.querySelector(".ow-remote-wire__send")?.getAnimations().length);
      await page.evaluate(() => window.sendEvent("remote:activity", {busy:false, waitingForRoom:false, replies:1}));
      await page.waitForFunction(() => document.querySelector(".ow-remote-wire__reply")?.getAnimations().length);
      await page.evaluate(() => window.sendRemoteStatus({
        connected:true, linkLatencyMs:5, linkBeat:1, linkActivity:{busy:false, waitingForRoom:false, replies:1},
      }));
      await page.waitForFunction(() => document.querySelector(".ow-remote-wire__beat")?.getAnimations().length);
      await page.waitForFunction(() => document.querySelector(".ow-remote-wire").getAnimations({subtree:true}).length === 0);
      await page.emulateMedia({reducedMotion:"reduce"});
    }
    await page.evaluate(() => {
      window.sendEvent("remote:activity", {busy:false, waitingForRoom:false, replies:1});
      window.sendEvent("openwhisper://history-added", {
        source:"dictation",id:"measured",text:"We meet on Tuesday.",rawText:"we meet on tuesday",
        durationMs:3700,wordCount:4,modelId:"parakeet-unified-en",
        dictationStats:{transcriptionMs:128,remoteHost:"Studio computer",requests:1,
          hostMs:97,networkMs:31,cleanupMs:719,fileSizeBytes:118444},
      });
      window.sendEvent("dictation:state", {state:"idle"});
    });
    const meta = page.locator(".ow-qr-result-meta");
    await meta.waitFor();
    assert.equal(await meta.innerText(),"4 words · cleaned up · 3.7s recorded · transcribed in 128 ms · on Studio computer · 31 ms network");
    assert.match(await meta.getAttribute("title"), /AI cleanup took 719 ms\nRecording size 115.7 KB/);
    await button("Show stats").click();
    await page.locator("#statsWidget").getByText("128 ms", {exact:true}).waitFor();
    await check("remote-result");
    await page.getByRole("region",{name:"Transcription output"}).getByRole("button",{name:"Done"}).click();
    // A preview that survived an empty final pass must remain available after
    // the idle event. It can only reach the clipboard on an explicit click.
    const unsaved = page.getByRole("region", { name: "Unsaved live preview" });
    const words = "The library will remain open during the work, with the temporary entrance on Oak Street.";
    await page.evaluate((text) => {
      window.copies = [];
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: {
        async writeText(value) { window.copies.push(value); }
      }});
      window.sendEvent("dictation:state", {state: "recording"});
      window.sendPreview("An earlier guess");
      window.sendEvent("dictation:state", {state: "transcribing"});
      window.sendEvent("dictation:unsaved-preview", {text});
      window.sendEvent("dictation:state", {state: "idle"});
    }, words);
    await unsaved.getByText(words, {exact: true}).waitFor();
    await check("unsaved-preview");
    assert.deepEqual(await page.evaluate(() => window.copies), []);
    assert(!await page.evaluate((text) => JSON.stringify(localStorage).includes(text), words));
    await button("Copy preview").click();
    assert.deepEqual(await page.evaluate(() => window.copies), [words]);
    await unsaved.getByRole("button", {name: "Done"}).click();
    await unsaved.waitFor({state: "hidden"});
    await page.evaluate((text) => window.sendEvent("dictation:unsaved-preview", {text}), words.repeat(50));
    await unsaved.waitFor();
    assert(await unsaved.locator(".ow-qr-live-text").evaluate((el) => el.scrollHeight > el.clientHeight));
    await page.evaluate(() => {
      window.sendEvent("dictation:state", {state: "recording"});
      window.sendEvent("dictation:state", {state: "idle"});
    });
    await unsaved.waitFor({state: "hidden"});
    if (width === 1280 || width === 1098) {
      await page.evaluate(() => window.sendEvent("dictation:state", {state:"recording"}));
      const format = page.locator(".ow-qr-column > .ow-qr-format");
      await format.filter({hasText:/Release.*Num \*.*to stop/}).waitFor();
      await page.evaluate(() => window.sendEvent("dictation:hands-free", {handsFree:true}));
      const latched = page.getByText("Hands-free · press Num * to stop", {exact:true});
      await latched.waitFor();
      assert(!(await format.innerText()).includes("Release"));
      if (screenshots) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
      await check("latched-record");
      await page.evaluate(() => window.sendEvent("window:control", {action:"set_compact_mode"}));
      await page.setViewportSize({width:420, height:250});
      const compact = page.locator(".ow-compact-view");
      await compact.waitFor();
      if (width === 1098) await page.addStyleTag({content:":root { --ow-font-scale: 1.3 !important; }"});
      await latched.waitFor();
      assert.deepEqual(await compact.locator("kbd").allTextContents(), ["Num *", "Num *", "Num -"]);
      await check("latched-compact");
      assert(await compact.locator("button").evaluateAll(buttons =>
        buttons.every(b => b.scrollWidth <= b.clientWidth && b.scrollHeight <= b.clientHeight)));
      await page.evaluate(() => window.sendEvent("dictation:state", {state:"idle"}));
      await latched.waitFor({state:"hidden"});
    }
    if (width === 1335) {
      await button("+ New profile").click();
      const name = page.locator(".ow-sd-scroll").getByRole("textbox", {name:"Name", exact:true});
      await name.waitFor();
      assert.equal(await name.inputValue(), "", "New profile starts with an empty draft");
    }
    await page.close();
    return;
  }
  await check("record");
  const language = page.getByLabel("Dictation language", { exact: true });
  assert.equal(await language.inputValue(), "en");
  assert(await language.isDisabled());
  await page.getByRole("radio", { name: /Standard cleanup/ }).click();
  await page.getByText("AI cleanup level").waitFor();
  await page.getByRole("radio", { name: /Plain dictation/ }).click();
  await page.getByText("AI cleanup level").waitFor({ state: "hidden" });
  await page.getByText("· AI cleanup off").waitFor();
  await button("Change the speech engine").click();
  await check("engine");
  await page.locator("#engineCard").getByRole("button", { name: "Done" }).click();
  await button(/Start Recording/i).click();
  await button("Cancel").click();
  const livePreview = page.getByRole("switch", { name: "Live preview", exact: true });
  await livePreview.click();
  await button(/Start Recording/i).click();
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state: "hidden"});
  assert.deepEqual(await page.locator(".ow-qr-record-subrow kbd").allTextContents(), ["Num *", "Num -"]);
  await check("recording");
  const transcript = page.getByRole("region", { name: "Live transcript" });
  await page.getByText("Your words appear here as you speak.").waitFor();
  const notes = Array.from({length: 24}, (_, i) =>
    "Section " + (i + 1) + ". The microphone stays on while I review the earlier notes. " +
    "The new words should stay in view at the end of the recording.").join("\n\n");
  await page.evaluate((text) => window.sendPreview(text), notes);
  await page.waitForFunction(() => {
    const el = document.querySelector(".ow-qr-live-text");
    return el.scrollTop > 0 && el.scrollHeight - el.clientHeight - el.scrollTop < 3;
  });
  await check("live-preview");
  assert.equal(await page.locator(".ow-tab-scroll[data-view=recording]").evaluate((el) => el.scrollTop), 0);
  const stopButton = await button(/^Stop/).boundingBox();
  assert(stopButton && stopButton.y >= 0 && stopButton.y + stopButton.height <= height);
  await transcript.evaluate((el) => new Promise((resolve) => {
    el.addEventListener("scroll", () => requestAnimationFrame(() => resolve()), { once: true });
    el.scrollTop = 0;
  }));
  await page.evaluate((text) => window.sendPreview(text + " New sentence."), notes);
  await page.getByText(/New sentence\.$/).waitFor();
  assert.equal(await transcript.evaluate((el) => el.scrollTop), 0);
  await button(/^Stop/).click();
  await page.locator('[aria-label="Transcription output"]').waitFor();
  await livePreview.click();
  await check("result");
  await button("Done").click();
  await page.locator("input[type=file]").first().setInputFiles({
    name: "test.wav", mimeType: "audio/wav", buffer: Buffer.from("browser preview"),
  });
  await check("upload");
  await button("Transcribe").click();
  await page.locator("#uploadFileCard").getByRole("button", { name: "Done" }).click();

  const card = page.locator("#uploadFileCard");
  const samples = ["a.wav", "b.wav"].map((name) => ({
    name, mimeType: "audio/wav", buffer: Buffer.from("browser preview"),
  }));
  await page.locator('[data-upload-profile="email"]').evaluate((tile) => {
    const dataTransfer = new DataTransfer();
    for (const name of ["a.wav", "b.wav"]) {
      dataTransfer.items.add(new File(["test"], name, { type: "audio/wav" }));
    }
    tile.dispatchEvent(new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true }));
  });
  assert.equal(await page.getByLabel("File cleanup").inputValue(), "email");
  const relation = page.getByLabel("How these files relate");
  await relation.selectOption("custom");
  await page.getByLabel("Instructions for AI cleanup").fill("This is a single interview.");
  await page.getByLabel("Combine into one transcript").check();
  await button("Move file down").first().click();
  await check("upload-batch");
  await button("Transcribe").click();
  await card.getByRole("button", { name: "Stop" }).click();
  await card.getByText("Stopped", { exact: true }).first().waitFor();
  await button("Transcribe").click();
  const done = card.getByRole("button", { name: "Done" });
  await done.waitFor();
  const result = page.locator(".ow-qr-transcript-body");
  assert.equal(await result.textContent(), "Preview transcript for b.wav\n\nPreview transcript for a.wav");
  assert.equal(await card.getByRole("button", { name: /Copy .* transcript/ }).count(), 0);
  await check("upload-combined");
  await done.click();
  assert.equal(await page.getByRole("radio", { name: /Plain dictation/ }).getAttribute("aria-checked"), "true");
  await page.locator("input[type=file]").first().setInputFiles(samples);
  await relation.selectOption("separate");
  await button("Transcribe").click();
  await done.waitFor();
  assert.deepEqual(await result.locator("h3").allTextContents(), ["a.wav", "b.wav"]);
  assert.deepEqual(await result.locator("section").allTextContents(), [
    "a.wavPreview transcript for a.wav", "b.wavPreview transcript for b.wav",
  ]);
  assert.equal(await card.getByRole("button", { name: /Copy .* transcript/ }).count(), 2);
  await check("upload-separate");
  await done.click();

  await tab("Walkthrough");
  await check("walkthrough");
  await page.locator(".ow-recent-row").filter({ hasText: "Reconnect a microphone" }).click();
  const draft = page.getByRole("region", { name: "Interrupted walkthrough" });
  await draft.waitFor();
  assert.equal(await page.getByLabel("Export walkthrough").count(), 0);
  await check("draft");
  await button("Recover draft").click();
  await draft.getByRole("alert").waitFor();
  await button(/Choose WAV/).click();
  await draft.getByText(/Continue recording/).waitFor();
  await button("Resume recording").click();
  await button("Finish Walkthrough").waitFor();
  const liveAction = name => page.locator(".ow-studio-split").getByRole("button", { name, exact: true });
  await liveAction("Cancel").last().click();
  await liveAction("Keep").first().click();
  await button("Finish Walkthrough").waitFor();
  assert.equal(await liveAction("Discard").count(), 0);
  await liveAction("Cancel").first().click();
  await liveAction("Discard").last().waitFor();
  await check("walkthrough-cancel");
  await liveAction("Discard").last().click();
  await draft.waitFor();
  await draft.getByText(/Continue recording/).waitFor();
  await page.getByTitle("Open Walkthrough Library").click();
  const library = page.getByRole("dialog", { name: "Walkthrough Library" });
  await library.getByText(/Continue recording/).waitFor();
  await check("draft-library", ".ow-wt-lib-dialog");
  await library.getByRole("button", { name: "Recover draft" }).click();
  const keep = library.getByLabel("Keep walkthroughs");
  await library.getByLabel("Export walkthrough").waitFor();
  assert(await library.getByRole("button", { name: "Open PDF" }).isVisible());
  await library.getByLabel("After the last screenshot").fill("My library edit.");
  await check("library-edit", ".ow-wt-lib-dialog");
  // Only the screenshot click sees this bridge. Never write to the system clipboard.
  async function checkScreenshotCopy(scope, version) {
    const copy = scope.getByRole("button", { name: "Copy screenshot", exact: true }).first();
    await copy.waitFor();
    assert(await copy.isEnabled());
    const sent = await copy.evaluate((button) => {
      const calls = [];
      window.__TAURI_INTERNALS__ = { invoke: async (command, args) => { calls.push({ command, args }); } };
      try { button.click(); } finally { delete window.__TAURI_INTERNALS__; }
      return calls;
    });
    assert.equal(sent.length, 1);
    assert.equal(sent[0].command, "copy_walkthrough_screenshot");
    assert.equal(sent[0].args.version, version);
    assert(sent[0].args.shotId);
    assert.equal(await page.getByRole("dialog", {name: /Annotate Step/}).count(), 0);
    assert(await scope.getByRole("button", { name: "Save changes", exact: true }).isEnabled());
    return sent[0].args.shotId;
  }
  assert(await library.getByRole("button", { name: /^Save and copy / }).first().isVisible());
  const tailVisible = await library.getByLabel("After the last screenshot").evaluate((field) => {
    const rect = field.getBoundingClientRect();
    const board = field.closest(".ow-wt-board").getBoundingClientRect();
    const bar = document.querySelector(".ow-wt-lib-stage .ow-wt-save-bar").getBoundingClientRect();
    return rect.top >= board.top - 1 && rect.bottom <= Math.min(bar.top, board.bottom) + 1;
  });
  assert(tailVisible, "The save bar obscured the active field");
  await checkScreenshotCopy(library, 1);
  assert.equal(await library.getByLabel("After the last screenshot").inputValue(), "My library edit.");
  await keep.selectOption("30");
  const confirmKeep = page.getByRole("dialog", { name: "Keep walkthroughs" });
  await confirmKeep.getByText(/Unsaved changes/).waitFor();
  await confirmKeep.getByRole("button", { name: "Cancel" }).click();
  assert.equal(await keep.inputValue(), "0");
  assert.equal(await library.getByLabel("After the last screenshot").inputValue(), "My library edit.");
  await library.getByRole("button", { name: "Save changes" }).click();
  await library.getByRole("button", { name: "Save changes" }).waitFor({state:"hidden"});
  await keep.selectOption("30");
  await confirmKeep.getByRole("button", { name: "Delete expired walkthroughs" }).click();
  await library.getByLabel("After the last screenshot").waitFor();
  assert.equal(await keep.inputValue(), "30");
  await library.getByRole("button", { name: "Close", exact: true }).click();
  await page.getByTitle("Open Walkthrough Library").click();
  await library.getByLabel("After the last screenshot").waitFor();
  assert.equal(await keep.inputValue(), "30");
  assert.equal(await library.getByLabel("After the last screenshot").inputValue(), "My library edit.");
  await keep.selectOption("0");
  await library.getByRole("button", { name: "Close", exact: true }).click();
  await button("Close walkthrough storyboard").click();
  await page.getByLabel("Written by", { exact: true }).selectOption("codex");
  const style = page.getByLabel("Write-up style", { exact: true });
  const selectedStyle = () => style.locator("option:checked").textContent();
  await style.selectOption({ label: "Bug report" });
  await page.getByLabel("Copy on finish").selectOption("both");
  await page.locator(".ow-delay-btn").click();
  await button("1s").click();
  const options = ["Auto Mode", "Minimize to tray", "Follow my notes"];
  for (const name of options) await page.getByRole("switch", { name }).click();
  await button(/Edit the prompt/).click();
  assert.match(await page.getByRole("dialog").locator("textarea").inputValue(), /problem/);
  await page.getByRole("dialog").locator("textarea").fill("Keep the headings.");
  await button("Save").click();
  await tab("Quick Record");
  await tab("Walkthrough");
  await page.locator(".ow-delay-btn").filter({ hasText: "1s" }).waitFor();
  assert.equal(await page.getByLabel("Written by", { exact: true }).inputValue(), "codex");
  assert.equal(await page.getByLabel("Copy on finish").inputValue(), "both");
  assert.equal(await selectedStyle(), "Your own");
  for (const name of options) {
    assert.equal(await page.getByRole("switch", { name }).getAttribute("aria-checked"), "true");
  }
  await button(/Edit the prompt/).click();
  assert.equal(await page.getByRole("dialog").locator("textarea").inputValue(), "Keep the headings.");
  await button(/Save as style/).click();
  await page.getByRole("dialog").locator("textarea").fill("Do not keep these changes.");
  await button("Cancel").click();
  assert.equal(await page.getByRole("dialog").locator("textarea").inputValue(), "Keep the headings.");
  await button(/Save as style/).click();
  await page.getByLabel("Style name", { exact: true }).fill("Release checklist");
  await check("save-style");
  await button("Save style").click();
  assert.equal(await selectedStyle(), "Release checklist");
  await button(/Edit the prompt/).click();
  await button(/Delete style/).click();
  await button("Delete style").click();
  await button("Save").click();
  assert.equal(await selectedStyle(), "Your own");
  await style.selectOption({label: "New style..."});
  await page.getByLabel("Style name", { exact: true }).fill("Your own");
  await page.getByRole("dialog").locator("textarea").fill("Use short numbered steps.");
  await button("Save style").click();
  assert.equal(await selectedStyle(), "Your own (saved)");
  await style.selectOption({label: "Your own"});
  await button(/Edit the prompt/).click();
  assert.equal(await page.getByRole("dialog").locator("textarea").inputValue(), "Keep the headings.");
  await button("Save").click();
  await button("Start Walkthrough").click();
  const note = button("Hold for note");
  await note.focus();
  await page.keyboard.down("Space");
  assert.equal(await note.getAttribute("aria-pressed"), "true");
  await page.keyboard.up("Space");
  assert.equal(await note.getAttribute("aria-pressed"), "false");
  await note.hover();
  await page.mouse.down();
  await page.mouse.move(2, 2);
  await page.mouse.up();
  assert.equal(await note.getAttribute("aria-pressed"), "false");
  await button("Pause").click();
  assert(await note.isDisabled());
  await button("Resume").waitFor();
  assert(await button("Draw").isDisabled());
  assert(await button("Choose what to capture").isDisabled());
  await button("Resume").click();
  assert(await button("Draw").isEnabled());
  await button("Choose what to capture").click();
  await page.getByRole("menuitemradio", {name:/Whole screen/}).click();
  await page.locator(".ow-wt-live-thumb").nth(1).waitFor();
  await check("capture");
  const thumbnails = page.locator(".ow-wt-live-thumb");
  const latest = await thumbnails.last().textContent();
  await thumbnails.last().hover();
  await button("Move screenshot 2 up").click();
  await thumbnails.first().filter({ hasText: latest.split("·")[1].trim() }).waitFor();
  await button("Undo").click();
  await thumbnails.nth(1).waitFor({ state: "detached" });
  assert.notEqual((await thumbnails.first().textContent()).split("·")[1], latest.split("·")[1]);
  assert(await button("Draw").isEnabled());
  await button("Choose what to capture").click();
  await page.getByRole("menuitemradio", {name:/Whole screen/}).click();
  await thumbnails.nth(1).waitFor();
  await button("Finish Walkthrough").click();
  await page.locator(".ow-wt-shot-editor").first().waitFor();
  await check("storyboard");
  await page.getByLabel("After the last screenshot").fill("Check the preview.");
  assert(await button("Save and copy PDF + Markdown").isEnabled());
  assert(await page.getByLabel("Export walkthrough").isDisabled());
  await check("storyboard-dirty");
  await checkScreenshotCopy(page, 1);
  await page.evaluate(() => {
    window.walkthroughCopies = [];
    Object.defineProperty(navigator, "clipboard", {configurable: true, value: {
      async writeText(text) { window.walkthroughCopies.push(text); },
    }});
  });
  await page.getByLabel("Save and copy another format").selectOption("markdown");
  await button("Save changes").waitFor({ state: "hidden" });
  const [spoken] = await page.evaluate(() => window.walkthroughCopies.splice(0));
  assert.match(spoken, /Check the preview\.$/);
  await page.getByLabel("After the last screenshot").fill("Updated preview.");
  await button("Save and redo write-up").click();
  const firstSection = page.getByLabel("Section 1 transcript");
  await firstSection.waitFor();
  const writeup = page.getByLabel("Write-up Markdown");
  await check("writeup");
  const [openPdf, libraryButton, more] = await Promise.all(
    ["Open PDF", "Open library", "More walkthrough actions"].map(name => button(name).boundingBox()));
  const centerY = box => box.y + box.height / 2;
  assert(Math.abs(centerY(libraryButton) - centerY(more)) <= 1, "Walkthrough menu wrapped away from Open library");
  if (width === 1216 && scale === 1) {
    assert(Math.abs(centerY(more) - centerY(openPdf)) <= 1, "Walkthrough actions need a second row");
  }
  const targets = page.getByRole("dialog", { name: "Send walkthrough to" });
  const openSend = async () => {
    const topSend = page.locator(".ow-wt-review .ow-send-trigger");
    if (await topSend.isVisible()) await topSend.click();
    else {
      await button("More walkthrough actions").click();
      await page.locator(".ow-wt-review .ow-dropdown-panel").getByRole("button", {name:"Send to"}).click();
    }
    await targets.getByRole("button", { name: /Print settings/ }).waitFor();
  };
  await openSend();
  await check("walkthrough-send", ".ow-wt-send");
  await targets.getByRole("button", {name:"New thread in"}).click();
  await targets.getByRole("button", {name:"Desktop app"}).waitFor();
  await targets.getByRole("button", {name:"New T3 Code thread"}).click();
  await targets.getByRole("button", {name:"Codex"}).click();
  await targets.getByRole("button", {name:"Documentation"}).waitFor();
  await targets.getByRole("button", {name:/Choose a folder/}).waitFor();
  await page.keyboard.press("Escape");
  await targets.waitFor({state:"hidden"});
  assert(await firstSection.isVisible());
  await firstSection.fill("# Pending edits");
  const imageId = await checkScreenshotCopy(page, 2);
  await button("Open full screenshot for section 1").click();
  const imageDialog = page.getByRole("dialog", { name: imageId + ".png" });
  await imageDialog.locator(".ow-wt-full-image").waitFor();
  await page.keyboard.press("Escape");
  await imageDialog.waitFor({ state: "hidden" });
  await firstSection.press("Alt+ArrowDown");
  const secondSection = page.getByLabel("Section 2 transcript");
  assert.equal(await secondSection.inputValue(), "# Pending edits");
  await page.waitForFunction(() => document.activeElement?.getAttribute("aria-label") === "Section 2 transcript");
  assert.notEqual(await checkScreenshotCopy(page, 2), imageId);
  if (width === 1216 && scale === 1) {
    const board = page.locator(".ow-writeup-board");
    const grip = board.locator(".ow-wt-drag").nth(1);
    await grip.hover();
    const rect = await board.boundingBox();
    await page.mouse.down();
    try {
      await page.mouse.move(rect.x + 16, rect.y + 5, { steps: 6 });
      await board.locator(".ow-wt-shot-row:first-child[data-insert=before]").waitFor();
    } finally {
      await page.mouse.up();
    }
  } else {
    await secondSection.press("Alt+ArrowUp");
  }
  assert.equal(await firstSection.inputValue(), "# Pending edits");
  assert.equal(await checkScreenshotCopy(page, 2), imageId);
  await button("Edit Markdown").click();
  const pendingMarkdown = await writeup.inputValue();
  assert(pendingMarkdown.startsWith(`# Pending edits\n\n![Step 1](${imageId}.png)`));
  await button("Show storyboard").click();
  assert.equal(await firstSection.inputValue(), "# Pending edits");
  await button("Edit Markdown").click();
  assert.equal(await writeup.inputValue(), pendingMarkdown);
  await writeup.fill("");
  await button("Save and copy Markdown").click();
  await page.getByText(/Enter some words for this write-up/).first().waitFor();
  assert.equal(await writeup.inputValue(), "");
  assert(await button("Save changes").isEnabled());
  assert.deepEqual(await page.evaluate(() => window.walkthroughCopies), []);
  await writeup.fill("# Print settings");
  await button("Save and copy Markdown").click();
  await button("Save changes").waitFor({ state: "hidden" });
  assert.deepEqual(await page.evaluate(() => window.walkthroughCopies), ["# Print settings"]);
  await writeup.fill("# Print settings, revised");
  await button("Save and regenerate").click();
  await page.getByText("Version 2 of 2", { exact: true }).waitFor();
  const latestWriteup = await writeup.inputValue();
  assert.notEqual(latestWriteup, "# Print settings, revised");
  await button("Previous write-up version").click();
  assert.equal(await writeup.inputValue(), "# Print settings, revised");
  await writeup.fill("# Earlier version");
  await page.getByLabel("Save and copy another format").selectOption("markdown");
  await button("Save changes").waitFor({ state: "hidden" });
  assert.deepEqual(await page.evaluate(() => window.walkthroughCopies), ["# Print settings", "# Earlier version"]);
  await button("Next write-up version").click();
  assert.equal(await writeup.inputValue(), latestWriteup);
  await button("Previous write-up version").click();
  assert.equal(await writeup.inputValue(), "# Earlier version");
  await writeup.fill("# Keyboard edit");
  await writeup.press("Control+s");
  await button("Save changes").waitFor({ state: "hidden" });
  assert.equal(await writeup.inputValue(), "# Keyboard edit");
  await openSend();
  const sent = await targets.getByRole("button", {name:/Print settings/}).evaluate(button => {
    const calls = [];
    window.__TAURI_INTERNALS__ = {invoke:async(command,args) => { calls.push({command,args}); return "Sent to the preview thread."; }};
    try { button.click(); } finally { delete window.__TAURI_INTERNALS__; }
    return calls;
  });
  const handoff = sent.find(c => c.command === "send_walkthrough_to_agent");
  assert.equal(handoff.args.version, 2);
  assert.deepEqual(handoff.args.destination, {target:"t3", folder:"C:\\Projects\\Desktop app", threadId:"t1", threadTitle:"Print settings"});
  assert.equal(sent.filter(c => c.command === "send_walkthrough_to_agent").length, 1);
  await targets.waitFor({state:"hidden"});

  await button("More walkthrough actions").click();
  assert(await button("Open Word document").isEnabled());
  assert(await button("Show in folder").isEnabled());
  await button(/Redo with a new prompt/).click();
  const prompt = page.getByRole("dialog", { name: "Redo write-up" });
  await prompt.locator("textarea").fill("Group changes by screen.");
  await prompt.getByRole("textbox", { name: /Name it to keep/ }).fill("Screen report");
  await check("redo-prompt");
  await prompt.getByRole("button", { name: "Redo write-up" }).click();
  await prompt.waitFor({state:"hidden"});
  await page.getByText("Version 3 of 3", { exact: true }).waitFor();
  await style.locator("option").filter({ hasText: "Screen report" }).waitFor({state:"attached"});
  assert.equal(await selectedStyle(), "Your own");
  await tab("Meeting Mode");
  await check("meeting");
  await page.keyboard.press("Control+h");
  await button("Past Meetings actions").click();
  await page.getByRole("menuitem", {name:/Export past meetings/i}).click();
  const archive = page.getByRole("dialog", {name:"Export past meetings"});
  await archive.getByText("Desktop Shell & Theme Parity Review").waitFor();
  assert.equal(await archive.getByRole("checkbox").count(), 1);
  await archive.getByRole("button", {name:"Clear selection"}).click();
  assert.equal(await archive.getByRole("button", {name:"Export 0 to ZIP"}).isDisabled(), true);
  await archive.getByRole("button", {name:"Select all"}).click();
  await archive.getByRole("combobox").selectOption("json");
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
  await check("meeting-archive");
  await archive.getByRole("button", {name:"Export 1 to ZIP"}).click();
  await page.getByRole("dialog", {name:"Meetings exported"}).getByRole("button", {name:"Done"}).click();
  await page.keyboard.press("Control+h");
  await page.locator(".ow-recent-row", {hasText: "On Studio PC"}).click();
  await button("Play recording").waitFor();
  assert.equal(await button("Rename meeting").count(), 0);
  assert.equal(await button("Re-run speakers").count(), 0);
  assert.equal(await button("Open folder").count(), 0);
  await button("Play recording").click();
  await button("Stop").click();
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state: "hidden"});
  await check("paired-meeting");
  await button("Close meeting wrap-up").click();
  await page.locator(".ow-recent-row", {hasText: "From Travel-Laptop"}).click();
  await page.locator(".ow-record-origin", {hasText:"From Travel-Laptop"}).waitFor();
  assert.equal(await button("Rename meeting").count(), 0);
  assert.equal(await button("Re-run speakers").count(), 0);
  assert.equal(await page.locator(".ow-mtg-speaker-btn").count(), 0);
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state: "hidden"});
  await button("Play recording").click();
  const playback = page.getByRole("slider", {name:"Meeting playback position"});
  await playback.fill("12000");
  await playback.press("ArrowRight");
  await page.waitForTimeout(300);
  assert.equal(await playback.inputValue(), "17000");
  await playback.press("ArrowLeft");
  await page.waitForTimeout(300);
  assert.equal(await playback.inputValue(), "12000");
  await check("meeting-playback");
  await button("Stop").click();
  await playback.waitFor({state:"hidden"});
  await check("hosted-meeting");
  await button("Close meeting wrap-up").click();
  await page.getByText("Share in browser", { exact: true }).first().click();
  await check("sharing");
  await page.getByText("Just me", { exact: true }).first().click();
  await exerciseMeetingAgent();
  await page.getByRole("radio", { name: /OpenWhisper/ }).click();
  await button("Start Meeting").click();
  await prepareFirstMeeting();
  await button("Approve for this meeting").click();
  await button("End").waitFor();
  await check("live-meeting");
  await button("End").click();
  await button("Close meeting wrap-up").waitFor();
  await check("wrap-up");

  await tab("Quick Record");
  await page.keyboard.press("Control+h");
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state: "hidden"});
  await check("history");
  await historyVersions();
  const copy = page.locator(".ow-hist-card", {hasText: "On Studio PC"}).filter({hasText:"Site visit"});
  await copy.waitFor();
  assert.equal(await copy.getByRole("button", {name:"Undo AI edit"}).count(), 0);
  await page.getByText("Also on Studio PC", {exact:true}).waitFor();
  await copy.click();
  const entry = page.locator(".ow-entry-modal");
  await entry.getByRole("button", {name:"Play", exact:true}).click();
  await entry.getByRole("button", {name:"Stop", exact:true}).click();
  assert.equal(await page.locator("#historyEdgeTab").evaluate(handle => {
    const r = handle.getBoundingClientRect();
    return handle.contains(document.elementFromPoint(r.left + r.width/2, r.top + r.height/2));
  }), false, "The sidebar handle must stay behind modal dialogs");
  await check("paired-history");
  await entry.getByRole("button", {name:"Original",exact:true}).click();
  assert.equal(await entry.getByRole("button", {name:"Use this version",exact:true}).count(), 0, "Host-only copies are read-only");
  await page.locator(".ow-entry-modal__footer").getByRole("button", {name:"Delete",exact:true}).click();
  await page.getByText("Delete from Studio PC?", {exact:true}).waitFor();
  await check("paired-delete");
  await button("Cancel").click();
  await page.locator(".ow-entry-modal__footer").getByRole("button", {name:"Close",exact:true}).click();
  const historySearch = page.locator(".ow-sidebar__search-input");
  await historySearch.fill("Travel-Laptop");
  await page.locator(".ow-hist-card:only-child .ow-record-origin").waitFor();
  await check("hosted-history");
  await historySearch.fill("");
  await page.keyboard.press("Control+Shift+d");
  const where = page.getByRole("combobox", {name:"Where", exact:true});
  await where.selectOption("host");
  await page.locator(".ow-agenda-card", {hasText:"Friday planning"}).waitFor();
  await check("paired-calendar");
  await where.selectOption("from:travel-01");
  await check("hosted-calendar");
  await where.selectOption("local");
  assert.equal(await page.locator(".ow-agenda-card .ow-record-origin").count(), 0);
  await where.selectOption("host");
  await page.locator(".ow-agenda-card", {hasText:"Friday planning"}).click();
  const pairedReader = page.locator(".ow-viewer-dialog");
  await pairedReader.getByText("Friday planning", {exact:true}).first().waitFor();
  assert.equal(await pairedReader.getByRole("button", {name:"View meeting screenshots"}).count(), 0);
  assert.equal(await pairedReader.getByRole("button", {name:/^(Agent Notes|Edit|Show Recording Folder)$/}).count(), 0);
  await pairedReader.getByRole("button", {name:"Refresh Meeting"}).click();
  await pairedReader.getByRole("button", {name:"Open meeting", exact:true}).click();
  await button("Play recording").waitFor();
  await button("Delete meeting Friday planning").click();
  const removeCopy = page.getByRole("dialog", {name:"Delete from Studio PC?"});
  await removeCopy.waitFor();
  assert.doesNotMatch(await removeCopy.innerText(), /local history/);
  await removeCopy.getByRole("button", {name:"Delete", exact:true}).click();
  await button("Play recording").waitFor({state:"hidden"});
  await page.locator(".ow-recent-row").first().waitFor();
  assert.equal(await page.locator(".ow-recent-row", {hasText:"Friday planning"}).count(), 0);
  await tab("Quick Record");
  await page.keyboard.press("Control+,");
  await page.waitForSelector(".ow-sd-window");
  if (screenshots) await page.locator(".ow-toast").waitFor({ state: "hidden" });
  await check("settings");
  const chapters = page.locator(".ow-sd-rail__item");
  const menu = page.locator(".ow-sd-choose select");
  const groups = await menu.locator("optgroup").evaluateAll(nodes =>
    nodes.map(n => [...n.children].map(o => o.value)));
  assert.equal(groups.length + 1, await chapters.count());
  let pages = 0;
  for (const [i, group] of groups.entries()) {
    if (await menu.isVisible()) await menu.selectOption(group[0]);
    else await chapters.nth(i + 1).click();
    const items = page.locator(".ow-sd-rail__child");
    assert.equal(await items.count(), group.length);
    for (const [j, id] of group.entries()) {
      if (await menu.isVisible()) await menu.selectOption(id);
      else await items.nth(j).click();
      assert.equal(await menu.inputValue(), id);
      const title = await page.locator(".ow-sd-page-title").innerText();
      await check(title, ".ow-sd-scroll", false);
      if (id === "meeting_voice") {
        if (screenshots) await page.locator(".ow-toast").first().waitFor({ state: "hidden" });
        const source = page.getByLabel("Speaker identification", { exact: true });
        await source.selectOption("off");
        assert.equal(await page.getByText("Local speaker model", { exact: true }).count(), 0);
        await source.selectOption("local");
        // First-run setup installed the model in this session. The separate
        // --meeting-agent flow starts with a clean profile and checks the download.
        await page.getByText("Ready on this computer", {exact:true}).waitFor();
        const next = (j + 1) % group.length;
        if (await menu.isVisible()) {
          await menu.selectOption(group[next]);
          await menu.selectOption(id);
        } else {
          await items.nth(next).click();
          await items.nth(j).click();
        }
        const ready = page.getByText("Ready on this computer", {exact:true});
        await ready.waitFor();
        if (screenshots) await page.locator(".ow-toast").first().waitFor({ state: "hidden" });
        await ready.scrollIntoViewIfNeeded();
        await check("speaker-ready", ".ow-sd-scroll");
      }
      if (id === "meeting_after") {
        const guard = page.getByRole("switch", { name: /Keep the live transcript/ });
        assert.equal(await guard.getAttribute("aria-checked"), "false");
        await guard.click();
        const choose = async index => {
          if (await menu.isVisible()) await menu.selectOption(group[index]);
          else await items.nth(index).click();
        };
        await choose((j + 1) % group.length);
        await choose(j);
        assert.equal(await guard.getAttribute("aria-checked"), "true");
        await check("meeting-coverage", ".ow-sd-scroll");
        await guard.click();
      }
      if (title === "AI cleanup") {
        const level = name => page.getByRole("radio", {name});
        const draft = page.getByPlaceholder(/Rewrite it as concise prose/);
        await level(/^High/).click();
        await level(/^Custom/).click();
        const editor = page.getByRole("dialog", {name: "Custom Cleanup Prompt Editor"});
        await editor.getByRole("textbox").fill("Keep command names verbatim.");
        await editor.getByRole("button", {name: "Save prompt"}).click();
        await page.waitForFunction(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).cleanupCustomPrompt === "Keep command names verbatim.");
        await level(/^Light/).click();
        const remove = page.getByRole("dialog").filter({hasText: "Remove your custom prompt?"}).last();
        await remove.getByRole("button", {name:"Cancel"}).click();
        await remove.waitFor({state:"hidden"});
        assert.equal(await draft.inputValue(), "Keep command names verbatim.");
        assert.equal(await level(/^Custom/).getAttribute("aria-checked"), "true");
        await level(/^Light/).click();
        await remove.getByRole("button", {name:"Remove prompt"}).click();
        await page.waitForFunction(() => document.querySelector('textarea[placeholder^="Rewrite it as concise prose"]').value === "");
        assert.equal(await level(/^Light/).getAttribute("aria-checked"), "true");
      }
      if (title === "Backup & data") {
        const keep = page.getByLabel("Keep latest", {exact:true});
        await keep.fill("0");
        await keep.press("Enter");
        await page.getByText("Keep between 1 and 100 automatic backups.").waitFor();
        await keep.fill("8");
        await keep.press("Enter");
        await page.getByText("Keep between 1 and 100 automatic backups.").waitFor({state:"hidden"});
        await button("Create backup…").click();
        await page.getByText("Latest backup saved").waitFor();
        assert.equal(await keep.inputValue(), "8");
        assert.match(await page.getByPlaceholder(/path.to.archive/).inputValue(), /OpenWhisper-backup\.owbackup$/);
        await check("backup-saved", ".ow-sd-scroll");
      }
      if (title === "Remote engine") {
        const peer = page.getByText("devbox.tailnet.ts.net", {exact: true});
        await peer.waitFor();
        await button("Check every address").click();
        await peer.evaluate((el) => el.scrollIntoView({ block: "center" }));
        await check("nearby", ".ow-sd-scroll");
        const invite = page.getByRole("textbox", { name: "Invite", exact: true });
        await invite.fill("openwhisper://pair?host=studio.local&port=47821&fp=" + "AB".repeat(32) + "&code=123456");
        await invite.press("Enter");
        const confirm = page.getByRole("dialog").filter({hasText:"Pair with Studio PC?"}).last();
        await confirm.getByText("192.168.1.20:47821", {exact:false}).waitFor();
        await check("invite-confirm", ".ow-modal-backdrop");
        await confirm.getByRole("button", {name:"Cancel", exact:true}).click();
        await confirm.waitFor({state:"hidden"});
        await invite.fill("");
        await button("Full pairing dialog").click();
        const pairing = page.getByRole("dialog").filter({hasText: "Remote Engine & Host Mode"}).last();
        const remote = pairing.getByText("devbox.tailnet.ts.net", {exact: true});
        await remote.waitFor();
        await remote.evaluate((el) => el.scrollIntoView({ block: "center" }));
        await check("pairing", ".ow-modal-backdrop");
        await pairing.getByRole("button", {name:"Connect", exact:true}).first().click();
        const paired = pairing.locator(".ow-remote-paired-card");
        await paired.getByText("Studio-GPU-Workstation", {exact:true}).waitFor();
        await paired.evaluate((el) => el.scrollIntoView({ block: "start" }));
        await check("paired-host", ".ow-modal-backdrop");
        await paired.getByRole("button", {name:"Choose records…"}).click();
        const send = paired.getByRole("button", {name:"Send selected (0)", exact:true});
        assert.ok(await send.isDisabled());
        const audio = paired.getByRole("checkbox", {name:"Include audio"});
        assert.equal(await audio.isChecked(), false);
        const entries = paired.locator(".ow-list input[type=checkbox]");
        await entries.first().check();
        await audio.check();
        await paired.getByRole("button", {name:"Send selected (1)", exact:true}).waitFor();
        await paired.getByRole("combobox", {name:"Record type"}).selectOption("meeting");
        assert.ok(await send.isDisabled());
        assert.equal(await audio.isChecked(), false);
        await paired.getByRole("combobox", {name:"Record type"}).selectOption("walkthrough");
        await entries.first().waitFor();
        assert.equal(await audio.count(), 0);
        assert.ok(await send.isDisabled());
        await paired.getByText("Includes screenshots and documents. Audio stays here.").waitFor();
        await entries.first().check();
        await paired.getByRole("button", {name:"Send selected (1)", exact:true}).waitFor();
        await paired.getByText("Send a copy to Studio-GPU-Workstation", {exact:true})
          .evaluate((el) => el.parentElement.parentElement.scrollIntoView({block:"center"}));
        await check("guide-transfer", ".ow-modal-backdrop");
        await paired.getByRole("combobox", {name:"Record type"}).selectOption("dictation");
        await entries.first().waitFor();
        assert.equal(await entries.first().isChecked(), false);
        await paired.getByText("Send a copy to Studio-GPU-Workstation", {exact:true})
          .evaluate((el) => el.parentElement.parentElement.scrollIntoView({block:"center"}));
        await check("record-picker", ".ow-modal-backdrop");
        await paired.getByRole("button", {name:"Cancel",exact:true}).click();
        await paired.getByRole("button", {name:"Forget Host", exact:true}).click();
        await paired.waitFor({state:"hidden"});
        await pairing.getByRole("button", {name:"Done", exact:true}).click();
        await pairing.waitFor({state:"hidden"});
      }
      if (id === "appearance") await checkOverlay();
      if (title === "Voice model") {
        const engine = page.getByLabel("Recording engine");
        assert.equal(await engine.inputValue(), "parakeet_unified");
        await page.getByText(/Parakeet Unified understands English only/).waitFor();
        await engine.selectOption("parakeet");
        const addLanguage = page.getByLabel("Add a language", {exact:true});
        assert.deepEqual(await addLanguage.locator("option").evaluateAll((opts) =>
          opts.map((o) => o.value)), ["", "en", "ru", "es", "fr", "pt"]);
        await addLanguage.selectOption("ru");
        await button("Dictate in English").waitFor();
        await button("Dictate in Russian").click();
        await page.getByText(/Now dictating in Russian/).waitFor();
        for (const code of ["es", "fr", "pt"]) await addLanguage.selectOption(code);
        assert(await addLanguage.isDisabled());
        await button("Remove French").click();
        await addLanguage.selectOption("fr");
        await page.locator(".ow-dictation-languages").evaluate((el) => el.scrollIntoView({block:"center"}));
        await check("languages", ".ow-sd-scroll");
        await engine.selectOption("cohere_transcribe");
        assert(await button("Dictate in Russian").isDisabled());
        assert(!(await button("Remove Russian").isDisabled()));
        await engine.selectOption("nemotron");
        assert.equal(await addLanguage.locator("option[value=zh]").count(), 1);
        await engine.selectOption("parakeet_unified");
        assert.equal(await addLanguage.count(), 0);
      }
      if (title === "Host Mode") {
        const folders = page.locator(".ow-host-folders");
        const change = button("Change folder for all computers");
        await change.waitFor();
        await change.click();
        const dialog = page.getByRole("dialog", { name: "Main host folder", exact: true });
        await dialog.getByText(/12 saved records/).waitFor();
        const save = dialog.getByRole("button", {name:"New records only"});
        assert.ok(await save.isDisabled());
        const root = "D:\\OpenWhisper\\Paired computers";
        await dialog.getByLabel("Save folder", {exact: true}).fill(root);
        await check("host-move", ".ow-modal-backdrop");
        await save.click();
        await folders.getByText(root + "\\laptop", { exact:true }).waitFor();
        await folders.getByText("D:\\Office\\OpenWhisper", {exact:true}).waitFor();
        await folders.evaluate(el => el.scrollIntoView({block:"center"}));
        if (screenshots) await page.locator(".ow-toast").first().waitFor({ state: "hidden" });
        await check("host-folders", ".ow-sd-scroll");
        await button("Reset folder for Office desktop").click();
        const individual = page.getByRole("dialog", {name:"Save folder for Office desktop"});
        await individual.getByText(/3 saved records/).waitFor();
        await individual.getByRole("button",{name:"Cancel"}).click();
        await button("Reset folder for Office desktop").click();
        await individual.getByRole("button",{name:"Move existing records"}).click();
        await folders.getByText(root + "\\desk", {exact:true}).waitFor();
        assert.equal(await folders.getByText("Custom", {exact:true}).count(),0);

        const recover = button(/Recover stored records/);
        await recover.click();
        const recovery = page.getByRole("dialog", {name:"Recover stored records", exact:true});
        const source = recovery.getByLabel("Stored records from old computer");
        const target = recovery.getByLabel("Paired computer to receive access");
        const submit = recovery.getByRole("button", {name:"Recover records", exact:true});
        assert.equal(await source.inputValue(), "");
        assert.equal(await target.inputValue(), "");
        assert.ok(await submit.isDisabled());
        await source.selectOption("desk");
        assert.ok(await submit.isDisabled());
        await target.selectOption("laptop");
        await recovery.getByText(/1 dictation .* 1 meeting .* 1 Walkthrough/).waitFor();
        await recovery.getByRole("note").filter({hasText: "read, edit and delete"}).waitFor();
        await recovery.getByRole("button", {name:"Cancel"}).click();
        await folders.getByText(/Unpaired/).waitFor();
        await recover.click();
        assert.equal(await target.inputValue(), "");
        await source.selectOption("desk");
        await target.selectOption("laptop");
        if (screenshots) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
        await check("recover-records", ".ow-modal-backdrop");
        await submit.click();
        await folders.getByText(/Access granted to Studio laptop/).waitFor();
        await recover.click();
        await recovery.getByText("No records from unpaired computers need recovery.").waitFor();
        assert.equal(await submit.count(), 0);
        await recovery.getByRole("button", {name:"Close", exact:true}).click();
      }
      if (title === "MCP & API") await exerciseMcpSetup();
      if (title === "Hotkeys") {
        await button("Check shortcut").waitFor();
        const testPanel = page.locator(".ow-sd-subcard").filter({ has: button("Check shortcut") });
        assert.deepEqual(await testPanel.locator("kbd").allTextContents(), ["Num *", "Num -"]);
        await page.getByText(/Test a shortcut without/).waitFor();
        if (screenshots) await page.locator(".ow-toast").first().waitFor({ state: "hidden" });
        await button("Check shortcut").evaluate((el) => el.scrollIntoView({ block: "center" }));
        await check("hotkeys", ".ow-sd-scroll");
        // A click on the second editor cancels capture in the first.
        const editor = page.locator(".ow-hotkey-row");
        await editor.getByRole("button", { name: "Num *", exact: true }).click();
        await editor.getByRole("button", { name: "Num -", exact: true }).click();
        await page.locator(".ow-hotkey-btn--capturing").evaluate(el => el.scrollIntoView({ block: "center" }));
        await check("hotkey-capture", ".ow-sd-scroll");
        assert.equal(await page.locator(".ow-hotkey-btn--capturing").count(), 1);
        await page.keyboard.press("NumpadSubtract");
        await page.locator(".ow-hotkey-btn--capturing").waitFor({ state:"hidden" });
        assert.deepEqual(await testPanel.locator("kbd").allTextContents(), ["Num *", "Num -"]);
        const mode = page.getByLabel("Record hotkey activation");
        // Native selects can clip their text without increasing scrollWidth.
        const clippedModes = await mode.evaluate((select) => {
          const style = getComputedStyle(select);
          const ctx = document.createElement("canvas").getContext("2d");
          ctx.font = style.font;
          const available = select.clientWidth - parseFloat(style.paddingLeft)
            - parseFloat(style.paddingRight) - 20; // Reserve the native arrow.
          return Array.from(select.options, (option) => option.label)
            .filter((label) => ctx.measureText(label).width > available);
        });
        assert.deepEqual(clippedModes, [], `${width}px clipped record hotkey modes`);
        await mode.selectOption("hold");
        await page.getByText("Double-tap to keep recording", { exact: true }).first().waitFor();
        await check("hotkeys-hold", ".ow-sd-scroll", false);
        const bindings = ["Email", "Polish", "Copy cleaned dictation only"];
        for (const [i, name] of bindings.entries()) {
          const capture = button(name + " shortcut");
          await capture.click();
          const key = "F" + (6 + i);
          await page.keyboard.press("Control+Shift+" + key);
          await capture.filter({hasText:key}).waitFor();
          await button("Clear " + name + " shortcut").evaluate(el => el.scrollIntoView({block:"center"}));
          await check("shortcut-" + i, ".ow-sd-scroll");
        }
        const resetHotkeys = page.getByRole("dialog", {name:"Reset hotkeys?"});
        await button("Reset to defaults").click();
        await resetHotkeys.getByRole("button", {name:"Cancel", exact:true}).click();
        await button("Reset to defaults").click();
        await resetHotkeys.getByRole("button", {name:"Reset hotkeys", exact:true}).click();
        await page.getByText("Hotkeys reset to platform defaults.", {exact:true}).waitFor();
        assert.equal(await mode.inputValue(), "hold");
        for (const [i, name] of bindings.entries()) {
          assert((await button(name + " shortcut").innerText()).includes("F" + (6 + i)));
          const clear = button("Clear " + name + " shortcut");
          await clear.click();
          await page.waitForFunction(label => document.querySelector('[aria-label="' + label + '"]')?.disabled,
            "Clear " + name + " shortcut");
        }
        await mode.selectOption("toggle");
      }
      if (title === "Actions") {
        await button("Add action").waitFor();
        await check("actions", ".ow-sd-scroll");
        await button("Add action").click();
        await check("action-gallery", ".ow-sd-scroll");
        await button("Run a program").click();
        await check("action-program", ".ow-sd-scroll");
        const editor = page.locator(".ow-action-editor");
        await editor.getByLabel("Name", {exact:true}).fill("Project notes");
        await editor.getByLabel("Program", {exact:true}).fill("C:/Tools/notes.exe");
        await editor.getByLabel(/Arguments/).fill("--title\nMeeting notes");
        await editor.getByLabel(/Spoken names/).fill("Take notes,log notes");
        await editor.getByRole("radio", { name: "Raw", exact: true }).click();
        await button("Save action").click();
        await button("Edit Project notes").click();
        assert.equal(await editor.getByLabel(/Arguments/).inputValue(), "--title\nMeeting notes");
        assert.equal(await editor.getByLabel(/Spoken names/).inputValue(), "Take notes,log notes");
        assert.equal(await editor.getByRole("radio", { name: "Raw", exact: true }).getAttribute("aria-checked"), "true");
        await editor.getByRole("button", { name: "Cancel" }).click();
        await button("Add action").click();
        await button("Quick answer").click();
        await check("action-agent", ".ow-sd-scroll");
        await editor.getByRole("button", { name: "Cancel" }).click();
        await button("Add action").click();
        await button("Your own link").click();
        await editor.getByLabel("Link",{exact:true}).fill("https://example.com/?q={text}");
        await editor.getByLabel("Sample words").fill("a + b");
        await editor.getByText("Opens https://example.com/?q=a%20%2B%20b").waitFor();
        await button("Try it").click();
        await editor.getByText(/Sample preview/).waitFor();
        await check("action-link", ".ow-sd-scroll");
        await editor.getByRole("button", { name: "Cancel" }).click();
        await button("Delete Project notes").click();
        await page.locator(".ow-modal-backdrop").getByRole("button", { name: "Delete", exact: true }).click();
        await button("Edit Project notes").waitFor({ state: "hidden" });
        await button("Set it up").click();
        const setup = page.locator(".ow-action-agent");
        await setup.getByText(/Now press the shortcut/).waitFor();
        await page.keyboard.press("Control+Alt+F9");
        await setup.getByText(/say what you need, and press it again/).waitFor();
        await setup.getByRole("button", { name:"Try it" }).click();
        await setup.getByText(/Sample preview/).waitFor();
        await check("agent-shortcut", ".ow-sd-scroll");
        await button("Customize").click();
        await editor.getByRole("button", { name: "Cancel" }).click();
        await setup.getByRole("button", { name: "Remove", exact: true }).click();
        await page.locator(".ow-modal-backdrop").getByRole("button", { name:"Delete", exact:true }).click();
        await button("Set it up").waitFor();
      }
      if (title === "Dictionary") {
        await button("Prioritize OpenWhisper").click();
        await page.waitForSelector('[aria-label="Prioritize OpenWhisper"][aria-pressed="true"]');
        await check("dictionary", ".ow-sd-scroll");
        const name = "Word".repeat(16);
        await page.getByPlaceholder("e.g. NeMo-Speech.cpp").fill(name);
        const spellings = page.getByPlaceholder(/e.g. nemo speech/);
        await spellings.fill(["a","b","c","d","e"].map((l) => l.repeat(64)).join(", "));
        await spellings.press("Enter");
        await button("Delete " + name).waitFor();
        await check("long-dictionary", ".ow-sd-scroll", false);
        await button("Delete " + name).click();
        const toast = page.locator(".ow-toast");
        await toast.filter({ hasText: name }).waitFor();
        assert(await toast.evaluate((node) => node.scrollWidth <= node.clientWidth + 1), "Long notification overflow");
        if (screenshots) await toast.waitFor({ state: "hidden" });
      }
      if (title === "Snippets") {
        await check("snippets", ".ow-sd-scroll");
        await button("Duplicate").click();
        const text = page.getByLabel("Text to insert", { exact: true });
        await text.fill("Due ");
        const picker = page.getByLabel("Insert variable", { exact: true });
        await picker.selectOption("tomorrow");
        assert.equal(await text.inputValue(), "Due {{tomorrow}}");
        await picker.selectOption("clipboard");
        assert.equal(await text.inputValue(), "Due {{tomorrow}}{{clipboard}}");
        const allow = page.getByRole("switch", { name: "Allow clipboard text in this snippet" });
        assert.equal(await allow.getAttribute("aria-checked"), "false");
        await allow.click();
        await check("snippet-variables", ".ow-sd-scroll");
        await button("New snippet").click();
        await picker.selectOption("clipboard");
        assert.equal(await allow.getAttribute("aria-checked"), "false");
        await page.getByRole("switch", { name: "Expand snippets as you dictate" }).click();
      }
      if (title === "Apps & styles") {
        await check("styles", ".ow-sd-scroll");
        const field = page.getByPlaceholder(/App name .*KeePassXC/);
        await field.fill("Example Private App");
        await field.press("Enter");
        await button("Remove Example Private App").waitFor();
        if (await menu.isVisible()) await menu.selectOption({label:"Snippets"});
        else await items.filter({ hasText: "Snippets" }).click();
        assert.equal(await page.getByRole("switch", { name: "Expand snippets as you dictate" }).getAttribute("aria-checked"), "false");
        if (await menu.isVisible()) await menu.selectOption({label:"Apps & styles"});
        else await items.filter({ hasText: "Apps & styles" }).click();
        await button("Remove Example Private App").click();
        await button("Remove Example Private App").waitFor({ state: "hidden" });
      }
      pages++;
    }
  }
  assert(pages >= 30, `Only ${pages} settings pages visited`);
  await page.locator(".ow-sd-footer").getByRole("button", { name: "Close" }).click();
  await button("Change the speech engine").click();
  await page.locator("#engineField").selectOption("parakeet-v3");
  await language.selectOption("ru");
  assert.equal(await language.inputValue(), "ru");
  assert.equal(await language.locator("option[value=de]").count(), 0);
  await page.reload();
  // The page can mount with defaults before the saved settings arrive.
  await language.locator("option[value=ru]:checked").waitFor({ state: "attached" });
  assert.equal(await language.inputValue(), "ru");
  await page.evaluate(() => {
    const key = "openwhisper.ui.mock.settings.v1";
    const settings = JSON.parse(localStorage.getItem(key));
    localStorage.setItem(key, JSON.stringify({ ...settings, remotePairedHost: "Studio computer",
      remoteHostAddress: "127.0.0.1:37681", remoteConnected: false }));
  });
  await page.reload();
  await page.waitForSelector('[role="tab"]');
  await setScale();
  await button("Change the speech engine").click();
  await page.getByRole("radio", { name: "Remote computer" }).click();
  const remote = page.locator("#engineCard");
  await button("Reconnect").waitFor();
  await remote.getByText("Waiting for the paired computer", { exact: true }).waitFor();
  await check("paired-engine");
  const stage = await page.locator(".ow-qr-stage").boundingBox();
  const controls = await page.locator(".ow-qr-column").boundingBox();
  if (controls.y > stage.y) {
    assert.equal(await page.locator(".ow-qr-engine-summary:visible").count(), 0);
    const card = await remote.boundingBox();
    assert(stage.height - card.height <= 50, "Stacked engine picker leaves unused space above recording controls");
    const profile = await page.locator(".ow-qr-column > .ow-qr-format").boundingBox();
    assert(profile.y + profile.height <= height, "Recording profile should fit under the paired engine picker");
  }
  assert.equal(await button("Reconnect").count(), 1);
  await page.evaluate(() => window.sendRemoteStatus({ retryAfterMs: 3000 }));
  await remote.getByText("Reconnecting in 3s", { exact: true }).waitFor();
  await remote.getByText("Reconnecting in 2s", { exact: true }).waitFor();
  await page.evaluate(() => window.sendRemoteStatus({ reconnecting: true }));
  await remote.getByText("Reconnecting…", { exact: true }).waitFor();
  await check("paired-engine-retry");
  await page.evaluate(() => window.sendRemoteStatus({}));
  await remote.getByText("Waiting for the paired computer", { exact: true }).waitFor();
  await button("Reconnect").click();
  await page.locator(".ow-toast").filter({ hasText: /Connected|paired/i }).waitFor();
  await remote.getByText("Running on Studio computer", {exact:true}).waitFor();
  await page.locator(".ow-host-pill").click();
  const storage = page.locator(".ow-host-card").filter({hasText: "Records kept here"});
  await storage.waitFor();
  await storage.getByText(/^(None|.+ from [0-9]+ computers?)$/).waitFor();
  await check("host-dashboard");
  const hostMcp = page.locator(".ow-host-card").filter({hasText:"Connect an agent in Settings"});
  const hostCopy = button("Copy prompt with access token");
  assert(await hostCopy.isDisabled());
  await hostMcp.getByRole("button", {name:"Turn on"}).click();
  const consent = page.getByRole("dialog", {name:"Start Local MCP Server Session?"});
  await consent.getByRole("button", {name:"Cancel"}).click();
  assert(await hostCopy.isDisabled());
  await hostMcp.getByRole("button", {name:"Turn on"}).click();
  await consent.getByRole("button", {name:"Start session"}).click();
  await hostMcp.getByText(/127\.0\.0\.1:\d+\/mcp/).waitFor();
  await page.evaluate(() => {
    Object.defineProperty(navigator, "clipboard", { configurable: true,
      value: { async writeText(text) { window.hostSetup = text; } }
    });
  });
  await hostCopy.click();
  assert((await page.evaluate(() => window.hostSetup)).includes("Bearer preview-access-token"));
  await page.evaluate(() => { delete navigator.clipboard; delete window.hostSetup; });
  await hostMcp.evaluate(el => el.scrollIntoView({block: "center"}));
  await check("host-mcp", ".ow-host-dashboard");
  await hostMcp.getByRole("button", {name:"Turn off"}).click();
  await hostMcp.getByRole("button", {name:"Turn on"}).waitFor();
  assert(await hostCopy.isDisabled());
  await storage.getByRole("button", { name: /Host save folders in Settings/ }).click();
  await page.getByText("Host save folders", {exact: true}).first().waitFor();
  await page.locator(".ow-sd-footer").getByRole("button", { name: "Close" }).click();
  await storage.waitFor();
  if (width <= 960) {
    assert.equal(await page.locator(".ow-host-flow-wire:visible").count(), 0);
  }
  await page.getByRole("radio", {name:"Bento deck"}).click();
  const tiles = await page.locator(".ow-host-tile").evaluateAll(nodes => nodes.map(el => el.offsetTop));
  assert.equal(tiles.filter(y => y === tiles[0]).length, width < 760 ? 2 : 4);
  await check("host-deck");
  await page.getByRole("radio", {name:"Constellation"}).click();
  await page.locator(".ow-host-constellation-stage").waitFor();
  assert.equal(await page.locator(".ow-host-node-name").count(), 0);
  await check("host-map");
  await button("Start sharing").click();
  await page.locator(".ow-host-node-name", {hasText: "Travel-Laptop"}).waitFor();
  await check("host-connected");
  await button("Stop sharing").click();
  console.log(`Passed ${width}x${height} at ${Math.round(scale * 100)}% text and ${deviceScaleFactor}x display scale with ${pages} settings pages`);
  await page.close();
}

async function checkReady(page, scale, errors) {
  page.setDefaultTimeout(5000);
  await page.clock.install();
  const card = page.locator(".ow-ready-body");
  const status = page.getByRole("status");
  const button = name => page.getByRole("button", {name, exact: true});
  const load = async suffix => {
    await page.goto("http://localhost/?window=walkthrough-ready" + suffix);
    await card.waitFor();
    await page.evaluate(scale => document.documentElement.style.setProperty("--ow-font-scale", scale), scale);
  };
  const check = async name => {
    const overflow = await card.evaluate(el => [...el.querySelectorAll("button"), el]
      .filter(x => x.scrollWidth > x.clientWidth + 1).map(x => x.innerText));
    assert.deepEqual(overflow, [], name + " should fit at " + scale);
    if (screenshots) await card.screenshot({ path: path.join(root, "target/ui-check/ready-" + scale + "-" + name + ".png") });
  };

  await page.mouse.move(415, 489);
  await load("");
  await page.clock.runFor(100);
  await page.clock.fastForward(13000);
  assert.equal(await card.isVisible(), true);
  await page.clock.fastForward(1200);
  await card.waitFor({state: "hidden"});
  await load("");
  await status.getByText(/attach the PDF/).waitFor();
  await check("saved");
  await button("More actions").click();
  await button("Open Word document").waitFor();
  assert.equal(await page.getByRole("group", {name: "Document actions"}).getByText(/^Copy /).count(), 4);
  await check("more");
  await button("Copy PDF").click();
  await status.getByText(/desktop app to copy/).waitFor();
  await button("Send to").click();
  await page.getByRole("dialog").getByText(/Print settings/).waitFor();
  await check("send");
  await page.setViewportSize({width: 420, height: 490});
  await button("Codex").click();
  await button("Desktop app").click();
  await status.getByText(/desktop app to send/).waitFor();
  await button("Review").click();
  await card.waitFor({ state: "hidden" });

  await load("&failure");
  await card.getByText(/Write-up failed/).waitFor();
  assert.match(await status.innerText(), /Copy failed/);
  await check("failed");
  await button("Dismiss").click();
  await card.waitFor({state: "hidden"});

  await load("&pending");
  assert.equal(await button("Review").isDisabled(), true);
  await page.clock.fastForward(16000);
  assert.equal(await card.isVisible(), true, "active paste must keep the card open");
  const state = {
    id: "wt-301", version: 2, title: "Configure shortcuts", pastePending: false, pasteStatus: "Pasted instructions",
    reference: "W-301", shotCount: 2, durationSec: 50, writtenUp: true, copied: true, writeUpError: null, exportFormat: "agent_task",
  };
  await page.evaluate(snapshot => window.sendReady(snapshot), state);
  await status.getByText("Pasted instructions").waitFor();
  await button("More actions").click();
  await button("Open PDF").waitFor();
  await page.evaluate(snapshot => window.sendReady(snapshot), {
    ...state, id: "next", version: 1, title: "Second guide", reference: "W-302", pasteStatus: null, exportFormat: "markdown",
  });
  await button("Markdown").waitFor();
  assert.equal(await button("Open PDF").count(), 0, "new guide resets the menu");
  await page.mouse.move(415, 489);
  await card.hover();
  await page.clock.runFor(100);
  assert.equal(await card.evaluate(el => el.matches(":hover")), true);
  await page.clock.fastForward(15000);
  assert.equal(await card.isVisible(), true, "hover holds the card");
  await page.mouse.move(415, 489);
  await page.clock.runFor(100);
  await page.clock.fastForward(4100);
  await card.waitFor({state: "hidden"});
  assert.deepEqual(errors, []);
  console.log("Walkthrough ready card passed at text scale", scale);
}

async function checkWaveform(page, dpi, errors) {
  // Inspect the actual strings drawn by the built frontend on each frame.
  await page.addInitScript(() => {
    const proto = CanvasRenderingContext2D.prototype;
    const { fillText, clearRect } = proto;
    proto.clearRect = function (...args) {
      this.canvas.labels = [];
      return clearRect.apply(this, args);
    };
    proto.fillText = function (text, ...args) {
      this.canvas.labels?.push(text);
      return fillText.call(this, text, ...args);
    };
  });
  page.setDefaultTimeout(4500);
  await page.goto("http://localhost/?window=overlay");
  await page.waitForFunction(() => !!window.sendEvent && document.querySelector("canvas")?.labels?.includes("Recording"));
  const send = (name, detail) => page.evaluate(([n, d]) => window.sendEvent(n, d), [name, detail]);
  const stage = (state, extra = {}) => send("overlay:state", { state, look: "bars", ...extra });
  const label = text => page.waitForFunction(value => document.querySelector("canvas")?.labels?.includes(value), text);
  const pill = page.locator(".ow-overlay-pill");
  async function capture(name) {
    await page.waitForTimeout(180);
    const bounds = await pill.evaluate(el => {
      const r = el.getBoundingClientRect();
      const parts = el.querySelectorAll("canvas, .ow-overlay-chip, .ow-overlay-pill__transcript");
      return [r.width, r.height, [...parts].every(part => {
        const b = part.getBoundingClientRect();
        return b.x >= r.x && b.right <= r.right + 1 && b.top >= r.y && b.bottom <= r.bottom + 1;
      })];
    });
    assert.equal(bounds[0], 300);
    assert(bounds[1] <= 400 && bounds[2], name + JSON.stringify(bounds));
    if (screenshots) await pill.screenshot({ path: path.join(root, "target", "ui-check", `live-${dpi}-${name}.png`) });
  }
  // A freshly loaded canvas resumes the native renderer's elapsed time.
  // A hands-free badge update in that session must not restart the clock.
  await stage("Recording", {
    recordingGeneration: 101, look: "glow",
    startup: { elapsedMs: 81000, level: 0.72, history: Array(100).fill(0.72), preview: null },
  });
  const resumed = () => page.waitForFunction(() =>
    document.querySelector("canvas")?.labels?.some(t => /^1:2[1-9]$/.test(t)));
  await resumed();
  await stage("Recording", { recordingGeneration: 101, look: "glow", handsFree: true });
  await pill.getByText("Hands-free").waitFor();
  await capture("resumed-glow");
  await resumed();
  assert.equal(await pill.getAttribute("data-overlay-look"), "deep_sea_glow");
  await stage("Hidden");
  await pill.waitFor({ state: "detached" });
  await stage("Recording", { recordingGeneration: 1 });
  await label("0:00");
  await send("audio:level", { source: "mic", level: 0.8 });
  await capture("bars");
  await send("openwhisper://settings-updated", { language: "en", languageOptions: ["en","es"], dictationLanguages: ["en","es"] });
  await page.evaluate(() => window.sendPreview("Check the microphone level."));
  await page.waitForFunction(() => document.querySelector(".ow-overlay-pill__header-canvas")?.labels?.some(text => /^\d+:\d\d$/.test(text)));
  await capture("preview");
  await stage("Recording", { recordingGeneration: 1, handsFree: true, caption: "Disabled" });
  await label("Disabled");
  await capture("caption");
  await stage("Recording", { recordingGeneration: 1, recordingDestination: "Documentation walkthrough" });
  await page.waitForSelector(".ow-overlay-pill__top[data-stacked]");
  await capture("crowded");
  await stage("Processing", {processingStage: "processing"});
  await label("Processing...");
  await stage("Processing", {processingStage: "transcribing"});
  await label("Transcribing...");
  await page.waitForTimeout(370);
  await capture("transcribing");
  await stage("CleaningUp", {cleaningLabel: "Rewriting..."});
  await label("Rewriting...");
  await capture("rewrite");
  await stage("CleaningUp", {cleaningLabel: "Rewriting...", fadeOutMs: 250});
  await page.waitForFunction(() => +getComputedStyle(document.querySelector(".ow-standalone-overlay-root")).opacity < 1);
  // An old preview can complete during the fade. A new take may start
  // before Hidden, so never retain that text for the next generation.
  await page.evaluate(() => window.sendPreview("Late words from the previous recording."));
  await stage("CommandMode", {recordingGeneration: 2});
  await page.waitForSelector('[data-overlay-state="CommandMode"]');
  assert.equal(await pill.locator(".ow-overlay-pill__transcript").count(), 0,
    "A late preview leaked through the fade into Command Mode");
  await label("Listening for an edit...");
  await capture("command");
  assert.equal(await page.locator(".ow-standalone-overlay-root").evaluate(el => getComputedStyle(el).opacity), "1");
  await stage("CleaningUp");
  await label("Cleaning up...");
  await capture("cleaning");
  for (const name of ["Enabled", "Disabled", "Canceled"]) {
    await stage("Moment" + name);
    await label(name);
    await capture(name);
  }
  await stage("Hidden");
  await pill.waitFor({state:"detached"});
  assert.deepEqual(errors, []);
  console.log("Standalone overlay passed at " + dpi + "x");
}

(async () => {
  const browser = await chromium.launch();
  const quickRecord = async () => {
    // Maximized on a 1920 × 1080 desktop, leaving 48 logical px for
    // the Windows taskbar. The remote card is taller than the local card.
    for (const dpi of [1, 1.25, 1.5]) {
      await exercise(browser, 1920 / dpi, 1080 / dpi - 48, 1, dpi, true);
    }
    await exercise(browser, 1098, 712, 1, 1.25, true);
    await exercise(browser, 1216, 740, 1, 1, true);
    await exercise(browser, 1335, 774, 1.15, 1, true);
  };
  try {
    if (process.argv.includes("--walkthrough-writing") || process.argv.includes("--record-once")) {
      await exercise(browser, 1216, 740, 1);
      await exercise(browser, 650, 660, 1.3);
      return;
    }
    if (process.argv.includes("--walkthrough-ready")) {
      await exercise(browser, 420, 580, 1);
      await exercise(browser, 420, 580, 1.3, 1.5);
      return;
    }
    if (process.argv.includes("--startup")) {
      await exercise(browser, 1216, 740, 1);
      return;
    }
    if (process.argv.includes("--waveform")) {
      for (const dpi of [1, 1.25, 1.5]) await exercise(browser, 300, 400, 1, dpi);
      return;
    }
    if (process.argv.includes("--overlay")) {
      for (const args of [[1315,850,1],[1024,640,1.1,1.5],[650,660,1.3],[420,760,1]]) await exercise(browser,...args);
      return;
    }
    if (process.argv.includes("--busy-quit") || process.argv.includes("--profile-import") || process.argv.includes("--history-version") || process.argv.includes("--meeting-recovery") || process.argv.includes("--meeting-finish") || process.argv.includes("--walkthrough-paste")) {
      for (const args of [[1216,740,1],[650,660,1.3],[1024,640,1.1,1.5],[900,610,1,1.25]]) {
        await exercise(browser,...args);
      }
      return;
    }
    if (process.argv.includes("--quick-record") || process.argv.includes("--compare-python")) {
      await quickRecord();
      return;
    }
    await exercise(browser, 1216, 740, 1);
    await exercise(browser, 650, 660, 1.3);
    if (process.argv.includes("--scaled")) {
      await quickRecord();
      await exercise(browser, 1024, 640, 1.1, 1.5);
      await exercise(browser, 900, 610, 1, 1.25);
    }
  } finally {
    await browser.close();
  }
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
