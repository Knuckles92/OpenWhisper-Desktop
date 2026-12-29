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
  const host = width < 1000 ? "a-computer-with-quite-a-long-name.local" : "Studio-GPU-Workstation";
  await page.addInitScript(({host, width}) => {
    localStorage.setItem("openwhisper.ui.mock.settings.v1",JSON.stringify({
      selectedBackend:"remote",remotePairedHost:host,remoteHostAddress:"studio.ts.net:47821",remoteConnected:true,
      themeMode:width === 760 ? "light" : "dark",
    }));
  }, {host, width});
  await page.goto("http://localhost/");
  await page.waitForSelector('[role="tab"]');
  await page.evaluate(f => document.documentElement.style.setProperty("--ow-font-scale",String(f)), font);
  const picker = page.locator("#engineCard");
  await page.getByLabel("Change the speech engine").click();
  const models = picker.getByLabel("Host speech model");
  const language = picker.getByLabel("Host language");
  const device = picker.getByLabel("Host device");
  await models.waitFor();
  assert(await language.isDisabled());
  await models.selectOption({label:"Parakeet V3"});
  await language.selectOption("ru");
  await device.selectOption("auto");
  await picker.getByLabel("Refresh host controls").click();
  await picker.locator('[aria-label="Host language"] option:checked[value="ru"]').waitFor({state:"attached"});
  assert.equal(await device.inputValue(),"auto");
  if (process.argv.includes("--screenshots")) await page.screenshot({
    path:path.join(root,"target","ui-check",`models-${width}-runtime.png`),animations:"disabled"
  });
  assert.equal(await picker.evaluate(el => el.scrollWidth > el.clientWidth + 1),false);
  await device.selectOption("setup:cuda");
  await page.locator(".ow-host-models article").first().waitFor();
  await page.keyboard.press("Escape");
  await page.locator(".ow-sd-window").waitFor({state:"hidden"});
  await page.getByLabel("Change the speech engine").click();
  await models.selectOption({label:"Parakeet Unified EN 0.6B"});
  await picker.getByRole("button",{name:"Done",exact:true}).click();
  await page.keyboard.press("Control+,");
  const nav = page.getByRole("combobox", {name:"Choose a settings page"});
  await page.locator(".ow-sd-window").waitFor();
  if (await nav.isVisible()) await nav.selectOption("remote_engine");
  else {
    await page.locator(".ow-sd-rail__item").nth(1).click();
    await page.locator(".ow-sd-rail__child").filter({hasText:"Remote engine"}).click();
  }
  const area = page.locator(".ow-sd-scroll");
  const button = name => page.getByRole("button",{name,exact:true});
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
      path:path.join(root,"target","ui-check",`models-${width}-${name}.png`),animations:"disabled"
    });
    assert.deepEqual(overflow, [], `${name} at ${width}px: ${JSON.stringify(overflow)}`);
    assert.deepEqual(errors, []);
  }
  await page.getByLabel("Paired computer options").click();
  await button("Manage host models").click();
  const pane = area.locator(".ow-host-models");
  const card = label => pane.locator("article").filter({hasText:label});
  const v3 = card("Parakeet V3");
  const group = async (name) => {
    const dropdown = pane.getByLabel("Show host models");
    if (await dropdown.isVisible()) await dropdown.selectOption(name);
    else await pane.locator("nav button").filter({hasText:new RegExp(name, "i")}).click();
  };
  await v3.waitFor();
  assert.equal(await pane.locator("article").count(),3);
  await check("initial");
  if (process.argv.includes("--screenshots") && width === 1315) {
    await pane.screenshot({path:path.join(root,"target","ui-check","host-models.png")});
  }
  const search = pane.getByLabel("Search host models");
  await search.fill("European");
  assert.equal(await pane.locator("article").count(),1);
  await search.clear();
  await pane.getByLabel("Download status").selectOption("missing");
  assert.equal(await pane.locator("article").count(),1);
  await group("installed");
  assert.equal(await pane.locator("article").count(),2);
  await pane.getByText("By Engine",{exact:true}).click();
  await group("NeMo-Speech");
  assert.equal(await pane.locator("article").count(),2);
  await pane.getByLabel("Run on host").selectOption("cuda");
  await check("engine");
  await pane.getByText("By Model",{exact:true}).click();
  await v3.locator(".hm-summary").click();
  await check("expanded");
  const confirm = async (name, text) => {
    const modal = page.getByRole("dialog").filter({hasText:text}).last();
    await modal.getByRole("button",{name,exact:true}).click();
    await modal.waitFor({state:"hidden"});
  };
  await button("Install runtime on host").click();
  await confirm("Install", "verified runtime files");
  await pane.getByText("42%").waitFor();
  await check("install");
  await v3.getByText("Use on host").click();
  await confirm("Cancel", "using GPU");
  await v3.getByText("Use on host").click();
  await confirm("Use on host", "using GPU");
  await v3.getByText("Active on host").waitFor();
  await button("Download").click();
  await confirm("Download", "network and disk space");
  await pane.getByText("42%").waitFor();
  const location = area.locator(".ow-model-location");
  await location.getByText("This computer").click();
  await pane.waitFor({state:"hidden"});
  await location.getByText(host).click();
  await pane.getByText(/3 of 3 downloaded/).waitFor();
  await check("finished");
  if (await nav.isVisible()) await nav.selectOption("voice_model");
  else {
    await page.locator(".ow-sd-rail__item").nth(1).click();
    await page.locator(".ow-sd-rail__child").filter({hasText:"Voice model"}).click();
  }
  const voice = area.getByLabel("Host speech model");
  await voice.waitFor();
  assert.equal(await voice.locator("option:checked").innerText(),"Parakeet V3");
  assert.equal(await area.getByLabel("Host language").inputValue(),"ru");
  assert.equal(await area.getByLabel("Host device").inputValue(),"cuda");
  await area.getByText(/Dictation uses Russian/).waitFor();
  await check("voice");
  console.log(`Host models, engine, device, progress, cancel and select passed at ${width}x${height}, text ${font}x and scale ${deviceScaleFactor}x`);
  await page.close();
}

(async () => {
  const browser = await chromium.launch();
  try {
    for (const args of [[1315,850,1,1],[1024,640,1.1,1.5],[760,560,1,1.25],[650,660,1.3,1],[420,760,1,1]])
      await run(browser,...args);
  } finally { await browser.close(); }
})().catch(err => { console.error(err); process.exitCode = 1; });
