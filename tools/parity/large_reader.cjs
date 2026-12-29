// Child of the large_meeting_reader Rust test. Only the reader commands pass
// through stdio to Tauri MockRuntime. No real windows, microphones or network.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");
const { createInterface } = require("node:readline");
const replies = createInterface({ input: process.stdin });
const input = replies[Symbol.asyncIterator]();
const dist = process.env.OW_UI_DIST || path.join(__dirname, "../../ui/dist");

async function main() {
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1216, height: 740 }, reducedMotion: "reduce" });
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on("pageerror", err => errors.push(err.message));
    await page.route("**/*", route => {
      const url = new URL(route.request().url());
      if (url.origin !== "http://localhost") return route.abort();
      const name = url.pathname.slice(1) || "index.html";
      if (name !== "index.html" && !name.startsWith("assets/")) return route.abort();
      return route.fulfill({ path: path.join(dist, name) });
    });
    const calls = [];
    await page.exposeFunction("readerRequest", async (cmd, args) => {
      calls.push(cmd);
      process.stdout.write(JSON.stringify({cmd, args}) + "\n");
      const {value, done} = await input.next();
      assert(!done, "Rust controller closed");
      const detail = JSON.parse(value);
      assert.equal(detail.segments.length, 7200);
      return detail;
    });
    // Switch to the desktop branch of ipc.ts only for the next action.
    // Polling, screenshot thumbnails and unrelated menus stay in preview.
    const bridge = cmd => page.evaluate(name => {
      const once = () => {
        const mock = { invoke(command, args) {
          delete window.__TAURI_INTERNALS__;
          if (command !== name) throw Error("Unexpected reader request " + command);
          return window.readerRequest(command, args);
        }};
        window.__TAURI_INTERNALS__ = mock;
      };
      if (name === "update_meeting") document.addEventListener("submit", once, { capture:true, once:true });
      else document.addEventListener("click", once, { capture:true, once:true });
    }, cmd);

    const timings = {};
    async function measure(name, action) {
      const start = performance.now();
      await action();
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      timings[name] = Math.round(performance.now() - start);
    }
    await page.goto("http://localhost/");
    await page.getByRole("tab", { name:"Meeting Mode", exact:true }).click();
    await page.locator("#meetingColumn").waitFor();
    if (!await page.locator("#historySidebar").isVisible()) await page.keyboard.press("Control+h");
    const card = page.locator("#historySidebar .ow-mtg-card").filter({hasText:"Desktop Shell & Theme Parity Review"});
    const reader = page.locator(".ow-viewer-dialog");
    const button = (name) => reader.getByRole("button", {name, exact:true});
    const body = reader.locator(".ow-viewer-reader");
    await card.waitFor();
    await bridge("get_meeting_detail");
    await measure("openToSummaryMs", async () => {
      await card.click();
      await reader.getByText("Quarterly planning review", {exact:true}).first().waitFor();
      assert.match(await body.textContent(), /Café opening in June/);
    });
    await measure("showTranscriptMs", async () => {
      await button("Transcript").click();
      await body.getByText(/A brief synthetic phrase 7199/).waitFor({state:"attached"});
      assert.match(await body.textContent(), /phrase 3500 Maya/);
    });
    const find = reader.getByRole("textbox", {name:"Find in document"});
    await measure("findAllMs", async () => {
      await find.fill("brief synthetic phrase");
      await reader.getByText("1 / 7200", {exact:true}).waitFor();
    });
    await measure("wrapToLastMs", async () => {
      await find.press("Shift+Enter");
      await reader.getByText("7200 / 7200", {exact:true}).waitFor();
      await page.waitForFunction(() => {
        const mark = document.querySelector(".ow-viewer-mark--current");
        if (!mark || !mark.closest("[data-line]").textContent.includes("7199")) return false;
        const rect = mark.getBoundingClientRect();
        const pane = document.querySelector(".ow-viewer-dialog__body").getBoundingClientRect();
        return rect.top >= pane.top && rect.bottom <= pane.bottom;
      });
    });
    const ratio = () => reader.locator(".ow-viewer-dialog__body").evaluate(pane =>
      pane.scrollTop / (pane.scrollHeight - pane.clientHeight));
    const position = await ratio();
    await button("Zoom in").click();
    assert(Math.abs(await ratio() - position) < 0.002);
    await page.keyboard.press("Control+0");
    await find.fill("Speaker 2: A brief");
    await page.waitForFunction(() => document.querySelectorAll(".ow-viewer-mark--current").length === 2);
    await find.fill("");
    const editor = page.getByRole("dialog", {name:"Edit meeting"});
    await button("Edit").click();
    const line = editor.getByRole("combobox", {name:"Transcript line"});
    assert.equal(await line.locator("option").count(), 51);
    await line.selectOption("sg_0000");
    await editor.getByLabel("What was said").fill("Confirmed the agenda.");
    await editor.getByLabel("Transcript range").selectOption({index:143});
    await line.selectOption("sg_7199");
    await editor.getByLabel("What was said").fill("Closing decision approved.");
    await editor.getByLabel("Who said it").fill("Speaker 2");
    await bridge("update_meeting");
    await measure("saveToTranscriptMs", async () => {
      await editor.getByRole("button", {name:"Save changes"}).click();
      await editor.waitFor({state:"hidden"});
      assert.match(await body.textContent(), /Confirmed the agenda\./);
      assert.match(await body.textContent(), /Speaker 2: Closing decision approved\./);
    });
    await bridge("get_meeting_detail");
    await button("Refresh Meeting").click();
    await page.waitForFunction(() => !document.querySelector('[aria-label="Refresh Meeting"]').disabled);
    assert.equal(await button("Transcript").getAttribute("aria-pressed"), "true");
    assert.match(await body.textContent(), /Speaker 2: Closing decision approved\./);
    await button("Raw").click();
    // Simulate a window creation failure, then a retry. No native window or
    // global Tauri runtime is needed in the main app during the earlier steps.
    await page.evaluate(() => {
      window.__TAURI_INTERNALS__ = { async invoke(cmd, args) {
        if (cmd !== "open_reader_window") throw Error("Unexpected call " + cmd);
        if (!window.failedOnce) { window.failedOnce = true; throw Error("Simulated creation failure"); }
        window.detached = args.document;
        delete window.__TAURI_INTERNALS__;
      }};
    });
    await button("Toggle reading width").click();
    const detach = button("Open in separate window");
    await detach.click();
    await page.getByText(/Simulated creation failure/).waitFor();
    assert.equal(await button("Transcript").getAttribute("aria-pressed"), "true");
    await detach.click();
    await reader.waitFor({state:"hidden"});
    const documentInfo = await page.evaluate(() => window.detached);
    assert.deepEqual(documentInfo, {
      title: "Quarterly planning review", text:"", pageId:"transcript", raw:true, meetingId:"mtg-201",
    });
    let current = documentInfo;
    await page.exposeFunction("readerSource", () => current);
    await page.addInitScript(() => {
      const callbacks = new Map(), events = new Map();
      const label = "reader-preview";
      window.commands = [];
      Object.defineProperty(navigator, "clipboard", {value: { async writeText(text) { window.copied = text; } }});
      window.simulateClose = () => callbacks.get(events.get("tauri://close-requested"))?.({payload:null});
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener(event) { events.delete(event); } };
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow:{label}, currentWebview:{label} },
        transformCallback(fn) { const id = callbacks.size + 1; callbacks.set(id,fn); return id; },
        async invoke(cmd, args) {
          window.commands.push(cmd);
          switch (cmd) {
            case "plugin:window|scale_factor": return devicePixelRatio;
            case "plugin:event|listen": events.set(args.event,args.handler); return args.handler;
            case "plugin:event|unlisten": case "plugin:window|close": return;
            case "get_settings": return {themeMode:"dark", fontScale:100};
            case "get_desktop_palette": return {desktop:false, mode:null, colors:{}};
            case "list_meeting_screenshots": return [];
            case "read_reader_window": return window.readerSource();
            case "save_reader_document": window.saved = args; return "sample." + args.format;
            case "get_meeting_detail": return window.readerRequest(cmd,args);
            default: throw Error("Unexpected reader command " + cmd);
          }
        }
      };
    });
    await page.setViewportSize({width:940, height:760});
    await page.goto("http://localhost/?window=reader");
    await reader.waitFor();
    assert.equal(await button("Transcript").getAttribute("aria-pressed"), "true");
    assert.equal(await button("Raw").evaluate(el => el.classList.contains("is-active")), true);
    assert.equal(await button("Open in separate window").count(), 0);
    assert.match(await body.textContent(), /Speaker 2: Closing decision approved\./);
    for (const [width,height] of [[940,760], [560,440]]) {
      await page.setViewportSize({width,height});
      const size = await reader.boundingBox();
      assert.equal(size.width, width);
      assert.equal(size.height, height);
      const clipped = await reader.evaluate(el => [...el.children].filter(panel =>
        panel.scrollWidth > panel.clientWidth + 1 || panel.getBoundingClientRect().bottom > innerHeight + 1
      ).map(panel => panel.className));
      assert.deepEqual(clipped, []);
      const pane = await reader.locator(".ow-viewer-dialog__body").boundingBox();
      assert(pane.height >= 105, "Reader pane too short at " + width + ": " + pane.height);
    }
    await button("Edit").click();
    await editor.getByLabel("Meeting title").fill("Unsaved changes");
    await page.evaluate(() => window.simulateClose());
    await editor.getByText("Discard your unsaved meeting changes?").waitFor();
    assert(!await page.evaluate(() => window.commands.includes("plugin:window|destroy")));
    await editor.getByRole("button",{name:"Discard",exact:true}).click();
    await button("Close viewer").click();
    await page.waitForFunction(() => window.commands.includes("plugin:window|close"));
    assert.deepEqual(calls, ["get_meeting_detail","update_meeting","get_meeting_detail","get_meeting_detail"]);
    if (process.env.OW_QT_PYTHON && process.env.OW_QT_SOURCE) {
      const output = require("node:child_process").execFileSync(process.env.OW_QT_PYTHON,
        ["-I","-B",path.join(__dirname,"reader_peer.py")], {timeout:60000, encoding:"utf8"});
      const samples = JSON.parse(output);
      assert(samples.length >= 6);
      for (const sample of samples) {
        current = sample.source;
        await page.reload();
        await reader.getByText(current.title, {exact:true}).waitFor();
        await button("Copy").click();
        assert.equal(await page.evaluate(() => window.copied), sample.copy);
        await page.keyboard.press("Control+Shift+c");
        assert.equal(await page.evaluate(() => window.copied), sample.plain);
        for (const [format, label] of [["md", /Save as Markdown/], ["txt", /Save as Plain text/]]) {
          await reader.getByRole("button", {name:/^Save/}).click();
          await reader.getByRole("menuitem", {name:label}).click();
          assert.deepEqual(await page.evaluate(() => window.saved), {title:current.title, format, content:sample[format]});
        }
        assert.equal(await body.locator("a, img, script").count(), 0);
      }
      console.error(samples.length, "offscreen Python reader text and export comparisons passed");
    }
    assert.deepEqual(errors, []);
    console.error("Reader browser timings including automation and JSON bridge", JSON.stringify(timings));
  } finally {
    replies.close();
    await browser.close();
  }
}
main().then(() => process.exit(0), error => { console.error(error); process.exit(1); });
