// Two headless webviews with only the native commands and events simulated.
const assert = require("node:assert/strict");
const path = require("node:path");
const {chromium} = require("playwright");
const dist = process.env.OW_UI_DIST || path.join(__dirname, "../../ui/dist");

async function test() {
  const browser = await chromium.launch({ executablePath: process.env.OW_CHROMIUM_EXECUTABLE || undefined });
  try {
    const context = await browser.newContext({ reducedMotion:"reduce" });
    await context.route("**/*", route => {
      const url = new URL(route.request().url());
      const file = url.pathname.slice(1) || "index.html";
      if (url.origin !== "http://localhost" || (file !== "index.html" && !file.startsWith("assets/"))) return route.abort();
      return route.fulfill({path:path.join(dist,file)});
    });
    await context.addInitScript(() => {
      const listen = EventTarget.prototype.addEventListener;
      EventTarget.prototype.addEventListener = function(name, ...args) {
        if (name === "stats:feature" || name === "stats:reopen") {
          window.send = (key,detail) => this.dispatchEvent(new CustomEvent(key, {detail}));
          EventTarget.prototype.addEventListener = listen;
        }
        return listen.call(this,name,...args);
      };
    });
    const errors = [];
    const open = async (params,width,height) => {
      const page = await context.newPage();
      await page.setViewportSize({width,height});
      page.setDefaultTimeout(6000);
      page.on("pageerror", e => errors.push(e.message));
      await page.goto("http://localhost/" + params);
      await page.waitForFunction(() => window.send !== undefined);
      return page;
    };
    const command = (button,error) => button.evaluate((element,fail) => {
      window.__TAURI_INTERNALS__ = { async invoke(cmd,args) {
        delete window.__TAURI_INTERNALS__;
        window.request = {cmd,args};
        if (fail) throw Error(fail);
      }};
      element.click();
      return window.request;
    },error);
    const main = await open("",1216,740);
    const button = main.getByRole("button",{name:"Stats",exact:true}).first();
    await button.waitFor();
    assert.deepEqual(await command(button),{cmd:"open_stats_window",args:{host:false}});
    assert.equal(await main.locator(".ow-stats-dialog").count(),0);
    const stats = await open("?window=stats",780,760);
    const dialog = stats.getByRole("dialog",{name:"Stats"});
    assert.equal(await dialog.getAttribute("aria-modal"), "false");
    const send = async locator => {
      const {cmd,args} = await command(locator);
      assert.equal(cmd,"navigate_from_stats");
      await main.evaluate(destination => window.send("stats:feature",destination),args.destination);
    };
    await send(stats.getByTitle("Open Past Meetings"));
    await main.locator("#meetingColumn").waitFor();
    await main.locator("#historySidebar").waitFor();
    await send(stats.getByTitle("Open History for uploaded files"));
    await main.locator(".ow-qr-stage").first().waitFor();
    await stats.getByRole("radio",{name:"Month"}).click();
    await stats.evaluate(() => window.send("stats:reopen",true));
    await stats.getByRole("region",{name:"Live host status"}).waitFor();
    assert.equal(await stats.getByRole("radio",{name:"Month"}).getAttribute("aria-checked"), "true");
    await send(stats.getByRole("switch",{name:"Primarily use this computer as a host"}));
    await main.locator(".ow-mode-rail--host").first().waitFor();
    await stats.evaluate(() => window.send("openwhisper://settings-updated",{desktopMode:"host"}));
    assert.equal(await stats.getByRole("switch").getAttribute("aria-checked"),"true");
    await stats.setViewportSize({width:360,height:420});
    const close = stats.getByRole("button",{name:"Close",exact:true});
    await close.waitFor();
    assert(await close.evaluate(el => el.getBoundingClientRect().right <= innerWidth+1));
    await stats.close();
    await main.locator(".ow-mode-rail--host").first().waitFor();
    await command(button,"Window unavailable");
    await main.locator(".ow-stats-dialog").waitFor();
    await main.getByRole("button",{name:"Close Stats"}).click();
    assert.deepEqual(errors,[]);
    console.log("Stats opened independently, navigated both ways, kept the chosen period and recovered from launch failure.");
  } finally { await browser.close(); }
}
test().catch(error => {console.error(error);process.exitCode=1;});
