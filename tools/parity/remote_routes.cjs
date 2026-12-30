// Exercise the built preview only. No external requests, pairing, audio or clipboard access.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");
const root = path.resolve(__dirname, "../..");

async function run(browser, width, height, font, deviceScaleFactor) {
  const page = await browser.newPage({ viewport: {width, height}, deviceScaleFactor, reducedMotion:"reduce" });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on("pageerror",err => errors.push(err.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    const file = url.pathname === "/" ? "index.html" : url.pathname.slice(1);
    if (file !== "index.html" && !file.startsWith("assets/")) return route.abort();
    return route.fulfill({path:path.join(root,"ui","dist",file)});
  });
  // Send an audio-consent event via the browser preview bus, without
  // invoking an OS audio device or asking another machine for access.
  await page.addInitScript(() => {
    const listen = EventTarget.prototype.addEventListener;
    EventTarget.prototype.addEventListener = function (event, ...args) {
      if (event === "consent:request") {
        window.askForAudio = detail => this.dispatchEvent(new CustomEvent(event, {detail}));
        EventTarget.prototype.addEventListener = listen;
      }
      return listen.call(this, event, ...args);
    };
  });
  await page.goto("http://localhost/");
  await page.waitForSelector('[role="tab"]');
  await page.evaluate(f => document.documentElement.style.setProperty("--ow-font-scale",String(f)), font);
  await page.keyboard.press("Control+,");
  const nav = page.getByRole("combobox", {name:"Choose a settings page"});
  const compact = width <= 760;
  await page.locator(".ow-sd-window").waitFor();
  assert.equal(await nav.isVisible(), compact);
  await page.keyboard.press("Control+f");
  if (compact) {
    await page.locator(".ow-sd-palette input:focus").waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".ow-sd-palette").waitFor({state:"hidden"});
    await nav.selectOption("remote_engine");
  } else {
    await page.locator(".ow-sd-rail__filter-input:focus").waitFor();
    await page.locator(".ow-sd-rail__item").nth(1).click();
    await page.locator(".ow-sd-rail__child").filter({hasText:"Remote engine"}).click();
  }
  const area = page.locator(".ow-sd-scroll");
  const button = name => page.getByRole("button",{name,exact:true});
  const host = width < 1000 ? "a-computer-with-quite-a-long-name.local" : "studio-tower";
  const job = (name, remote) => page.getByRole("radiogroup",{name,exact:true})
    .getByRole("radio",{name:remote ? host : "This computer",exact:true});
  async function check(name) {
    await area.evaluate(el => { el.scrollTop = 0; });
    const overflow = await area.evaluate(async el => {
      await document.fonts.ready;
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return [el, ...el.querySelectorAll("*")].filter(item => item.clientWidth && item.scrollWidth > item.clientWidth + 4
        && !item.matches("select,textarea,input") && getComputedStyle(item).textOverflow !== "ellipsis")
        .map(item => [item.className || item.tagName, item.scrollWidth - item.clientWidth]);
    });
    if (process.argv.includes("--screenshots")) await page.screenshot({
      path:path.join(root,"target","ui-check",`remote-${width}-${name}.png`),animations:"disabled"
    });
    assert.deepEqual(overflow, [], `${name} at ${width}px: ${JSON.stringify(overflow)}`);
    assert.deepEqual(errors, []);
  }
  await area.getByText("Signed in to Tailscale as alex@example.test.").waitFor();
  await area.getByText("No code needed",{exact:true}).waitFor();
  await check("discovery");
  if (width === 1315) {
    // Preserve a draft while resizing or changing the text size. Downloads
    // has its own sidebar, so it needs the header menu below 940 pixels.
    const draft = area.getByPlaceholder("Host address",{exact:false});
    await draft.fill("draft.local");
    const rail = page.locator(".ow-sd-rail");
    await page.setViewportSize({width:900,height});
    await rail.waitFor();
    await page.evaluate(() => document.documentElement.style.setProperty("--ow-font-scale","1.15"));
    await nav.waitFor();
    assert.equal(await nav.inputValue(),"remote_engine");
    assert.equal(await draft.inputValue(),"draft.local");
    await page.evaluate(() => document.documentElement.style.setProperty("--ow-font-scale","1"));
    await rail.waitFor();
    assert.equal(await draft.inputValue(),"draft.local");
    await rail.getByRole("button",{name:"Models & storage"}).click();
    await nav.waitFor();
    assert.equal(await nav.inputValue(),"downloads");
    await nav.selectOption("remote_engine");
    await rail.waitFor();
    await page.setViewportSize({width,height});
    await area.getByText("No code needed",{exact:true}).waitFor();
  }
  const ownComputer = area.locator(".ow-sd-subcard").filter({hasText:"No code needed"});
  await ownComputer.getByRole("button", {name:"Connect",exact:true}).click();
  await area.getByText("Tailscale",{exact:true}).waitFor();
  assert.equal(await area.getByLabel("6-digit verification code").count(), 0);
  assert.equal(await area.getByText(/away from home/).count(), 0);
  const dev = "devbox.tailnet.ts.net";
  await area.getByText("Provider unavailable on " + dev).waitFor();
  assert.equal(await area.getByText("Engine unavailable on " + dev + " (not loaded)").count(), 1);
  await area.getByRole("radiogroup", { name: "Speaker ID", exact: true }).waitFor();
  if (process.argv.includes("--screenshots")) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
  await check("partial");
  await button("Send ready jobs to " + dev).click();
  await area.getByText("2 jobs sent over").waitFor();
  await area.getByText("Identifies speakers on " + dev).waitFor();
  for (const title of ["AI cleanup and rewrites", "Meetings", "Dictation"]) {
    assert.equal(await job(title,false).getAttribute("aria-checked"), "true");
  }
  await area.getByLabel("Paired computer options").click();
  await button("Forget host…").click();
  await page.getByRole("dialog",{name:"Forget " + dev + "?"}).getByRole("button",{name:"Forget computer"}).click();
  await area.getByText("No code needed",{exact:true}).waitFor();
  await area.getByPlaceholder("Host address",{exact:false}).fill(host + ":47821");
  await area.getByPlaceholder("6-digit code",{exact:false}).fill("123456");
  await button("Pair").click();
  await job("AI cleanup and rewrites",false).waitFor();
  await job("Dictation", true).click();
  await job("Dictation", true).and(page.locator('[aria-checked="true"]')).waitFor();
  assert.equal(await job("Meetings",false).getAttribute("aria-checked"),"true");
  await job("Meetings",true).click();
  await area.getByText("2 jobs sent over").waitFor();
  await job("AI cleanup and rewrites",true).click();
  await area.getByText("3 jobs sent over").waitFor();
  await area.getByText("Ollama · qwen3:8b, no API key needed here").waitFor();
  if (process.argv.includes("--screenshots")) await page.locator(".ow-toast").first().waitFor({state:"hidden"});
  await check("client");
  await button("Send all to " + host).click();
  await area.getByText("5 jobs sent over").waitFor();
  assert.equal(await button("Send all to " + host).count(),0);
  assert.equal(await area.getByRole("radiogroup",{name:"Fast judgments"}).count(),0);
  assert(await area.getByText(/Kept here/).isVisible());
  await job("Dictation",false).click();
  await area.getByText("4 jobs sent over").waitFor();
  assert.equal(await job("Meetings",true).getAttribute("aria-checked"),"true");
  await area.getByLabel("Paired computer options").click();
  await button("Rename computer…").click();
  await page.getByLabel("Computer name",{exact:true}).fill("Office");
  await button("Save name").click();
  await area.getByText("Office",{exact:true}).first().waitFor();
  await area.getByRole("radio",{name:/Share this computer/}).click();
  const share = area.getByRole("switch",{name:/Share this computer/});
  await share.click();
  await area.getByText("Travel-Laptop").waitFor();
  await area.getByRole("switch",{name:"Manage models"}).click();
  await check("host");
  await button("Add a computer").click();
  await button("Close pairing code").waitFor();
  await check("code");
  await button("Create invite").click();
  await button("End invite").waitFor();
  const qr = page.getByAltText("QR code of the invite page");
  await qr.waitFor();
  assert(await qr.evaluate(img => img.clientWidth > 0 && img.clientWidth <= img.parentElement.clientWidth));
  await check("invite");
  await button("Close pairing code").click();
  await button("Add a computer").waitFor();
  const grant = area.getByRole("switch",{name:"Read-only MCP session"});
  await grant.click();
  const dialog = page.getByRole("dialog",{name:"Allow a read-only MCP session?"});
  await dialog.getByRole("button",{name:"Cancel",exact:true}).click();
  assert.equal(await grant.getAttribute("aria-checked"),"false");
  await grant.click();
  await button("Allow for 15 minutes").click();
  await grant.and(page.locator('[aria-checked="true"]')).waitFor();
  await grant.click();
  await area.locator("summary").filter({hasText:/Connection/}).click();
  const trust = area.getByRole("switch",{name:"Pair my Tailscale computers without a code"});
  await trust.and(page.locator('[aria-checked="true"]')).waitFor();
  await trust.click();
  await trust.and(page.locator('[aria-checked="false"]')).waitFor();
  assert.equal(await share.getAttribute("aria-checked"), "true");
  const port = area.getByRole("textbox",{name:"Port"});
  assert(await port.isDisabled());
  await share.click();
  await port.fill("65980");
  assert(await button("Save port").isDisabled());
  await port.fill("48980");
  await button("Save port").click();
  await share.click();
  await area.getByText("Port 48980").waitFor();
  assert.equal(await trust.getAttribute("aria-checked"),"false");
  await trust.click();
  await area.getByText(/Tailscale pairing on/).waitFor();
  await check("connection");
  if (process.argv.includes("--screenshots")) {
    await area.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await trust.scrollIntoViewIfNeeded();
    await page.locator(".ow-sd-window").screenshot({
      path:path.join(root,"target","ui-check",`remote-${width}-tailnet.png`), scale:"css", animations:"disabled",
    });
  }
  await area.getByRole("radio",{name:/Use another computer/}).click();
  await page.keyboard.press("Control+k");
  const search = page.locator(".ow-sd-palette input");
  await search.fill(width === 650 ? "Pair my Tailscale" : "Connection port");
  await search.press("Enter");
  await port.waitFor();
  assert(await port.isDisabled());
  assert.equal(await port.inputValue(), "48980");
  await page.keyboard.press("Escape");
  await area.waitFor({state:"hidden"});
  await page.evaluate(() => window.askForAudio({
    requestId:"test-approval", kind:"remote_meeting_audio",
    title:"Send live meeting audio to Office?", destination:"Office · Parakeet",
    detail:"OpenWhisper will send microphone and system audio to Office for transcription during this meeting. Saved recordings stay here.",
    allowLabel:"Allow for this meeting", denyLabel:"Cancel"
  }));
  const consent = page.getByRole("dialog",{name:"Send live meeting audio to Office?"});
  await consent.waitFor();
  assert.match(await consent.innerText(), /microphone and system audio/);
  assert.doesNotMatch(await consent.innerText(), /What stays local/);
  await consent.getByRole("button",{name:"Cancel"}).and(page.locator(":focus")).waitFor();
  if (process.argv.includes("--screenshots")) await page.screenshot({
    path:path.join(root,"target","ui-check",`remote-${width}-consent.png`)
  });
  await page.keyboard.press("Enter");
  await consent.waitFor({state:"hidden"});
  console.log(`Routing, pair codes, grants and client/host layout passed ${width}x${height} at ${font}x text and ${deviceScaleFactor}x scale`);
  await page.close();
}

(async () => {
  const browser = await chromium.launch();
  try {
    for (const args of [[1315,850,1,1],[1024,640,1.1,1.5],[760,560,1,1.25],[650,660,1.3,1],[420,760,1,1]])
      await run(browser,...args);
  } finally { await browser.close(); }
})().catch(err => { console.error(err); process.exitCode = 1; });
