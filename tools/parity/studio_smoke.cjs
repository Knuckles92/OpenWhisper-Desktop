// Run after npm run ui:build with Playwright and its Chromium browser installed.
// No Tauri bridge or web server. This exercises only the browser preview with
// synthetic data and writes screenshots to target/ui-check when requested.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

const root = path.resolve(__dirname, "../..");
// A copied build lets a long preview pass finish while Vite rebuilds ui/dist.
const dist = process.env.OW_UI_DIST || path.join(root, "ui", "dist");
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
  const recordingInputs = process.argv.includes("--recording-inputs");
  if (recordingInputs) await page.addInitScript(() => {
    // Keep all choices synthetic. Record the menu produced by React without
    // letting Chromium invoke an OS picker, capture audio or use the clipboard.
    window.micMenus = [];
    HTMLSelectElement.prototype.showPicker = function () {
      window.micMenus.push(Array.from(this.options, item => [item.value, item.textContent]));
    };
    const key = "openwhisper.ui.mock.settings.v1";
    if (!localStorage.getItem(key)) localStorage.setItem(key, JSON.stringify({
      guidedSetupState: "completed", selectedBackend: "parakeet", selectedModelId: "parakeet-v3",
      language: "fr", engineLanguage: "fr", activeLanguage: "", languageOptions: ["en", "ru", "es", "fr", "pt"],
      audioInputDeviceId: JSON.stringify(["MME", "Desk & USB"]), audioInputPriority: ["mic-shure-mv7"],
    }));
  });
  if (process.argv.includes("--profile-import")) {
    await page.addInitScript(() => {
      localStorage.setItem("openwhisper.ui.mock.settings.v1", JSON.stringify({
        remotePairedHost: "Studio PC", remoteConnected: true,
      }));
    });
  }
  if (process.argv.includes("--desktop-preferences")) {
    await page.addInitScript(() => {
      const key = "openwhisper.ui.mock.settings.v1";
      if (localStorage.getItem(key) === null) localStorage.setItem(key, JSON.stringify({guidedSetupState: "pending"}));
    });
  }
  const clientOnly = process.argv.includes("--client-edition");
  if (clientOnly) await page.addInitScript(() => {
    localStorage.setItem("openwhisper.ui.mock.settings.v1", JSON.stringify({
      selectedBackend: "parakeet", selectedModelId: "parakeet-v3", guidedSetupState: "completed",
    }));
  });
  // The full tour also exercises upload cancellation.
  const fullTour = process.argv.slice(2).every(flag => ["--screenshots", "--scaled"].includes(flag));
  const startup = process.argv.includes("--startup");
  if (startup || (!quickOnly && fullTour) || process.argv.includes("--meeting-finish") || process.argv.includes("--uploads")) {
    await page.clock.install();
  }
  let clockPaused = false;
  async function pausePreview() {
    await page.clock.pauseAt(new Date(await page.evaluate(() => Date.now()) + 2000));
    clockPaused = true;
  }
  async function resumePreview() {
    await page.clock.resume();
    clockPaused = false;
  }
  // Measure first render before App's one-second Settings preload, even on a busy runner.
  if (startup) await pausePreview();
  await page.goto(clientOnly ? "http://localhost/?edition=client" : "http://localhost/?pairedRecords=1");
  page.setDefaultTimeout(15000);
  await page.waitForSelector('[role="tab"]');
  if (startup) {
    const {statSync} = require("node:fs");
    const total = () => [...scripts].reduce((size, file) => size + statSync(path.join(dist, file)).size, 0);
    const quickBytes = total();
    const initial = [...scripts].map(file => path.basename(file));
    console.log("Quick Record JS", quickBytes, initial);
    const secondary = /^(page-(settings|setup)|MeetingModeTab|Walkthrough(Tab|LibraryModal|Review|Column|ReadyWindow|Send)|SnapCanvas|Scratchpad(View|Modal))-/;
    assert.deepEqual(initial.filter(name => secondary.test(name)), [], "Quick Record loaded an unused page");
    await resumePreview();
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
    const setup = page.getByRole("dialog", {name:"Set up RustyWhisper"});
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
    await seed(2,"unsupported");
    await reopen("Quick Record");
    await mode("Meeting Mode").click();
    const unsupported=page.getByRole("dialog",{name:"Try Meeting Mode on this computer?"});
    const proceed=unsupported.getByRole("button",{name:"Continue"});
    for(let i=0;i<3;i++) {
      assert(await proceed.isDisabled());
      await unsupported.getByRole("checkbox").nth(i).check();
    }
    await proceed.click();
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
    if (clockPaused) await page.clock.runFor(50);
    const clipped = await page.locator(selector).evaluate(async (container, paused) => {
      await document.fonts.ready;
      if (!paused) await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      return [container, ...container.querySelectorAll("*")]
        .filter((el) => el.clientWidth && el.scrollWidth > el.clientWidth + 4
          && !el.matches("select, textarea, input")
          && getComputedStyle(el).textOverflow !== "ellipsis")
        .map((el) => el.className || el.tagName);
    }, clockPaused);
    if (screenshots && capture) {
      await page.screenshot({
        path: path.join(root, "target", "ui-check", `studio-${width}-${view}.png`),
        animations: "disabled",
      });
    }
    assert.deepEqual(clipped, [], `${width}px ${view} overflow in ${clipped.join(", ")}`);
    assert.deepEqual(errors, []);
  }

  if (process.argv.includes("--paired-checkout")) {
    const reader = page.locator(".ow-viewer-dialog");
    const openHost = async () => {
      const where = page.getByRole("combobox", {name:"Where",exact:true});
      if (!await where.isVisible()) await page.keyboard.press("Control+Shift+d");
      await where.selectOption("host");
      await page.locator(".ow-agenda-card", {hasText:"Friday planning"}).click();
      await reader.getByText("Friday planning", {exact:true}).first().waitFor();
      assert.equal(await reader.getByRole("button", {name:"Edit", exact:true}).count(), 0);
    };
    await openHost();
    await button("Save editable copy").click();
    const choice = page.getByRole("dialog", {name:"Save editable copy"});
    const audio = choice.getByRole("checkbox", {name:"Include playback audio"});
    const images = choice.getByRole("checkbox", {name:"Include meeting screenshots"});
    assert(!(await audio.isChecked()));
    assert(!(await images.isChecked()));
    await check("paired-checkout", ".ow-reader-editor[open]");
    await audio.check();
    await images.check();
    await choice.getByRole("button", {name:"Cancel"}).click();
    await button("Save editable copy").click();
    assert(!(await audio.isChecked()));
    assert(!(await images.isChecked()));
    await audio.check();
    await images.check();
    await choice.getByRole("button", {name:"Save on this computer"}).click();
    await reader.getByRole("button", {name:"View meeting screenshots"}).waitFor();
    await reader.getByRole("button", {name:"Edit", exact:true}).click();
    await page.getByLabel("Meeting title", {exact:true}).fill("Local Friday edit");
    await button("Save changes").click();
    await reader.getByText("Local Friday edit", {exact:true}).first().waitFor();
    await reader.getByRole("button", {name:"Close viewer"}).click();
    await openHost();
    await button("Open editable copy").click();
    await button("Open copy").click();
    await reader.getByText("Local Friday edit", {exact:true}).first().waitFor();
    await check("paired-reopen", ".ow-viewer-dialog");
    console.log("paired checkout passed at", width);
    await page.close();
    return;
  }
  if (process.argv.includes("--quick-pairing")) {
    await button("Change the speech engine").click();
    const card = page.locator("#engineCard");
    const remote = card.getByRole("radio", {name:"Remote computer"});
    await remote.click();
    const useLan = button("Use Studio-GPU-Workstation");
    await useLan.waitFor();
    assert(await button("Incompatible").isDisabled());
    await check("quick-pairing", "#engineCard");
    await button("Not now").click();
    await card.getByText("Not paired", {exact:true}).waitFor();
    await button("Search again").click();
    await useLan.waitFor();

    // Keep the synthetic approval open until Cancel. Only the simulated host
    // may approve, and closing the page must discard its outstanding request.
    await page.evaluate(() => {
      window.startPendingPair = () => {
        window.pairCalls = [];
        window.__TAURI_INTERNALS__ = {invoke: async (command, args) => {
          window.pairCalls.push({command,args});
          if (command === "request_remote_pair") return {
            requestId:"test", status:"awaiting_sas", hostName:args.hostName,
            sasCode:"482 917", fingerprint:"test-only", address:args.address,
          };
          if (command === "confirm_remote_pair" && args.approve) return new Promise(resolve => {
            window.finishPendingPair = resolve;
          });
          if (command === "confirm_remote_pair") {
            delete window.__TAURI_INTERNALS__;
            window.finishPendingPair({pairedHostName:"Late approval"});
            return {};
          }
        }};
      };
    });
    for (const close of [false,true]) {
      await page.evaluate(() => window.startPendingPair());
      await useLan.click();
      await card.getByText("482 917", {exact:true}).waitFor();
      await check("quick-approval", "#engineCard");
      if (close) await card.getByRole("button", {name:"Done"}).click();
      else await button("Cancel request").click();
      await page.waitForFunction(() => !window.__TAURI_INTERNALS__);
      const calls = await page.evaluate(() => window.pairCalls.filter(c => c.command.endsWith("remote_pair")));
      assert.equal(calls[0].args.address, "192.168.1.42:47821");
      assert.deepEqual(calls.slice(1).map(c => c.args), [{requestId:"test",approve:true},{requestId:"test",approve:false}]);
      if (close) await button("Change the speech engine").click();
      await useLan.waitFor();
      assert.equal(await page.getByText("Late approval").count(), 0);
    }
    await button("Use devbox.tailnet.ts.net").click();
    await button("Manage pairing").waitFor();
    const settings = await page.evaluate(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")));
    assert.equal(settings.remotePairedHost, "devbox.tailnet.ts.net");
    assert.equal(settings.selectedBackend, "remote");
    await check("quick-paired", "#engineCard");

    await page.keyboard.press("Control+,");
    await page.locator(".ow-sd-window").waitFor();
    const nav = page.locator(".ow-sd-choose select");
    if (await nav.isVisible()) await nav.selectOption("actions");
    else {
      await button("Automate").click();
      await page.locator(".ow-sd-rail__child").filter({hasText:"Actions"}).click();
    }
    await button("Add action").click();
    await button("Webhook").click();
    const editor = page.locator(".ow-action-editor");
    await editor.getByLabel("Address").fill("http://example.test/hook");
    await editor.getByText(/without encryption/).waitFor();
    await editor.getByLabel("Address").fill("http://127.0.0.1:9000/hook");
    await editor.getByText(/without encryption/).waitFor({state:"hidden"});
    await editor.getByLabel("Reply goes to").selectOption("scratchpad");
    // Preview deliberately has no keyring or clipboard. A failed copy keeps
    // the newly saved webhook editable and the next trial uses its saved ID.
    await button("Save & copy secret").click();
    await editor.getByRole("alert").filter({hasText:"Webhook saved."}).waitFor();
    await editor.getByText("Edit Webhook", {exact:true}).waitFor();
    await button("New secret").click();
    await page.getByRole("dialog", {name:"Make a new signing secret?"}).getByRole("button", {name:"Cancel"}).click();
    await editor.getByLabel("Sample words").fill("Reply to this test");
    await button("Try it").click();
    await editor.getByRole("status").filter({hasText:"Reply to this test"}).waitFor();
    await check("action-webhook", ".ow-sd-scroll");
    await button("Save action").click();
    await page.getByText("Send to 127.0.0.1:9000 · Scratchpad").waitFor();
    assert.equal(await button("Edit Webhook").count(), 1);
    assert.deepEqual(errors, []);
    console.log(`Quick Record inline pairing, cancellation and webhook editor passed at ${width}x${height}`);
    await page.close();
    return;
  }

  if (process.argv.includes("--runtime-choice")) {
    const model = "orukeet-tdt-0.6b", key = "openwhisper.ui.mock.settings.v1";
    const consent = page.locator(".ow-modal:has(.ow-download-review)");
    const option = name => consent.getByRole("button", {name, exact:true});
    const downloads = () => page.evaluate(() => window.transfers);
    const policy = () => page.evaluate(k => JSON.parse(localStorage.getItem(k)).hfAccessPolicy, key);
    const focus = async name => {
      const safe = option(name);
      await safe.waitFor();
      assert(await safe.evaluate(el => el === document.activeElement), name + " must be focused");
    };
    await page.addInitScript(() => {
      const send = EventTarget.prototype.dispatchEvent;
      window.transfers = [];
      EventTarget.prototype.dispatchEvent = function(event) {
        if (event.type === "download:progress" && event.detail?.status === "downloading") {
          window.transfers.push(event.detail.id);
        }
        return send.call(this, event);
      };
    });
    const wizard = page.getByRole("dialog", {name:"Set up RustyWhisper"});
    const setup = async (hardware, hfAccessPolicy, id = model) => {
      await page.evaluate(([key, value]) => localStorage.setItem(key, JSON.stringify(value)), [key, {
        selectedBackend:"parakeet", selectedModelId:id, computeDevice:"auto", hfAccessPolicy,
        guidedSetupState:"pending",
      }]);
      await page.goto("http://localhost/?speechSetup=" + hardware);
      await wizard.getByRole("button", {name:"Get started"}).click();
      await setScale();
      await wizard.getByRole("button", {name:"Download and install"}).click();
    };
    await setup("gpu", "ask");
    await consent.getByText("Repository", {exact:true}).waitFor();
    await focus("Cancel");
    const notice = await consent.innerText();
    for (const phrase of ["about", "huggingface.co", "oruk/orukeet", "Maintainer", "SHA-256",
      "CC-BY-SA", "License terms", "Version", "security", "runtime separately"]) assert(notice.includes(phrase), phrase);
    await check("download-consent", ".ow-modal");
    await page.keyboard.press("Enter");
    await consent.waitFor({state:"hidden"});
    assert.deepEqual(await downloads(), []);
    await wizard.getByRole("button", {name:"Download and install"}).click();
    await option("Download once").click();
    await consent.getByText(/third-party executable/).waitFor();
    await focus("Later");
    assert.deepEqual(await downloads(), [model]);
    assert.match(await consent.innerText(), /RTX 2060/);
    assert.match(await consent.innerText(), /on disk/);
    await check("download-gpu", ".ow-modal");
    await option("Use this GPU").click();
    await consent.waitFor({state:"hidden"});
    assert.deepEqual(await downloads(), [model,"asr-nvidia-cuda"]);
    assert.equal(await policy(), "ask");

    await setup("gpu", "ask", "parakeet-v3");
    await focus("Later");
    await option("Use the CPU").click();
    assert.deepEqual(await downloads(), ["asr-nvidia-cpu"]);
    await setup("cpu", "ask");
    await option("Always allow").click();
    await focus("Later");
    await option("Install required runtime").click();
    assert.deepEqual(await downloads(), [model,"asr-nvidia-cpu"]);
    assert.equal(await policy(), "always");
    await setup("offline", "always");
    await focus("Close");
    assert.match(await consent.innerText(), /HF_HUB_OFFLINE/);
    assert.equal(await option("Download once").count(), 0);
    await page.keyboard.press("Enter");
    assert.deepEqual(await downloads(), []);
    await setup("cpu", "offline");
    await option("Open Settings").click();
    const here = page.locator(".ow-sd-window[data-page=downloads]");
    await here.waitFor();
    assert.deepEqual(await downloads(), []);
    await here.getByRole("button", {name:"Download", exact:true}).first().click();
    assert.equal(await option("Always allow").count(), 0);
    await option("Download once").click();
    await focus("Later");
    await page.keyboard.press("Enter");
    await consent.waitFor({state:"hidden"});
    assert.deepEqual(await downloads(), [model]);
    assert.equal(await policy(), "offline");
    assert.deepEqual(errors, []);
    await page.close();
    console.log("Guided speech, policies, consent defaults and CPU/GPU choices passed", width, height, scale);
    return;
  }

  if (recordingInputs) {
    const key = "openwhisper.ui.mock.settings.v1";
    const missing = JSON.stringify(["MME", "Desk & USB"]);
    const shure = "mic-shure-mv7", array = "mic-array";
    const quick = page.locator('[aria-label="Recording options"]');
    const mic = quick.getByLabel("Microphone device", {exact:true});
    const language = quick.getByLabel("Dictation language", {exact:true});
    const saved = () => page.evaluate(key => JSON.parse(localStorage.getItem(key)), key);
    const waitForOrder = (primary, backups) => page.waitForFunction(([key, primary, backups]) => {
      const state = JSON.parse(localStorage.getItem(key));
      return state.audioInputDeviceId === primary &&
        JSON.stringify(state.audioInputPriority) === JSON.stringify(backups);
    }, [key, primary, backups]);
    const openSyntheticMenu = async select => {
      const menus = await page.evaluate(() => window.micMenus.length);
      await select.dispatchEvent("pointerdown", {button:0});
      await page.waitForFunction(count => window.micMenus.length === count + 1, menus);
      return page.evaluate(() => window.micMenus.at(-1));
    };
    await mic.locator("option:checked").filter({hasText:"Desk & USB"}).waitFor({state:"attached"});
    assert.equal(await mic.inputValue(), missing);
    assert.equal(await mic.locator("option:checked").textContent(), "Desk & USB");
    assert.equal(await mic.locator("option").count(), 3, "Only saved choices before enumeration");
    const options = await openSyntheticMenu(mic);
    assert.equal(new Map(options).get(missing), "Desk & USB · Not connected");
    assert.equal(new Map(options).get(array), "Built-in Microphone Array");
    assert.equal(options.filter(([id]) => id === shure).length, 1);
    assert.equal(await mic.inputValue(), missing);
    await mic.selectOption(shure);
    await waitForOrder(shure, [missing]);
    await openSyntheticMenu(mic);
    await mic.selectOption(array);
    await waitForOrder(array, [shure, missing]);
    await check("recording-inputs", '[aria-label="Recording options"]');

    // Following a concrete engine default should clear only the utterance override.
    assert.equal(await language.locator("option").first().textContent(), "French");
    assert.equal(await language.locator('option[value="fr"]').count(), 1);
    assert.equal(await language.locator('option[value="auto"]').count(), 0);
    await language.selectOption("es");
    await page.waitForFunction(key => JSON.parse(localStorage.getItem(key)).activeLanguage === "es", key);
    assert.equal((await saved()).engineLanguage, "fr");
    await page.reload();
    await setScale();
    await language.locator('option[value="es"]:checked').waitFor({state:"attached"});
    assert.equal(await mic.inputValue(), array);
    await language.selectOption("fr");
    await page.waitForFunction(key => JSON.parse(localStorage.getItem(key)).activeLanguage === "", key);
    const restored = await saved();
    assert.equal(restored.engineLanguage, "fr");
    assert.equal(restored.language, "fr");
    assert.deepEqual(restored.dictationLanguages, ["fr", "es"]);

    await page.keyboard.press("Control+,");
    const settings = page.locator(".ow-sd-window");
    const home = settings.getByLabel("Microphone device", {exact:true});
    await home.waitFor();
    await openSyntheticMenu(home);
    await home.selectOption(shure);
    await waitForOrder(shure, [array, missing]);
    await page.keyboard.press("Control+k");
    const search = page.getByPlaceholder("Search settings, models, and help");
    await search.fill("Preferred microphone");
    await page.locator(".ow-sd-palette__item").filter({hasText:"Preferred microphone"}).first().click();
    const primary = settings.getByLabel("Preferred microphone", {exact:true});
    await settings.getByRole("button", {name:"Remove Desk & USB", exact:true}).waitFor();
    assert.equal(await primary.inputValue(), shure);
    await primary.locator("option").filter({hasText:"Desk & USB · Not connected"}).waitFor({state:"attached"});
    const backup = settings.getByLabel("Add a backup microphone", {exact:true});
    assert.equal(await backup.locator("option").count(), 1, "Do not offer ranked or disconnected inputs");
    await button("Move Desk & USB up").click();
    await waitForOrder(shure, [missing, array]);
    await button("Remove Built-in Microphone Array").click();
    await waitForOrder(shure, [missing]);
    await backup.selectOption(array);
    await waitForOrder(shure, [missing, array]);
    await check("recording-backups", ".ow-sd-scroll");
    await primary.selectOption("");
    await waitForOrder(null, []);
    await backup.waitFor({state:"hidden"});
    await page.locator(".ow-sd-footer").getByRole("button", {name:"Close"}).click();
    await settings.waitFor({state:"hidden"});
    assert.equal(await mic.inputValue(), "");
    await page.reload();
    await language.locator('option[value="fr"]:checked').waitFor({state:"attached"});
    assert.equal(await mic.inputValue(), "");
    assert.equal(await mic.locator("option").count(), 1, "No hidden backups after restart");

    // Exercise provider memory and editable servers through the same Settings
    // page in both editions. The preview IPC uses a synthetic model list.
    const voice = async () => {
      await page.keyboard.press("Control+k");
      await search.fill("Speech service");
      await page.locator(".ow-sd-palette__item").filter({hasText:"Speech service"}).first().click();
      await page.locator('.ow-sd-window[data-page="voice_model"]').waitFor();
    };
    for (const client of [false, true]) {
      if (client) {
        await page.goto("http://localhost/?edition=client");
        await page.waitForSelector('[role="tab"]');
        await setScale();
      }
      await page.keyboard.press("Control+,");
      await settings.waitFor();
      await voice();
      const engine = settings.getByLabel("Recording engine");
      if (client) assert.deepEqual(await engine.locator("option").evaluateAll(items => items.map(o => o.value)),
        ["remote", "openai_api"]);
      await engine.selectOption("openai_api");
      const service = settings.getByLabel("Speech service");
      const model = settings.getByLabel("Cloud model");
      await service.selectOption("groq");
      await model.selectOption("whisper-large-v3");
      await service.selectOption("cohere");
      await model.selectOption("cohere-transcribe-2.0-nano");
      const style = settings.getByLabel("Transcript style");
      await style.selectOption("verbatim");
      await style.locator("option[value=verbatim]:checked").waitFor({state:"attached"});
      await settings.getByRole("button", {name:"API keys…"}).click();
      const credential = settings.getByLabel("Credential provider");
      assert.equal(await credential.inputValue(), "cohere");
      await voice();
      await style.locator("option[value=verbatim]:checked").waitFor({state:"attached"});
      assert.equal(await model.inputValue(), "cohere-transcribe-2.0-nano");
      await service.selectOption("groq");
      await model.locator('option:checked').filter({hasText:/^whisper-large-v3$/}).waitFor({state:"attached"});
      await service.selectOption("custom");
      const server = settings.getByLabel("Server URL");
      const apply = settings.getByRole("button", {name:"Apply server"});
      await server.fill("http://127.0.0.1:9922/v1");
      await settings.getByLabel("Model ID").fill("preview-model");
      assert.equal((await saved()).speechEndpointId, "groq", "Unsaved URL is not a live destination");
      await apply.click();
      await settings.getByRole("button", {name:"List models"}).click();
      await settings.getByLabel("Available models").selectOption("whisper-1");
      await apply.click();
      await page.waitForFunction(key => JSON.parse(localStorage.getItem(key)).selectedModelId === "whisper-1", key);
      const serverState = await saved();
      assert.equal(serverState.speechEndpointId, "custom");
      assert.equal(serverState.speechServiceLocal, true);
      assert.equal(serverState.speechServiceName, "127.0.0.1:9922");
      await settings.getByLabel("API key variable (optional)").fill("LOCAL_ASR_API_KEY");
      await apply.click();
      await settings.getByRole("button", {name:"API keys…"}).waitFor();
      await check(client ? "client-speech-server" : "speech-server", ".ow-sd-scroll");
      await settings.getByRole("button", {name:"API keys…"}).click();
      await credential.locator("option:checked").filter({hasText:"LOCAL_ASR_API_KEY"}).waitFor({state:"attached"});
      assert.match(await credential.inputValue(), /^speech_server_/);
      await settings.getByPlaceholder(/Speech server key/).fill("fake-preview-key");
      await settings.getByRole("button", {name:"Save key", exact:true}).click();
      await credential.locator("option:checked").filter({hasText:"(Saved)"}).waitFor({state:"attached"});
      await settings.getByRole("button", {name:"Test", exact:true}).click();
      await settings.getByText(/models available\)/).first().waitFor();
      await settings.getByRole("button", {name:"Remove saved key"}).click();
      await page.getByRole("button", {name:"Remove key", exact:true}).click();
      await settings.getByText("No key set.").waitFor();
      await page.locator(".ow-sd-footer").getByRole("button", {name:"Close"}).click();
      await settings.waitFor({state:"hidden"});
      await page.keyboard.press("Control+,");
      const local = settings.locator(".ow-sd-where__col").first();
      await local.getByText(/Dictation voice \(127\.0\.0\.1:9922\)/).waitFor();
      await page.locator(".ow-sd-footer").getByRole("button", {name:"Close"}).click();
      await settings.waitFor({state:"hidden"});
    }
    const openMeetingVoice = async () => {
      await page.keyboard.press("Control+k");
      await search.fill("Spoken language");
      await page.locator(".ow-sd-palette__item").filter({hasText:"Spoken language"}).first().click();
      await page.locator('.ow-sd-window[data-page="meeting_voice"]').waitFor();
    };
    // The second preview pairing advertises an unavailable speech engine.
    for (const [client, ready] of [[false, true], [false, false], [true, true]]) {
      await page.evaluate(([key, ready]) => localStorage.setItem(key, JSON.stringify({
        ...JSON.parse(localStorage.getItem(key)), remotePairedHost:"Studio PC", remoteConnected:false,
        remoteHostAddress:ready ? "192.168.1.42:47821" : "100.64.0.18:47821",
      })), [key, ready]);
      await page.goto(client ? "http://localhost/?edition=client" : "http://localhost/?pairedRecords=1");
      await page.waitForSelector('[role="tab"]');
      await setScale();
      await page.keyboard.press("Control+,");
      await settings.waitFor();
      await openMeetingVoice();
      const test = settings.getByRole("button", {name:"Test connection", exact:true});
      assert.equal(await test.count(), 0);
      const runsOn = settings.getByLabel("Runs on", {exact:true});
      if (client) {
        await button("Configure remote engine").click();
        await button("Use Studio PC").click();
        await button("Using Studio PC").waitFor();
        await openMeetingVoice();
      } else {
        await settings.getByRole("switch", {name:"Use a separate speech engine for meetings"}).click();
        await runsOn.selectOption("remote");
      }
      await test.click();
      const status = ready ? settings.getByText(/Ready · Parakeet TDT v3 on Studio PC/) :
        settings.getByRole("alert").filter({hasText:"speech engine is not ready"});
      await status.waitFor();
      assert.equal((await saved()).selectedBackend, "openai_api", "Probe must not move dictation");
      await check(client ? "client-meeting-probe" : ready ? "meeting-probe" : "meeting-unavailable", ".ow-sd-scroll");
      if (!client) {
        await runsOn.selectOption("local");
        await test.waitFor({state:"hidden"});
        await status.waitFor({state:"hidden"});
      }
    }
    assert.deepEqual(errors, []);
    console.log("Microphones, dictation language, speech services and meeting probes in both editions passed", width, height, scale);
    await page.close();
    return;
  }

  async function exerciseUploads() {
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
    // Keep the worker pending until the canceling state has been observed.
    await pausePreview();
    await button("Transcribe").click();
    const stop = card.getByRole("button", { name: "Stop" });
    await stop.click();
    await card.getByText("Canceling…", {exact:true}).waitFor();
    assert(await stop.isDisabled(), "Stop remains disabled during cancellation");
    assert(await page.locator("#successButton").isDisabled(), "Recording stays locked until cancellation completes");
    await resumePreview();
    await card.getByText("Stopped", { exact: true }).first().waitFor();
    await button("Transcribe").click();
    const done = card.getByRole("button", { name: "Done" });
    await done.waitFor();
    const result = page.locator(".ow-qr-transcript-body");
    assert.equal(await result.textContent(), "Preview transcript for b.wav\n\nPreview transcript for a.wav");
    assert.equal(await card.getByRole("button", { name: /Copy .* transcript/ }).count(), 0);
    await check("upload-combined");
    await button("Expand in Transcript Viewer").click();
    const viewer = page.locator(".ow-viewer-dialog");
    const tabs = viewer.locator(".ow-viewer-tabs__tab");
    assert.deepEqual(await tabs.allTextContents(), ["Overview", "Trans. 1", "Trans. 2", "AI Output"]);
    await tabs.nth(1).click();
    assert.equal(await tabs.nth(1).getAttribute("title"), "b.wav");
    assert.equal(await viewer.locator(".ow-viewer-reader h2").textContent(), "b.wav");
    assert(!(await viewer.locator(".ow-viewer-reader").textContent()).includes("a.wav"));
    await tabs.nth(2).click();
    assert.equal(await viewer.locator(".ow-viewer-reader h2").textContent(), "a.wav");
    await tabs.last().click();
    const aiOutput = await viewer.locator(".ow-viewer-reader").textContent();
    assert(aiOutput.includes("a.wav") && aiOutput.includes("b.wav"));
    assert.equal(await viewer.getByRole("button", { name: "Raw" }).count(), 0);
    await check("upload-reader", ".ow-viewer-dialog");
    await button("Close viewer").click();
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
    await button("Expand in Transcript Viewer").click();
    assert.deepEqual(await tabs.allTextContents(), ["Overview", "Trans. 1", "Trans. 2"]);
    await tabs.nth(1).click();
    assert.equal(await viewer.locator(".ow-viewer-reader h2").textContent(), "a.wav");
    await button("Close viewer").click();
    await done.click();
  }

  if (process.argv.includes("--updates")) {
    const show = async (packageKind) => {
      await page.evaluate(packageKind => {
        window.sendEvent("updates:checked", {
          currentVersion: "1.0.0", latestVersion: "1.0.1", updateAvailable: true, channel: "stable",
          sourceConfigured: true, releaseNotes: "A test release.", checkedAt: new Date().toISOString(),
          packageKind, downloadUrl: packageKind ? "https://example.invalid/update.zip" : null,
          sha256: packageKind ? "a".repeat(64) : null, stagedComponents: [],
        });
        window.sendEvent("openwhisper://navigate", {destination: "updates"});
      }, packageKind);
    };
    const dialog = page.getByRole("dialog", {name:"Software updates"});
    const install = dialog.getByRole("button", {name:"Download and install"});
    await show(null);
    await dialog.getByText(/No verified package/).waitFor();
    assert.equal(await install.count(), 0);
    await button("Close update dialog").click();
    await show("archive");
    await install.click();
    await dialog.getByText(/20%/).waitFor();
    assert(await button("Close update dialog").isDisabled());
    await dialog.getByRole("button", {name:"Stop"}).click();
    await dialog.getByText("Update canceled.").waitFor();
    await install.click();
    await dialog.getByText(/20%/).waitFor();
    await check("update-progress", ".ow-update-dialog");
    await dialog.getByText("Preview update staged.").waitFor();
    await button("Close update dialog").click();
    assert.deepEqual(errors, []);
    console.log("Update notification, progress, Stop and retry passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--hooks")) {
    await page.keyboard.press("Control+,");
    const nav = page.locator(".ow-sd-choose select");
    await page.locator(".ow-sd-window").waitFor();
    if (await nav.isVisible()) await nav.selectOption("hooks");
    else {
      await button("Automate").click();
      await page.locator(".ow-sd-rail__child").filter({hasText:"Hooks"}).click();
    }
    const editor = page.getByRole("dialog", {name:"Edit webhook"});
    const confirm = name => page.getByRole("dialog", {name, exact:true});
    const cancelFocused = async name => {
      const dialog = confirm(name);
      await dialog.waitFor();
      assert(await dialog.getByRole("button", {name:"Cancel"}).evaluate(el => document.activeElement === el));
      await page.keyboard.press("Escape");
      await dialog.waitFor({state:"hidden"});
    };
    await button("Edit Local archive").click();
    await editor.getByText("No deliveries yet.").waitFor();
    await editor.getByLabel("Address").fill("http://outside.example/hook");
    await editor.getByText(/Sent unencrypted/).waitFor();
    await page.keyboard.press("Escape");
    await cancelFocused("Unsaved webhook");
    await editor.getByLabel("Address").fill("http://127.0.0.1:9001/local");
    await editor.getByText(/Sent unencrypted/).waitFor({state:"hidden"});
    await editor.getByRole("button", {name:"Save and test"}).click();
    await editor.getByText("200 · 12 ms").waitFor();
    await check("hook-deliveries", ".ow-modal-backdrop");
    await editor.getByRole("button", {name:"Make a new secret"}).click();
    await cancelFocused("Make a new signing secret?");
    await editor.getByRole("button", {name:"Delete"}).click();
    await cancelFocused("Delete webhook?");
    await editor.getByRole("button", {name:"Cancel"}).click();
    await button("Add program").click();
    const program = confirm("Add program");
    await program.getByRole("button", {name:"Choose…"}).waitFor();
    await program.getByLabel("Name").fill("Untitled");
    await page.keyboard.press("Escape");
    await confirm("Unsaved program").getByRole("button", {name:"Discard"}).click();
    await program.waitFor({state:"hidden"});
    await check("hooks-settings", ".ow-sd-scroll");
    await button("Open API & MCP").click();
    await page.getByRole("switch", {name:"Change dictated text"}).waitFor();
    assert.deepEqual(errors, []);
    console.log("Hook editor, test delivery, warnings, confirmations and API link passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--uploads")) {
    await exerciseUploads();
    assert.deepEqual(errors, []);
    console.log("Upload cancellation, combined and separate batches, source pages and AI Output passed", width, height, scale);
    await page.close();
    return;
  }

  if (clientOnly) {
    const values = selector => selector.locator("option").evaluateAll(items => items.map(el => el.value));
    const choose = async id => {
      const menu = page.locator(".ow-sd-choose select");
      if (await menu.isVisible()) await menu.selectOption(id);
      else if (id === "overview") await page.locator(".ow-sd-rail__item").first().click();
      else {
        const [chapter, child] = await menu.evaluate((select, id) => {
          const group = [...select.querySelectorAll("optgroup")];
          const item = [...select.options].find(o => o.value === id);
          return [group.indexOf(item.parentElement), [...item.parentElement.children].indexOf(item)];
        }, id);
        const rail = page.locator(".ow-sd-rail__item").nth(chapter + 1);
        if (!await rail.evaluate(b => b.parentElement.querySelector(".ow-sd-rail__children") !== null)) await rail.click();
        await page.locator(".ow-sd-rail__child").nth(child).click();
      }
      await page.locator(`.ow-sd-window[data-page="${id}"]`).waitFor();
    };
    const main = page.locator(".ow-sd-scroll");
    assert.equal(await button("Host Mode").count(), 0);
    await page.keyboard.press("Control+Shift+H");
    await button("Change the speech engine").click();
    const sources = page.getByRole("radiogroup", {name:"Speech engine source"});
    assert.deepEqual(await sources.getByRole("radio").allTextContents(), ["Cloud API", "Remote computer"]);
    assert.equal(await sources.getByRole("radio", {name:"Remote computer"}).getAttribute("aria-checked"), "true");
    await page.keyboard.press("Control+,");
    await main.waitFor();
    const homeVoice = main.locator("select").filter({has: page.locator('option[value="remote"]')});
    assert.deepEqual(await values(homeVoice), ["remote", "openai_api"]);
    await button("View stats").click();
    const stats = page.getByRole("dialog", {name:"Stats", exact:true});
    await stats.waitFor();
    assert.deepEqual(await stats.getByLabel("Stats source").getByRole("radio").allTextContents(),
      ["This computer", "Connected host"]);
    await stats.getByRole("radio", {name:"Connected host"}).click();
    await stats.getByText(/Pair with a host/).waitFor();
    assert.equal(await stats.getByRole("button", {name:/Reset stats/}).count(), 0);
    await button("Close Stats").click();
    await page.keyboard.press("Control+,");
    await main.waitFor();
    await choose("voice_model");
    assert.deepEqual(await values(page.getByLabel("Recording engine")), ["remote", "openai_api"]);
    await main.getByText(/Get Full RustyWhisper/).waitFor();
    await choose("downloads");
    assert.equal(await main.getByText(/Hugging Face|Add local model|This computer/).count(), 0);
    await button("Connect to a host").click();
    await button("Full pairing dialog").click();
    const pairing = page.getByRole("dialog").filter({hasText:"Pair a remote computer"}).last();
    await pairing.getByText("devbox.tailnet.ts.net", {exact:true}).waitFor();
    assert.equal(await pairing.getByText(/Host Mode/).count(), 0);
    await pairing.getByRole("button", {name:"Connect",exact:true}).first().click();
    await pairing.locator(".ow-remote-paired-card").getByText("Studio-GPU-Workstation", {exact:true}).waitFor();
    await pairing.getByRole("button", {name:"Done", exact:true}).click();
    await main.getByText("Which computer does each job?").waitFor();
    assert.equal(await main.getByText("Share this computer").count(), 0);
    await main.getByRole("radio", {name:"Speech API"}).click();
    await page.waitForFunction(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).selectedBackend === "openai_api");
    await button("Use Studio-GPU-Workstation").click();
    await button("Using Studio-GPU-Workstation").waitFor();
    await check("client-routes", ".ow-sd-scroll");
    await choose("meeting_voice");
    assert.deepEqual(await values(page.getByLabel("Speaker identification", {exact:true})), ["off", "remote_host"]);
    assert.equal(await main.getByText(/On this computer|Meeting speech model|Local speaker model/).count(), 0);
    await page.getByLabel("Speaker identification", {exact:true}).selectOption("remote_host");
    await main.getByText("Which computer does each job?").waitFor();
    await choose("voice_model");
    await button("Manage host models").click();
    await main.getByText("Powered by Studio-GPU-Workstation", {exact:true}).waitFor();
    await page.getByLabel("Search host models").waitFor();
    await check("client-host-models", ".ow-sd-scroll");
    await choose("storage");
    assert.equal(await button("Open Host Mode").count(), 0);
    await choose("host_mode");
    await main.getByText("Client edition", {exact:true}).waitFor();
    assert.equal(await main.getByText("Host sharing status").count(), 0);
    await choose("overview");
    await button("View stats").click();
    await stats.getByRole("radio", {name:"Connected host"}).click();
    await stats.getByText(/What Studio-GPU-Workstation did/).waitFor();
    await stats.getByRole("radio", {name:"Month", exact:true}).click();
    await stats.getByText(/last 30 days/).waitFor();
    await stats.getByRole("button", {name:"Refresh"}).click();
    await stats.getByRole("radio", {name:"All time"}).click();
    await stats.getByText(/Transcribed, all time/).waitFor();
    await check("client-stats", ".ow-stats-dialog");
    await button("Close Stats").click();
    await page.keyboard.press("Control+,");
    await button("Run guided setup").click();
    const wizard = page.getByRole("dialog", {name:"Set up RustyWhisper"});
    await wizard.getByText(/Studio-GPU-Workstation/).first().waitFor();
    assert(await wizard.getByRole("button", {name:"Back"}).isDisabled());
    assert.equal(await wizard.getByRole("button", {name:/^Host /}).count(), 0);
    assert.deepEqual(errors, []);
    console.log("Client-only Quick Record, Settings, Stats, pairing, speech routes, host models and setup passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--text-endpoints")) {
    await page.keyboard.press("Control+,");
    const settings = page.locator(".ow-sd-window");
    await settings.waitFor();
    const lookup = async query => {
      await page.keyboard.press("Control+k");
      const input = page.getByPlaceholder("Search settings, models, and help");
      await input.fill(query);
      await input.press("Enter");
      await input.waitFor({state:"hidden"});
    };
    const editor = page.locator("dialog.ow-text-endpoint");
    const field = name => editor.getByRole(["API", "Saved endpoint"].includes(name) ? "combobox" : "textbox", {name, exact:true});
    const click = name => editor.getByRole("button", {name, exact:true}).click();
    await lookup("AI cleanup");
    const provider = settings.getByLabel("Endpoint / Provider");
    const thinking = settings.getByRole("combobox", {name:"Thinking level"});
    await provider.selectOption("openrouter");
    await thinking.selectOption("high");
    assert.deepEqual(await thinking.locator("option").allTextContents(), ["Off", "Low", "Medium", "High"]);
    await provider.selectOption("ollama");
    await thinking.locator('option[value=""]').waitFor({state:"attached"});
    assert(await thinking.isDisabled());
    await provider.selectOption("openai");
    await button("Add endpoint").click();
    await field("Name").fill("Studio local");
    await field("Base URL").fill("http://127.0.0.1:9333/v1");
    await field("API").selectOption("responses");
    await field("API key variable").fill("invalid name");
    await click("Save endpoint");
    await editor.getByRole("alert").filter({hasText:"uppercase"}).waitFor();
    await field("API key variable").fill("STUDIO_LOCAL_KEY");
    await check("endpoint-editor", "dialog.ow-text-endpoint");
    await click("Save endpoint");
    await editor.waitFor({state:"hidden"});
    const id = await provider.inputValue();
    assert.match(id, /^custom_/);
    await button("Manage endpoints").click();
    assert.equal(await field("API").inputValue(), "responses");
    await field("Name").fill("Unsaved");
    await click("Cancel");
    await click("Keep editing");
    assert.equal(await field("Name").inputValue(), "Unsaved");
    await field("Saved endpoint").selectOption("ollama");
    await click("Discard");
    assert.equal(await editor.getByLabel("Name", {exact:true}).count(), 0);
    await click("Find local servers");
    await click("Ollama · Running");
    assert.match(await field("Base URL").inputValue(), /11434/);
    await field("Saved endpoint").selectOption(id);
    assert.equal(await field("Name").inputValue(), "Studio local");
    await field("Name").fill("Studio offline");
    await click("Save endpoint");
    await editor.waitFor({state:"hidden"});
    await lookup("API keys");
    const credentials = settings.getByLabel("Credential provider");
    await credentials.selectOption(id);
    assert.match(await credentials.locator("option:checked").innerText(), /Studio offline · STUDIO_LOCAL_KEY/);
    await settings.getByText("http://127.0.0.1:9333/v1", {exact:true}).waitFor();
    assert.equal(await settings.getByPlaceholder(/Optional base URL/).count(), 0);
    await lookup("Meeting AI & insights");
    await settings.getByRole("radio", {name:/^RustyWhisper/}).click();
    const meeting = settings.getByRole("combobox", {name:"Provider", exact:true});
    await meeting.selectOption(id);
    const meetingModel = settings.getByLabel("Model ID", {exact:true});
    await meetingModel.fill("studio-v1");
    assert.notEqual(await page.evaluate(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1"))?.meetingLlmProvider), id);
    await button("Apply model").click();
    await page.waitForFunction(id => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).meetingLlmProvider === id, id);
    await button("Manage endpoints").click();
    assert(await editor.getByRole("button", {name:"Delete endpoint"}).isDisabled());
    await click("Cancel");
    await meeting.selectOption("openrouter");
    await settings.getByLabel("Model sorting").selectOption("most-popular");
    const available = settings.getByLabel("Available models");
    await available.locator('option[value="openrouter/free"]').waitFor({state:"attached"});
    assert.equal((await available.locator("option").allTextContents())[1], "openrouter/free");
    assert.equal(await page.evaluate(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).cleanupModelSort), "alphabetical");
    await meeting.selectOption("openai");
    await button("List models").click();
    await settings.getByLabel("Available models").selectOption("gpt-4o-mini");
    await button("Apply model").click();
    await page.waitForFunction(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).meetingLlmProvider === "openai");
    await page.waitForFunction(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1")).meetingLlmModel === "gpt-4o-mini");
    await meeting.selectOption(id);
    assert.equal(await meetingModel.inputValue(), "studio-v1");
    await button("Manage endpoints").click();
    await field("Saved endpoint").selectOption(id);
    await click("Delete endpoint");
    await click("Keep editing");
    await click("Delete endpoint");
    await click("Delete");
    await editor.waitFor({state:"hidden"});
    await meeting.locator('option[value="' + id + '"]').waitFor({state:"detached"});
    assert.deepEqual(errors, []);
    console.log("Text endpoint management, local discovery, API keys and meeting model selection passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--download-details")) {
    await page.keyboard.press("Control+,");
    await page.locator(".ow-sd-window").waitFor();
    const lookup = async (query, click = false) => {
      await page.keyboard.press("Control+k");
      const input = page.getByPlaceholder("Search settings, models, and help");
      await input.fill(query);
      const hit = page.locator(".ow-sd-palette__item").filter({hasText: query}).first();
      await hit.waitFor();
      if (click) await hit.click();
      else await input.press("Enter");
      await input.waitFor({state:"hidden"});
    };
    const details = async (kind, name) => {
      const panel = page.locator('[aria-label="' + kind + ' details"]');
      await panel.waitFor();
      assert((await panel.textContent()).includes(name));
      await check(kind + "-details", '[aria-label="' + kind + ' details"]');
      await panel.getByRole("button", {name:"Close details"}).click();
      await panel.waitFor({state:"hidden"});
    };
    await lookup("Parakeet V3");
    await details("Model", "Parakeet V3");
    await lookup("CPU AVX2", true);
    await details("Component", "CPU AVX2");
    await lookup("Voice model");
    await button("Get models and engines").click();
    const here = page.locator(".ow-sd-window[data-page=downloads]");
    await here.waitFor();
    const name = "Parakeet Unified EN 0.6B";
    const selected = here.getByRole("button", {name:"View details for " + name});
    await selected.waitFor();
    assert.equal(await here.getByRole("button", {name:/View details for Orukeet/}).count(), 0);
    await selected.click();
    await details("Model", name);
    assert.deepEqual(errors, []);
    console.log("Model and runtime search targets, detail controls and engine filter passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--walkthrough-library")) {
    const menu = name => page.getByRole("menuitem", {name, exact:typeof name === "string"}).click();
    await menu("File");
    await menu(/Export History/);
    const exporter = page.getByRole("dialog", {name:"Export transcripts"});
    await exporter.waitFor();
    await page.keyboard.press("Escape");
    await exporter.waitFor({state:"hidden"});
    await menu("File");
    await menu(/Models & engines/);
    await page.getByText("Downloads & runtimes", {exact:true}).first().waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".ow-sd-window").waitFor({state:"hidden"});
    await menu("View");
    await menu("Walkthrough Library");
    const library = page.getByRole("dialog", {name:"Walkthrough Library"});
    const search = library.getByLabel("Search walkthroughs");
    await search.fill("push-to-talk   parakeet");
    await library.locator(".ow-wt-lib-rail__count").filter({hasText:"1"}).waitFor();
    await library.getByText(/Configure Parakeet/).first().waitFor();
    await library.getByLabel("Copy another format").selectOption("default:markdown");
    await library.locator(".ow-wt-review-actions").getByRole("button", {name:"Copy Markdown", exact:true}).waitFor();
    await library.getByText("As spoken", {exact:true}).last().click();
    await library.getByRole("button", {name:"View screenshot for step 1"}).click();
    const image = library.getByLabel("Full-size screenshot");
    await image.waitFor();
    assert.equal(await page.getByRole("dialog", {name:/Annotate Step/}).count(), 0);
    await page.keyboard.press("Escape");
    await image.waitFor({state:"hidden"});
    await library.getByRole("button", {name:"Annotate screenshot for step 1"}).click({trial:true});
    await search.fill("");
    await library.locator(".ow-wt-lib-item").filter({hasText:"Interrupted"}).first().click();
    const revealDraft = library.getByRole("button", {name:"Show in folder", exact:true});
    const revealCall = await revealDraft.evaluate(button => {
      const calls = [];
      window.__TAURI_INTERNALS__ = { invoke: async (command, args) => { calls.push({command, args}); } };
      try { button.click(); } finally { delete window.__TAURI_INTERNALS__; }
      return calls;
    });
    assert.deepEqual(revealCall, [{command:"open_walkthrough_document",args:{id:"wt-draft",version:1,action:"reveal"}}]);
    await library.getByRole("button", {name:"Close", exact:true}).click();
    await tab("Walkthrough");
    assert.equal(await page.getByLabel("Copy on finish").inputValue(), "markdown");
    if (width === 1216 && scale === 1) {
      const centers = await page.locator("#walkthroughStagePane .ow-wt-review-actions button").evaluateAll(buttons =>
        buttons.map(b => b.getBoundingClientRect()).filter(r => r.width > 0).map(r => r.y + r.height / 2));
      assert(centers.length >= 4 && Math.max(...centers) - Math.min(...centers) <= 1,
        "Default-format choices wrapped the Walkthrough actions");
    }
    if (!await page.locator("#historySidebar").isVisible()) await page.keyboard.press("Control+h");
    const panel = page.locator("#historySidebar");
    const filter = panel.getByPlaceholder("Search walkthroughs...");
    await filter.fill("missing term");
    await panel.getByText("No matching walkthroughs").waitFor();
    await filter.fill("#301");
    const guide = panel.locator(".ow-wt-card").filter({hasText:"Configure Parakeet"});
    await guide.click({button:"right"});
    await guide.getByRole("button", {name:"Agent Notes…"}).click();
    const notes = page.getByRole("dialog", {name:"Agent Notes"});
    await notes.getByLabel("Summary").fill("Overview");
    await notes.getByLabel(/Tags/).fill("local, guide");
    const text = notes.getByRole("textbox", {name:"Notes", exact:true});
    await text.fill("Private annotation");
    await check("walkthrough-notes", ".ow-reader-editor");
    await notes.getByRole("button", {name:"Save", exact:true}).click();
    await notes.waitFor({state:"hidden"});
    const badge = guide.getByRole("button", {name:"Agent Notes",exact:true});
    const tooltip = await badge.getAttribute("title");
    assert(tooltip.includes("Overview") && tooltip.includes("#local"));
    assert(!tooltip.includes("Private annotation"));
    await filter.fill("Private annotation");
    await guide.waitFor({state:"hidden"});
    await filter.fill("Overview local runtime");
    await badge.waitFor();
    await guide.getByRole("button", {name:"Walkthrough options"}).click();
    await guide.getByRole("button", {name:"Agent Notes…"}).click();
    assert.equal(await text.inputValue(), "Private annotation");
    assert.equal(await notes.getByLabel(/Tags/).inputValue(), "local, guide");
    await notes.getByRole("button", {name:"Clear…"}).click();
    await notes.getByRole("button", {name:"Clear Agent Notes"}).click();
    await notes.waitFor({state:"hidden"});
    await guide.waitFor({state:"hidden"});
    await filter.fill("push-to-talk runtime");
    await guide.waitFor();
    assert.equal(await badge.count(), 0);
    assert.deepEqual(errors, []);
    console.log("Title menu, Walkthrough library, narration search, screenshot zoom, defaults and agent notes passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--guided-roles")) {
    await page.keyboard.press("Control+,");
    await button("Run guided setup").click();
    const wizard = page.getByRole("dialog", {name:"Set up RustyWhisper"});
    const action = name => wizard.getByRole("button", {name, exact:typeof name === "string"});
    const next = () => wizard.locator(".ow-gs-footer").getByRole("button", {name:"Continue"}).click();
    const backend = () => page.evaluate(() => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1"))?.selectedBackend);
    const initial = await backend();
    await action(/^Host /).click();
    await action(/^Client /).click();
    await action(/^Host /).click();
    assert.equal(await backend(), initial);
    await action("Get started").click();
    const sharing = wizard.getByRole("switch", {name:/Share this computer/});
    await sharing.waitFor();
    assert.equal(await sharing.getAttribute("aria-checked"), "false");
    assert(await action("Create invite").isDisabled());
    await sharing.click();
    await action("Create invite").click();
    await action("Copy invite").waitFor();
    await check("guided-host", ".ow-gs-window");
    await action("End invite").click();
    await action("Create invite").waitFor();
    await sharing.click();
    await next();
    await wizard.getByText("How will you record?").waitFor();
    const languages = wizard.getByRole("combobox", {name:"Other languages"});
    await languages.selectOption("parakeet-v3");
    await languages.waitFor({state:"detached"});
    assert.equal(await backend(), "parakeet");
    await action("Back").click();
    await sharing.waitFor();
    assert.equal(await sharing.getAttribute("aria-checked"), "false");
    await action("Back").click();
    await action(/^Client /).click();
    await action("Get started").click();
    await wizard.getByText("Studio-GPU-Workstation", {exact:true}).waitFor();
    assert.notEqual(await backend(), "remote");
    await check("guided-connect", ".ow-gs-window");
    await wizard.getByLabel("Host address").fill("192.168.1.42:47821");
    await wizard.getByLabel("Pairing code").fill("123456");
    await action("Pair").click();
    await wizard.getByText("Dictation uses Studio-GPU-Workstation.").waitFor();
    assert.equal(await backend(), "remote");
    await next();
    await wizard.getByText("Which computer does each job?").waitFor();
    await wizard.getByText("AI cleanup and rewrites", {exact:true}).waitFor();
    await check("guided-host-ai", ".ow-gs-window");
    await next();
    await wizard.getByText("How will you record?").waitFor();
    await next();
    await wizard.getByRole("switch", {name:"Paste automatically"}).click();
    await action("Finish").click();
    const box = wizard.getByRole("textbox", {name:"Try dictation"});
    await box.waitFor();
    assert(await box.evaluate(el => el === document.activeElement));
    const say = text => page.evaluate(text => window.sendEvent("openwhisper://history-added",
      {source:"dictation", id:"guided", text, rawText:text, createdAt:new Date().toISOString()}), text);
    await say("A practice dictation.");
    await page.waitForFunction(() => document.querySelector(".ow-gs-trybox")?.value === "A practice dictation.");
    await box.fill("Keep this text");
    await say("A second attempt.");
    await page.waitForTimeout(500);
    assert.equal(await box.inputValue(), "Keep this text");
    await page.evaluate(() => window.sendEvent("overlay:state", {state:"Error", errorMessage:"Please try speaking again."}));
    await wizard.getByText("Please try speaking again.").waitFor();
    await check("guided-result", ".ow-gs-window");
    await action("Done").click();
    await wizard.waitFor({state:"hidden"});
    assert.deepEqual(errors, []);
    console.log("Guided role selection, explicit sharing, pairing, Host AI and practice dictation passed", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--desktop-preferences")) {
    const saved = (field, value) => page.waitForFunction(([field, value]) =>
      JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1"))?.[field] === value, [field, value]);
    const wizard = page.getByRole("dialog", {name:"Set up RustyWhisper"});
    await page.keyboard.press("Control+,");
    await button("Got it").first().click();
    await saved("whatsNewSeen", "2026-12-26");
    await page.waitForTimeout(850);
    assert(await wizard.isHidden(), "first-run invitation interrupted Settings");
    await page.locator(".ow-sd-footer").getByRole("button", { name:"Close" }).click();
    await wizard.getByRole("button", {name:"Get started", exact:true}).click();
    await saved("guidedSetupState", "started");
    await wizard.getByRole("button", {name:"Continue", exact:true}).click();
    await wizard.getByRole("button", {name:"Continue", exact:true}).click();
    await wizard.getByRole("button", {name:"Finish", exact:true}).click();
    await saved("guidedSetupState", "completed");
    await page.keyboard.press("Escape");
    await wizard.waitFor({state:"hidden"});
    await page.getByRole("menuitem", {name:"Help", exact:true}).click();
    await page.getByRole("menuitem", {name:/What's New/}).click();
    await page.getByRole("dialog", {name:/What's New/}).waitFor();
    await page.keyboard.press("Escape");
    await tab("Walkthrough");
    await page.locator(".ow-wt-review").waitFor();
    await button("Close walkthrough storyboard").click();
    await saved("walkthroughClosed", "wt-301");
    await page.reload();
    await page.locator(".ow-recent-row").first().waitFor();
    await page.locator(".ow-recent-row").filter({hasText:"Configure Parakeet"}).click();
    await page.locator(".ow-wt-review").waitFor();
    await button("Start Walkthrough").click();
    await saved("walkthroughIntroSeen", true);
    await button("Finish Walkthrough").click();
    await page.locator(".ow-wt-review").waitFor();
    assert.equal(await page.locator(".ow-wt-new-badge").innerText(), "?");
    assert.deepEqual(errors, []);
    console.log("Setup, release notes and Walkthrough preferences passed at", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--desktop-layout")) {
    const restored = async (keys, mode, selector) => {
      await page.keyboard.press(keys);
      await page.locator(selector).first().waitFor();
      await page.waitForFunction(mode => JSON.parse(localStorage.getItem("openwhisper.ui.mock.settings.v1"))?.desktopMode === mode, mode);
      await page.reload();
      await page.locator(selector).first().waitFor();
    };
    await restored("Control+Shift+c", "compact", ".ow-compact-view");
    await page.evaluate(() => sessionStorage.setItem("openwhisper.ui.mock.updateError", "The new installation failed its health check."));
    await page.reload();
    await page.locator(".ow-compact-view").waitFor();
    const rollback = page.locator(".ow-shell__banners");
    await rollback.getByText("Previous update failed and was rolled back").waitFor();
    await rollback.getByRole("button", {name: "Dismiss"}).click();
    await rollback.waitFor({state:"hidden"});
    await restored("Control+Shift+c", "normal", ".ow-qr-stage");
    const savedLayout = mode => page.evaluate(mode => {
      window.sendEvent("openwhisper://settings-updated", {desktopMode:mode});
      window.sendEvent("window:control", {action:"set_" + mode + "_mode", saved:true});
    }, mode);
    await savedLayout("compact");
    await page.locator(".ow-compact-view").waitFor();
    await savedLayout("normal");
    await page.locator(".ow-qr-stage").first().waitFor();
    await restored("Control+Shift+h", "host", ".ow-mode-rail--host");
    await page.evaluate(() => window.sendEvent("window:control", {action:"set_compact_mode"}));
    await page.waitForFunction(() => document.querySelector(".ow-mode-rail--host"));
    await restored("Control+Shift+h", "normal", ".ow-qr-stage");
    const tray = destination => page.evaluate(destination =>
      window.sendEvent("openwhisper://navigate", {destination}), destination);
    await tray("toggle_host_mode");
    await page.locator(".ow-mode-rail--host").first().waitFor();
    await tray("toggle_host_mode");
    await page.locator(".ow-qr-stage").first().waitFor();
    await tray("stats");
    const stats = page.getByRole("dialog", {name:"Stats",exact:true});
    for (const key of ["Enter", "NumpadEnter"]) {
      const close = stats.getByRole("button", {name:"Close",exact:true});
      await close.waitFor();
      assert(await close.evaluate(button => document.activeElement === button));
      await page.keyboard.press(key);
      await stats.waitFor({state:"hidden"});
      await tray("stats");
    }
    const resetCounts = stats.getByRole("button", {name:"Reset stats…",exact:true});
    await resetCounts.press("Enter");
    const keep = stats.getByRole("button", {name:"Cancel",exact:true});
    await keep.waitFor();
    assert(await keep.evaluate(button => document.activeElement === button));
    await page.keyboard.press("Escape");
    await resetCounts.waitFor();
    await stats.getByRole("radio", {name:"Hosting"}).click();
    await stats.getByRole("region", {name:"Live host status"}).waitFor();
    await stats.getByRole("heading", {name:"Client performance & storage"}).waitFor();
    await stats.getByRole("button", {name:/Laptop.*decode/}).waitFor();
    const jump = stats.getByLabel("Go to Stats section");
    await jump.selectOption({label:"The last year"});
    await page.waitForFunction(() => document.querySelector(".ow-stats-dialog__body")?.scrollTop > 0);
    const year = stats.getByRole("img", {name:"Activity, a square per day"});
    assert.match(await year.getAttribute("aria-description"), /active days.*Busiest/);
    await jump.selectOption({label:"Overview"});
    await page.waitForFunction(() => document.querySelector(".ow-stats-dialog__body")?.scrollTop === 0);
    const primary = stats.getByRole("switch", {name:"Primarily use this computer as a host"});
    assert.equal(await primary.getAttribute("aria-checked"), "false");
    await primary.click();
    await page.locator(".ow-mode-rail--host").first().waitFor();
    assert.equal(await primary.getAttribute("aria-checked"), "true");
    await check("hosting-stats", ".ow-stats-dialog");
    await primary.click();
    await page.locator(".ow-qr-stage").first().waitFor();
    await stats.getByRole("button", {name:/Transcription.*Open Host Mode dashboard/}).click();
    await page.locator(".ow-mode-rail--host").first().waitFor();
    await tray("toggle_host_mode");
    await page.locator(".ow-qr-stage").first().waitFor();
    await tray("stats");
    await stats.getByRole("button", {name:/Open Past Meetings/}).press("Enter");
    await button("Past Meetings actions").waitFor();
    await tray("stats");
    await stats.getByRole("button", {name:/Open History for uploaded files/}).press("Space");
    const historyCard = page.locator(".ow-hist-card").filter({has:page.locator(".ow-hist-card__play")}).first();
    await historyCard.getByRole("button", {name:"Play", exact:true}).click();
    await historyCard.getByRole("progressbar", {name:"Recording playback"}).waitFor();
    await historyCard.locator(".ow-hist-card__text").click();
    const detail = page.locator(".ow-entry-modal");
    await detail.getByRole("progressbar").waitFor();
    await detail.getByRole("button", {name:"Stop", exact:true}).click();
    await page.getByRole("progressbar", {name:"Recording playback"}).waitFor({state:"hidden"});
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+h");
    await tray("updates");
    const updates = page.getByRole("dialog", {name:"Software updates"});
    await updates.waitFor();
    await updates.getByRole("button", {name:"Close update dialog"}).click();
    await updates.waitFor({state:"hidden"});
    const editor = page.locator(".ow-scratchpad__editor");
    const open = async () => {
      await page.getByRole("menuitem", {name:"View", exact:true}).click();
      await page.getByRole("menuitem", {name:/Scratchpad/}).click();
      await editor.waitFor();
    };
    await open();
    await editor.fill("🎤 Hello SECOND SENTENCE.");
    await editor.evaluate(el => el.setSelectionRange(9, el.value.length));
    await page.getByRole("button", {name:"Transform", exact:true}).click();
    await page.getByRole("menuitem", {name:"Fix Sentence Case"}).click();
    assert.equal(await editor.inputValue(), "🎤 Hello Second sentence.");
    await page.reload();
    await open();
    assert.equal(await editor.inputValue(), "🎤 Hello Second sentence.");
    await page.locator(".ow-scratchpad").getByRole("button", {name:"Clear",exact:true}).click();
    await page.reload();
    await open();
    assert.equal(await editor.inputValue(), "");
    assert.deepEqual(errors, []);
    console.log("Desktop layouts, Scratchpad selection, reload and clear passed at", width, height, scale);
    await page.close();
    return;
  }

  if (process.argv.includes("--busy-quit")) {
    await page.keyboard.press("Control+,");
    const settings = page.locator(".ow-sd-window");
    await settings.waitFor();
    for (let i = 0; i < 40; i++) {
      await page.keyboard.press(i < 20 ? "Tab" : "Shift+Tab");
      assert(await page.evaluate(() => document.activeElement === document.body || !!document.activeElement.closest(".ow-sd-window")),
        "Tab reached the page behind Settings");
    }
    const prompt = page.getByRole("dialog", {name:"Quit RustyWhisper?"});
    const keep = prompt.getByRole("button", {name:"Keep working"});
    for (const key of ["Escape", "Enter"]) {
      await page.evaluate(requestId => window.sendEvent("consent:request", {
        requestId, kind:"quit_busy", title:"Quit RustyWhisper?",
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
    await page.keyboard.press("Escape");
    await settings.waitFor({state:"hidden"});
    await tab("Walkthrough");
    await page.locator(".ow-wt-review").waitFor();
    for (const inLibrary of [false, true]) {
      if (inLibrary) await button("Open library").click();
      const review = inLibrary ? page.getByRole("dialog", {name:"Walkthrough Library"}) :
        page.locator("#walkthroughStagePane");
      await review.getByText("As spoken", {exact:true}).last().click();
      const tail = review.getByLabel("After the last screenshot");
      await tail.fill("Keep this edit.");
      if (!inLibrary) {
        await page.keyboard.press("Control+Shift+c");
        await page.keyboard.press("Control+Shift+h");
        await page.evaluate(() => window.sendEvent("openwhisper://navigate", {destination:"history"}));
      }
      await page.evaluate(requestId => window.sendEvent("consent:request", {
        requestId, kind:"quit_busy", title:"Quit RustyWhisper?",
        destination:"unsaved Walkthrough edits",
        detail:"Quitting now will discard your unsaved Walkthrough edits.",
        allowLabel:"Quit anyway", denyLabel:"Keep working",
      }), "quit-review-" + inLibrary);
      await keep.waitFor();
      await page.keyboard.press("Escape");
      await prompt.waitFor({state:"hidden"});
      assert.equal(await tail.inputValue(), "Keep this edit.");
      assert.equal(await page.getByRole("dialog", {name:"Discard unsaved changes?"}).count(), 0);
      await review.getByRole("button", {name:"Discard", exact:true}).click();
    }
    assert.deepEqual(errors, []);
    console.log("Confirmed safe Quit over Settings and Walkthrough reviews", width, height, scale, deviceScaleFactor);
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
    const calendar = page.getByRole("group", { name: "Backup calendar" });
    const monthTitle = calendar.getByTitle("Choose a month or year (M)");
    const originalMonth = await monthTitle.innerText();
    await monthTitle.click();
    const picker = calendar.getByRole("dialog", {name:"Choose a month"});
    await picker.waitFor();
    await page.keyboard.press("y");
    await picker.getByRole("button", {name:"Older years"}).waitFor();
    await page.keyboard.press("Escape");
    await picker.getByRole("button", {name:"Previous year"}).waitFor();
    await page.keyboard.press("Escape");
    await picker.waitFor({state:"hidden"});
    await page.keyboard.press("m");
    await picker.waitFor();
    await page.keyboard.press("PageDown");
    await page.keyboard.press("Enter");
    await picker.waitFor({state:"hidden"});
    assert.notEqual(await monthTitle.innerText(), originalMonth);
    await page.keyboard.press("t");
    assert.equal(await monthTitle.innerText(), originalMonth);
    await calendar.getByRole("button", {name:"Next month"}).click();
    assert.notEqual(await monthTitle.innerText(), originalMonth);
    await calendar.getByRole("button", {name:"Today", exact:true}).click();
    assert.equal(await monthTitle.innerText(), originalMonth);
    await check("backup-calendar", ".ow-sd-scroll");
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
    await open("host_mode");
    const locations = page.locator(".ow-host-locations");
    await locations.getByText("Upload staging & exports", {exact:true}).waitFor();
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        writeText: async text => { window.copiedPreview = text; }
      }});
    });
    await locations.getByRole("button", {name:"Copy path for Upload staging & exports"}).click();
    assert.equal(await page.evaluate(() => window.copiedPreview), "D:\\OpenWhisper\\remote_records");
    await page.evaluate(() => { delete navigator.clipboard; delete window.copiedPreview; });
    const openDb = locations.getByRole("button", {name:"Open folder for History & meeting database"});
    const requests = await openDb.evaluate(button => {
      const calls = [];
      window.__TAURI_INTERNALS__ = { invoke: async (command, args) => { calls.push({command, args}); } };
      try { button.click(); } finally { delete window.__TAURI_INTERNALS__; }
      return calls;
    });
    assert.deepEqual(requests, [{command:"open_host_folder",args:{path:"D:\\OpenWhisper\\openwhisper.db"}}]);
    const clean = locations.getByRole("button", {name:"Clean temporary"});
    const confirm = page.getByRole("dialog", {name:"Clean temporary transfers?"});
    await clean.click();
    await confirm.getByRole("button", {name:"Cancel"}).click();
    await locations.getByText("2 folders · 5.0 MB").waitFor();
    await clean.click();
    await check("host-temporary", ".ow-modal-backdrop");
    await confirm.getByRole("button", {name:"Discard temporary transfers"}).click();
    await locations.getByText("Cleaned 2 temporary folders (5.0 MB freed).").waitFor();
    assert(await clean.isDisabled());
    await locations.getByText("0 folders · 0 B").waitFor();
    await check("host-locations", ".ow-sd-scroll");
    assert.deepEqual(errors, []);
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

  if (process.argv.includes("--mode-rail")) {
    const mode = name => page.getByRole("tab", {name, exact:true});
    const meeting = mode("Meeting Mode"), quick = mode("Quick Record"), walk = mode("Walkthrough");
    await page.keyboard.press("Control+Shift+h");
    await page.locator(".ow-mode-rail--host").waitFor();
    assert.equal(await page.locator('[role=tab][aria-selected=true]').count(), 0);
    assert(await quick.locator("span").isHidden());
    await check("host-rail", ".ow-tabbed-content");
    await page.locator("#hostHistoryStrip button").click({trial:true});
    await tab("Meeting Mode");
    assert.equal(await meeting.getAttribute("aria-selected"), "true");
    const before = await meeting.boundingBox();
    await button("Start Meeting").click();
    await prepareFirstMeeting();
    await button("Pause").waitFor();
    await page.waitForFunction(() => {
      const clock = document.querySelector("#mode-meeting .ow-mode-clock");
      return clock && clock.textContent !== "00:00" && clock.textContent === document.querySelector(".ow-mtg-clock")?.textContent;
    });
    assert.deepEqual(await meeting.boundingBox(), before);
    assert(await walk.isDisabled());
    await tab("Quick Record");
    await meeting.locator(".ow-status-dot--danger").waitFor();
    await check("meeting-rail", ".ow-mode-rail");
    await quick.press("ArrowDown");
    await button("Pause").click();
    const paused = meeting.locator(".ow-status-dot--paused");
    await paused.waitFor();
    const caption = await meeting.getAttribute("aria-description");
    assert.match(caption, /^Paused \d\d:\d\d$/);
    await page.waitForTimeout(1150);
    assert.equal(await meeting.getAttribute("aria-description"), caption);
    await button("Resume").click();
    await meeting.locator(".ow-status-dot--danger").waitFor();
    await button("End").click();
    await meeting.locator(".ow-status-dot").waitFor({state:"detached"});
    assert(await walk.isEnabled());
    await tab("Walkthrough");
    await button("Start Walkthrough").click();
    await walk.locator(".ow-status-dot--danger").waitFor();
    await tab("Quick Record");
    assert.equal(await quick.locator(".ow-status-dot").count(), 0);
    assert(await walk.locator(".ow-status-dot--danger").isVisible());
    assert(await button(/Start Recording/).isDisabled());
    await tab("Meeting Mode");
    assert(await button("Start Meeting").isDisabled());
    assert.deepEqual(errors, []);
    console.log("Mode rail recording, pause, navigation and host view passed at", width);
    await page.close();
    return;
  }

  if (process.argv.includes("--walkthrough-writing")) {
    await tab("Walkthrough");
    await page.locator(".ow-wt-review").waitFor();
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
    const preview = card.locator("div.ow-sd-code-box");
    const address = card.getByLabel("Local MCP address");
    const url = await address.innerText();
    assert.equal(url, "http://127.0.0.1:8767/mcp");
    for (const [label, copyLabel, prefix] of [
      ["Claude Code", "Copy Claude Code command", "claude mcp add"],
      ["Setup prompt", "Copy setup prompt", "Register RustyWhisper"],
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
    await button("Copy a curl example").click();
    assert.equal(await page.evaluate(() => window.lastSetup),
      'curl -N -H "Authorization: Bearer preview-access-token" http://127.0.0.1:8767/v1/events');
    await card.getByText("Endpoints", {exact: true}).click();
    const endpoints = card.locator(".ow-mcp-endpoint");
    assert.equal(await endpoints.count(), 11);
    await endpoints.filter({hasText: "GET /v1/live/state"}).click();
    assert.equal(await page.evaluate(() => window.lastSetup), "http://127.0.0.1:8767/v1/live/state");
    await card.getByText("Set up the channel", {exact: true}).click();
    await button("Copy .mcp.json entry").click();
    const launch = await page.evaluate(() => window.lastSetup);
    assert(!launch.includes("preview-access-token"));
    assert.deepEqual(JSON.parse(launch).mcpServers.openwhisper.args, ["--channel"]);
    await button("Copy command").click();
    assert.equal(await page.evaluate(() => window.lastSetup), "claude --dangerously-load-development-channels server:openwhisper");
    await check("mcp-live", ".ow-sd-scroll");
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
    const confirm = page.getByRole("dialog", {name:"Start the local MCP server?"});
    await confirm.getByText(/127.0.0.1:9887/).waitFor();
    await confirm.getByRole("button",{name:"Start server"}).click();
    await preview.filter({ hasText: "127.0.0.1:9887/mcp" }).waitFor();
    await button("Copy ChatGPT config").click();
    assert((await page.evaluate(() => window.lastSetup)).includes("127.0.0.1:9887/mcp"));
    assert(!(await card.innerText()).includes("preview-access-token"));
    const readPrefs = page.getByRole("switch", { name: "Read app preferences" });
    const preferences = page.locator(".ow-mcp-prefs");
    await preferences.locator("summary").first().click();
    const allowAll = preferences.getByRole("button", {name: "Allow all", exact:true});
    assert(await allowAll.isDisabled());
    await readPrefs.click();
    await preferences.locator("summary").filter({hasText:/^Appearance/}).click();
    const allAppearance = preferences.getByLabel("Allow all Appearance");
    const theme = preferences.getByLabel("Allow agent changes to Color theme");
    await theme.check();
    assert(await allAppearance.evaluate(el => el.indeterminate));
    await allAppearance.check();
    assert(await theme.isChecked());
    await allAppearance.uncheck();
    assert(!(await theme.isChecked()));
    await allowAll.click();
    await preferences.getByText("Preference changes · 62 allowed").waitFor();
    await readPrefs.click();
    assert(await theme.isDisabled());
    await readPrefs.click();
    assert(await theme.isChecked());
    await preferences.getByRole("button", {name: "Clear all", exact:true}).click();
    await preferences.getByText("Preference changes · 0 allowed").waitFor();
    await readPrefs.click();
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
    await modal.getByRole("button", { name: "Export…" }).click();
    const exporter = page.getByRole("dialog", { name: "Export transcripts" });
    const scope = name => exporter.getByRole("radio", {name});
    const flag = name => exporter.getByRole("checkbox", {name});
    const preview = exporter.locator(".ow-export-preview");
    assert(await scope("Selected transcriptions").isChecked());
    assert(await flag("Include cleaned transcript").isChecked());
    assert(await flag("Include raw transcript").isChecked());
    assert((await preview.textContent()).includes(rawVersion));
    await scope("All history").check();
    await flag("Only entries with saved audio").check();
    await flag("Date range").check();
    await exporter.getByLabel("To", {exact:true}).fill("1999-01-01");
    assert(await exporter.getByRole("button", {name:"Copy Output"}).isDisabled());
    await scope("Selected transcriptions").check();
    const search = exporter.getByRole("searchbox", {name:"Search transcriptions"});
    await search.fill("RELEASE NOTES");
    await exporter.getByRole("button", {name:"Select all"}).click();
    await exporter.getByText(/^2 of \d+ selected$/).waitFor();
    assert((await preview.textContent()).includes("Travel-Laptop"));
    await exporter.getByRole("button", {name:"Clear selection"}).click();
    await exporter.getByText(/^1 of \d+ selected$/).waitFor();
    await search.fill("");
    await flag("Include cleaned transcript").uncheck();
    assert(!(await preview.textContent()).includes(aiVersion));
    await flag("Include raw transcript").uncheck();
    assert(!(await preview.textContent()).includes(rawVersion));
    await exporter.getByText("Plain Text", {exact:true}).click();
    assert((await preview.textContent()).includes(aiVersion));
    assert((await preview.textContent()).includes(rawVersion));
    await exporter.getByText("JSON", {exact:true}).click();
    await exporter.getByText(/JSON includes all saved/).waitFor();
    assert.equal(await exporter.getByText("Transcript Version", {exact:true}).count(), 0);
    await exporter.getByRole("button", {name:"Copy Output"}).click();
    const envelope = JSON.parse(await page.evaluate(() => window.copiedPreview));
    assert.equal(envelope.format_version, 1);
    assert.equal(envelope.entries.length, 1);
    const saved = envelope.entries[0];
    assert.equal(saved.text, aiVersion);
    assert.equal(saved.rawText, rawVersion);
    await flag("One file per entry").check();
    const pendingDownload = page.waitForEvent("download");
    await exporter.getByRole("button", {name:/Download .*\.json/}).click();
    const download = await pendingDownload;
    assert.match(download.suggestedFilename(), /^\d{8}_\d{6}_.+\.json$/);
    assert.deepEqual(JSON.parse(require("node:fs").readFileSync(await download.path(), "utf8")), saved);
    await exporter.waitFor({state:"hidden"});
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
    const local = page.locator(".ow-hist-card", {hasText:"Tauri v2 IPC architecture review"});
    const peer = page.locator(".ow-hist-card", {hasText:"Release notes draft for 0.2"});
    await peer.waitFor();
    assert.equal(await peer.getByRole("button", {name:"Agent Notes"}).count(), 0);
    await local.getByRole("button", {name:"Agent Notes"}).click();
    const agent = page.getByRole("dialog", {name:"Agent Notes",exact:true});
    const note = agent.getByRole("textbox", {name:"Notes",exact:true});
    assert.match(await note.inputValue(), /Key invariant/);
    await agent.getByLabel("Summary").fill("Design proposal");
    await agent.getByLabel(/Tags/).fill("IPC, approved");
    await note.fill("Follow up");
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        writeText: async text => { window.copiedPreview = text; }
      }});
    });
    await agent.getByRole("button", {name:"Copy ID"}).click();
    assert.equal(await page.evaluate(() => window.copiedPreview), "hist-101");
    await agent.getByRole("button", {name:"Copy Notes"}).click();
    assert.equal(await page.evaluate(() => window.copiedPreview), "Design proposal\n\nTags: IPC, approved\n\nFollow up");
    await page.evaluate(() => { delete navigator.clipboard; delete window.copiedPreview; });
    await check("history-agent-notes", ".ow-reader-editor");
    await agent.getByRole("button", {name:"Save",exact:true}).click();
    await agent.waitFor({state:"hidden"});
    const filter = page.getByPlaceholder("Search history...");
    const badge = local.getByRole("button", {name:"Agent Notes",exact:true});
    const tooltip = await badge.getAttribute("title");
    assert(tooltip.includes("Design proposal") && tooltip.includes("#approved"));
    assert(!tooltip.includes("Follow up"));
    for (const term of ["Design proposal", "approved", "#dict101"]) {
      await filter.fill("Follow up");
      await local.waitFor({state:"hidden"});
      await filter.fill(term);
      await badge.waitFor();
    }
    await filter.fill("");
    await peer.waitFor();
    await local.click();
    await page.locator(".ow-entry-modal").getByRole("button", {name:"Agent Notes"}).click();
    assert.equal(await note.inputValue(), "Follow up");
    await page.keyboard.press("Escape");
    await agent.waitFor({state:"hidden"});
    await page.locator(".ow-entry-modal__footer").getByRole("button", {name:"Expand"}).click();
    await page.locator(".ow-viewer-dialog").getByRole("button", {name:"Agent Notes"}).click();
    assert.equal(await agent.getByLabel("Summary").inputValue(), "Design proposal");
    await agent.getByRole("button", {name:"Clear…"}).click();
    await agent.getByRole("button", {name:"Clear Agent Notes"}).click();
    await agent.waitFor({state:"hidden"});
    await button("Close viewer").click();
    await local.getByText("✦ Note").waitFor({state:"detached"});
    await local.click({button:"right"});
    assert.equal(await note.inputValue(), "");
    await agent.getByRole("button", {name:"Cancel"}).click();
    assert.match(await local.innerText(), /Tauri shell/);
    await check("history-saved");
    await page.close();
    console.log("History versions and private Agent Notes passed at", width, height, scale, deviceScaleFactor);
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
    await page.getByRole("radio", {name:/RustyWhisper/}).click();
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
    // Hold the mock report open across the tab switches. Otherwise a busy
    // runner can finish the report before the background button is clicked.
    await pausePreview();
    await button("End").click();
    const panel = page.getByRole("region", {name:"Meeting progress"});
    await panel.getByText("Step 1 of 6").waitFor();
    assert(await button("Start Meeting").isDisabled());
    assert.equal(await button("End").count(), 0);
    assert.equal(await button("Continue in the background").count(), 0);
    await page.clock.fastForward(700);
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
      await page.clock.fastForward(1800);
      assert(await button("End").isVisible(), "Background completion must leave the new meeting on screen");
      await button("End").click();
    }
    await resumePreview();
    await button("Close meeting wrap-up").waitFor();
    assert.equal(await page.locator(".ow-mtg-step-row").count(), 6);
    assert.equal(await page.locator(".ow-mtg-step-row[data-status=skipped]").count(), width === 1216 ? 4 : 3);
    await check("meeting-finished", "#meetingStagePane");
    await page.evaluate(() => {
      Object.defineProperty(navigator, "clipboard", {configurable:true, value:{
        writeText: async text => { window.copiedMeeting = text; }
      }});
    });
    await button("Copy transcript").click();
    const copied = await page.evaluate(() => window.copiedMeeting);
    assert.match(copied, /\d{4}-\d\d-\d\d \d\d:\d\d/);
    assert.match(copied, /\[00:00:00\] You: Listening to microphone/);
    for (const words of savedNotes) assert(!copied.includes(words));
    await page.evaluate(() => { delete navigator.clipboard; delete window.copiedMeeting; });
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
    if (width !== 1216) {
      const panel = page.locator("#historySidebar");
      if (!await panel.isVisible()) await page.keyboard.press("Control+h");
      const filter = panel.getByPlaceholder("Search meetings...");
      const card = panel.locator(".ow-mtg-card", {hasText:"Edited team meeting"});
      const badge = card.getByRole("button", {name:"Agent Notes",exact:true});
      const tooltip = await badge.getAttribute("title");
      assert(tooltip.includes("Next steps") && tooltip.includes("#schedule"));
      assert(!tooltip.includes("Internal note"));
      await filter.fill("Internal note for the agent");
      await card.waitFor({state:"hidden"});
      await filter.fill("Next steps");
      await card.waitFor();
      await filter.fill("schedule");
      await badge.click();
      const agent = page.getByRole("dialog", {name:"Agent Notes",exact:true});
      assert.equal(await agent.getByLabel("Summary").inputValue(), "Next steps");
      await agent.getByRole("button", {name:"Clear…"}).click();
      await agent.getByRole("button", {name:"Clear Agent Notes"}).click();
      await agent.waitFor({state:"hidden"});
      await card.waitFor({state:"hidden"});
      await filter.fill("");
      await card.getByRole("button", {name:"Add Agent Note"}).waitFor();
    }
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
    await page.getByText(/Your Max setting runs at High here/).waitFor();
    assert.equal(await field("Final report").inputValue(), "high");
    await field("Agent").selectOption("claude_code");
    await field("Final report").locator('option[value="max"]').waitFor({state:"attached"});
    assert.equal(await field("Final report").inputValue(), "max");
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
  await exerciseUploads();

  await tab("Walkthrough");
  await button("Close walkthrough storyboard").click();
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
  await archive.getByRole("radio", {name:"All past meetings"}).waitFor();
  assert(await archive.getByRole("radio", {name:"All past meetings"}).isChecked());
  await archive.getByLabel("Only meetings with a transcript").check();
  await archive.getByLabel("Date range").check();
  await archive.getByLabel("To", {exact:true}).fill("2001-01-01");
  assert(await archive.getByRole("button", {name:"Export 0…"}).isDisabled());
  await archive.getByRole("radio", {name:"Selected meetings"}).check();
  const meetingChoice = archive.getByRole("checkbox", {name:/Desktop Shell & Theme Parity Review/});
  await meetingChoice.check();
  const searchMeetings = archive.getByRole("searchbox", {name:"Search meetings"});
  await searchMeetings.fill("does-not-exist");
  assert(await archive.getByRole("button", {name:"Clear selection"}).isDisabled());
  await searchMeetings.fill("theme parity");
  assert(await meetingChoice.isChecked());
  await archive.getByRole("combobox", {name:"Save as"}).selectOption("zip");
  await archive.getByRole("button", {name:"Clear selection"}).click();
  assert.equal(await archive.getByRole("button", {name:"Export 0 to ZIP"}).isDisabled(), true);
  await archive.getByRole("button", {name:"Select all"}).click();
  await archive.getByLabel("Include transcript").uncheck();
  const archiveFormat = archive.getByRole("combobox", {name:"Meeting export format"});
  await archiveFormat.selectOption("json");
  assert(await archive.getByLabel("Include transcript").isDisabled());
  await archiveFormat.selectOption("md");
  assert(!(await archive.getByLabel("Include transcript").isChecked()));
  await archiveFormat.selectOption("json");
  if (screenshots) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
  await check("meeting-archive");
  await archive.getByRole("button", {name:"Export 1 to ZIP"}).click();
  await page.getByRole("dialog", {name:"Meetings exported"}).getByRole("button", {name:"Done"}).click();
  for (const [name, title] of [
    ["Clear past meetings", "Clear past meetings?"],
    ["Clear meetings + recordings", "Clear past meetings and recordings?"],
  ]) {
    await button("Past Meetings actions").click();
    await page.getByRole("menuitem", {name, exact:true}).click();
    const prompt = page.getByRole("dialog", {name:title, exact:true});
    await prompt.getByText(/outside the current search/).waitFor();
    await prompt.getByRole("button", {name:"Cancel"}).click();
  }
  const savedMeeting = page.locator(".ow-sidebar [title='Delete meeting']").first();
  await savedMeeting.click();
  const meetingDelete = page.getByRole("dialog", {name:/Delete (meeting|from Studio PC)\?/});
  await meetingDelete.getByRole("button", {name:"Cancel"}).click();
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
  await page.getByRole("radio", { name: /RustyWhisper/ }).click();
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
  // Calendar milestones share the badge style with device labels.
  const locations = page.locator(".ow-agenda-card .ow-record-origin")
    .filter({hasText: /^(On |Also on |From )/});
  await where.selectOption("host");
  await page.locator(".ow-agenda-card", {hasText:"Friday planning"}).waitFor();
  assert.ok(await locations.filter({hasText: /^On /}).count() > 0);
  await check("paired-calendar");
  await where.selectOption("from:travel-01");
  await check("hosted-calendar");
  await where.selectOption("local");
  assert.equal(await locations.count(), 0);
  assert.equal(await page.locator(".ow-agenda-card", {hasText:"Friday planning"}).count(), 0);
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
        const review = page.getByRole("switch", { name: /Review uncertain insights at the end/ });
        await review.click();
        const consent = page.getByRole("alertdialog", {name:"Enable insight review?"});
        await consent.waitFor();
        const cancel = consent.getByRole("button", {name:"Cancel"});
        assert(await cancel.evaluate(b => b === document.activeElement));
        await page.keyboard.press("Escape");
        await consent.waitFor({state:"hidden"});
        assert.equal(await review.getAttribute("aria-checked"), "false");
        await review.click();
        await consent.getByRole("button", {name:"Enable review"}).click();
        await consent.waitFor({state:"hidden"});
        assert.equal(await review.getAttribute("aria-checked"), "true");
        await review.click();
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
        const editor = page.getByRole("dialog", {name: "Custom cleanup prompt"});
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
        assert.match(await page.getByPlaceholder(/path.to.archive/).inputValue(), /RustyWhisper-backup\.owbackup$/);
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
        const pairing = page.getByRole("dialog").filter({hasText: "Connect two of your computers"}).last();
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
        await paired.getByRole("button", {name:"Forget computer", exact:true}).click();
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
        await page.getByRole("switch", {name:"Primarily use this computer as a host"}).waitFor();
        await button("View host stats").waitFor();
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
      if (title.toLowerCase() === "fast judgments") {
        const route = page.getByRole("radiogroup", { name: "Run fast judgments on" });
        await route.getByRole("radio", { name: "Your text model" }).click();
        const models = page.getByRole("radiogroup", { name: "Text model that answers fast judgments" });
        const cleanup = models.getByRole("radio", { name: /AI cleanup model/ });
        await cleanup.click();
        await models.locator('[aria-checked="true"]').filter({ hasText: "AI cleanup model" }).waitFor();
        await button("Test").click();
        await page.getByText(/Preview sends no requests/).waitFor();
        await check("fast-judge", ".ow-sd-scroll");
        await route.getByRole("radio", { name: /TypeSafe/ }).click();
        await page.getByText(/Preview sends no requests/).waitFor({ state: "hidden" });
        await route.getByRole("radio", { name: "Your text model" }).click();
        await models.locator('[aria-checked="true"]').filter({ hasText: "AI cleanup model" }).waitFor();
        console.log("Fast judgments model selection and test passed", width, height);
      }
      if (title === "Dictionary") {
        await button("Prioritize RustyWhisper").click();
        await page.waitForSelector('[aria-label="Prioritize RustyWhisper"][aria-pressed="true"]');
        await check("dictionary", ".ow-sd-scroll");
        await button("Undo Soren").click();
        await page.getByText(/1 new word\. Undo/).waitFor();
        await button("Keep all").click();
        await button("Delete Ksenia").waitFor();
        assert.equal(await button("Undo Soren").count(), 0);
        assert.equal(await button("Keep all").count(), 0);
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
      if (title === "Learned rules") {
        const enable = page.getByRole("button", { name: /^Turn on \(/ });
        if (await enable.isVisible()) await enable.click();
        const draft = page.getByLabel("New rule instruction", {exact:true});
        await draft.fill("please");
        await button("Dictate").click();
        await button("Discard take").waitFor();
        await check("rule-recording", ".ow-sd-scroll", false);
        await page.keyboard.press("Escape");
        await button("Dictate").waitFor();
        assert.equal(await draft.inputValue(), "please");
        await button("Dictate").click();
        await button("Discard take").waitFor();
        await button("Stop").click();
        const review = page.getByRole("dialog", { name: "Review your new rule" });
        await review.waitFor();
        await review.getByText(/You said/).waitFor();
        if (await review.getByRole("button", { name: "Use as transcribed" }).isVisible()) {
          await button("Use as transcribed").click();
          assert.equal(await review.getByLabel("Rule instruction").inputValue(), "please capitalize Kubernetes");
          await button("Use polished").click();
          assert.equal(await review.getByLabel("Rule instruction").inputValue(), "Capitalize Kubernetes.");
        } else await review.getByText(/AI polish unavailable/).waitFor();
        await review.getByRole("button", { name:"Cancel" }).click();
        assert.equal(await draft.inputValue(), "please capitalize Kubernetes");
        await draft.press("Enter");
        await review.getByText(/You typed/).waitFor();
        await review.getByLabel("Rule instruction").fill("Always capitalize Kubernetes.");
        await button("Save rule").click();
        const remove = button("Delete rule Always capitalize Kubernetes.");
        await remove.waitFor();
        await draft.fill("always CAPITALIZE Kubernetes.");
        await button("Add rule").click();
        await page.getByText("That rule already exists.", {exact:true}).waitFor();
        await draft.clear();
        await remove.click();
        await remove.waitFor({state:"hidden"});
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
        await page.getByRole("button", {name:/my calendar link 2/}).waitFor();
        await picker.selectOption("clipboard");
        assert.equal(await allow.getAttribute("aria-checked"), "false");
        const trigger = page.getByLabel("Spoken trigger");
        await trigger.fill("MY CALENDAR LINK!");
        await page.getByText("Another snippet uses this trigger.").waitFor();
        assert(await button("Save snippet").isDisabled());
        await button("New snippet").click();
        await button("Keep editing").click();
        assert.equal(await text.inputValue(), "{{clipboard}}");
        await trigger.fill("");
        await page.locator(".ow-sd-footer").getByRole("button", { name: "Close" }).click();
        await button("Keep editing").click();
        await button("New snippet").click();
        await button("Discard changes").click();
        assert.equal(await text.inputValue(), "");
        await check("snippet-discard", ".ow-sd-scroll", false);
        await page.getByRole("switch", { name: "Expand snippets as you dictate" }).click();
      }
      if (title === "Apps & styles") {
        await check("styles", ".ow-sd-scroll");
        const appName = page.getByLabel("App or website", {exact:true});
        const appCategory = page.getByLabel("Writing style", {exact:true});
        const appTone = page.getByLabel("Tone for this app", {exact:true});
        const card = page.locator(".ow-tile").filter({has:appName});
        await appName.fill("Trail Log");
        await appCategory.selectOption("personal");
        assert.equal(await appTone.inputValue(), "inherit");
        await card.getByRole("button", {name:"Add",exact:true}).click();
        await button("Edit style for Trail Log").click();
        assert.equal(await appCategory.inputValue(), "personal");
        await appTone.selectOption("very_casual");
        await button("Update").click();
        await button("Remove Trail Log").click();
        await button("Remove Trail Log").waitFor({state:"hidden"});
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
  const consent = page.getByRole("dialog", {name:"Start the local MCP server?"});
  await consent.getByRole("button", {name:"Cancel"}).click();
  assert(await hostCopy.isDisabled());
  await hostMcp.getByRole("button", {name:"Turn on"}).click();
  await consent.getByRole("button", {name:"Start server"}).click();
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
    if (process.argv.includes("--paired-checkout") || process.argv.includes("--quick-pairing") || process.argv.includes("--text-endpoints") || process.argv.includes("--download-details") || process.argv.includes("--runtime-choice") || process.argv.includes("--recording-inputs") || process.argv.includes("--uploads") || process.argv.includes("--updates") || process.argv.includes("--hooks")) {
      await exercise(browser, 1216, 740, 1);
      await exercise(browser, 650, 660, 1.3);
      return;
    }
    if (process.argv.includes("--client-edition") || process.argv.includes("--walkthrough-library") || process.argv.includes("--guided-roles") || process.argv.includes("--desktop-preferences") || process.argv.includes("--desktop-layout") || process.argv.includes("--mode-rail") || process.argv.includes("--walkthrough-writing") || process.argv.includes("--record-once")) {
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
