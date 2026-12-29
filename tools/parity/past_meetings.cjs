// Headless UI only. Use the browser sample library with a simulated clipboard.
// Tauri folder/dashboard calls stop at the fake bridge and never run on the host.
const assert = require("node:assert/strict");
const path = require("node:path");
const {chromium} = require("playwright");
const dist = process.env.OW_UI_DIST || path.join(__dirname, "../../ui/dist");

async function test() {
  const browser = await chromium.launch({ executablePath: process.env.OW_CHROMIUM_EXECUTABLE || undefined });
  try {
    const page = await browser.newPage({ viewport: { width: 1216, height: 740 }, reducedMotion: "reduce" });
    page.setDefaultTimeout(6000);
    const errors = [];
    page.on("pageerror", err => errors.push(err.message));
    await page.route("**/*", route => {
      const url = new URL(route.request().url());
      const file = url.pathname.slice(1) || "index.html";
      if (url.origin !== "http://localhost" || (file !== "index.html" && !file.startsWith("assets/"))) return route.abort();
      return route.fulfill({path:path.join(dist,file)});
    });
    await page.addInitScript(() => {
      Object.defineProperty(navigator,"clipboard",{value:{async writeText(text){window.copied=text;}}});
    });
    const nativeClick = (button, error) => button.evaluate((el, err) => {
      window.__TAURI_INTERNALS__ = { async invoke(cmd, args) {
        delete window.__TAURI_INTERNALS__;
        window.called = {cmd,args};
        if (err) throw Error(err);
        return {};
      }};
      el.click();
      return window.called;
    }, error);
    await page.goto("http://localhost/");
    await page.getByRole("tab",{name:"Meeting Mode",exact:true}).click();
    await page.locator("#meetingColumn").waitFor();
    const panel=page.locator("#historySidebar");
    if (!await panel.isVisible()) await page.keyboard.press("Control+h");
    const search=panel.getByPlaceholder("Search meetings...");
    const card=panel.locator(".ow-mtg-card").filter({hasText:"Desktop Shell & Theme Parity Review"});
    await card.waitFor();
    await search.fill("nonsense missing text");
    await panel.getByText("No matching meetings").waitFor();
    // The search term is in the second speaker's turn, outside the preview.
    await search.fill("neutral greys");
    await card.waitFor();
    assert(!(await card.textContent()).includes("neutral greys"));
    const options=card.getByRole("button",{name:"Meeting options"});
    const actions=card.getByRole("group",{name:"Meeting actions"});
    const action=name=>actions.getByRole("button",{name,exact:true});
    await card.click({button:"right"});
    await action("Copy transcript").click();
    await page.waitForFunction(()=>window.copied?.includes("[00:00:49] Maya Lin: Agreed."));
    await options.click();
    const folder=await nativeClick(action("Show in Folder"));
    assert.deepEqual(folder,{cmd:"open_meeting_folder",args:{id:"mtg-201"}});
    await options.click();
    const web=await nativeClick(action("Open in Web UI"),"Dashboard refused");
    assert.deepEqual(web,{cmd:"open_meeting_dashboard",args:{meetingId:"mtg-201",launchBrowser:true}});
    await page.getByText(/Dashboard refused/).first().waitFor();
    await options.click();
    await action("Edit meeting…").click();
    const editor=page.getByRole("dialog",{name:"Edit meeting"});
    await editor.getByLabel("Meeting title").fill("Reopened from history");
    await editor.getByRole("button",{name:"Save changes"}).click();
    const changed=panel.locator(".ow-mtg-card").filter({hasText:"Reopened from history"});
    await changed.waitFor();
    await search.fill("");
    await panel.getByText("NeMo-Speech.cpp Runtime Packaging").waitFor();
    await panel.getByRole("button",{name:"Past Meetings actions"}).click();
    const failure=await nativeClick(panel.getByRole("menuitem",{name:"Refresh"}),"Database unavailable");
    assert.equal(failure.cmd,"list_meetings");
    await panel.getByRole("alert").filter({hasText:"Database unavailable"}).waitFor();
    assert.equal(await changed.count(),0);
    await panel.getByRole("button",{name:"Retry",exact:true}).click();
    await changed.waitFor();
    await changed.press("Enter");
    const reader=page.locator(".ow-viewer-dialog");
    await reader.getByRole("button",{name:"Open meeting",exact:true}).click();
    await page.getByRole("heading",{name:"Reopened from history",exact:true}).waitFor();
    assert.deepEqual(errors,[]);
    console.log("Past Meetings search, direct actions, edit, failed refresh, retry and reader-to-review passed.");
  } finally { await browser.close(); }
}
test().catch(err=>{console.error(err);process.exitCode=1;});

