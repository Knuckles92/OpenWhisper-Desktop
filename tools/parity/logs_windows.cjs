// Build ui and cargo build -p ow-platform --example log_review_fixture.
// Playwright uses Rust with synthetic logs and an in-memory clipboard.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const path = require("node:path");
const { chromium } = require("playwright");
const root = path.resolve(__dirname, "../..");
const dist = path.join(root, "ui/dist");

async function exercise(browser, width, height, scale, font, theme) {
  const page = await browser.newPage({viewport:{width,height},deviceScaleFactor:scale});
  page.setDefaultTimeout(5500);
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    const file = url.pathname === "/" ? "index.html" : url.pathname.slice(1);
    if (file !== "index.html" && !file.startsWith("assets/")) return route.abort();
    return route.fulfill({path: path.join(dist,file)});
  });
  const fixture = spawn(path.join(root, "target/debug/examples/log_review_fixture" + (process.platform === "win32" ? ".exe" : "")), [], {windowsHide:true});
  const replies = createInterface({input:fixture.stdout})[Symbol.asyncIterator]();
  let copied, saved;
  const shot = async name => {
    if (process.argv.includes("--screenshots")) await page.locator(".log-window").screenshot({
      path:path.join(root, "target/ui-check", `logs-${width}-${name}.png`)
    });
  };
  try {
    await page.goto("http://localhost/");
    await page.waitForSelector('[role="tab"]');
    await page.exposeFunction("logs",async (cmd,args)=>{
      fixture.stdin.write(JSON.stringify({cmd,args})+"\n");
      const res=JSON.parse((await replies.next()).value);
      if ("Err" in res) throw Error(res.Err);
      if (cmd==="finish_log_review") {
        if(args.action==="copy"){copied=res.Ok;return null;}
        if(args.action==="save"){saved=res.Ok;return saved.name;}
      }
      return res.Ok;
    });
    await page.evaluate(([font,theme])=>{
      window.__TAURI_INTERNALS__={
        invoke:(cmd,args)=>["read_logs","begin_log_review","update_log_review","finish_log_review"].includes(cmd)
          ? window.logs(cmd,args) : Promise.resolve(null),
      };
      document.documentElement.dataset.theme=theme;
      document.documentElement.style.setProperty("--ow-font-scale",String(font));
    },[font,theme]);
    const menu = name => page.getByRole("menuitem",{name,exact:true});
    const button = name => page.getByRole("button",{name,exact:true});
    const press = name => button(name).click();
    const scope = page.getByRole("group",{name:"Choose what to export"});
    const fits = async () => {
      const issues=await page.locator(".log-window").evaluate(dialog=>{
        const failures=[];
        const inside=dialog.getBoundingClientRect();
        for(const el of dialog.querySelectorAll("button,input,.log-row,.log-check,.log-view,.log-menu,.log-rail")){
          const rect=el.getBoundingClientRect();
          if(!rect.width) continue;
          if(rect.right>inside.right+1 || rect.left<inside.left-1 ||
            (!el.closest(".log-days,.log-privacy,.log-menu") && (rect.top<inside.top-1 || rect.bottom>inside.bottom+1)) ||
            el.tagName!=="INPUT" && el.scrollWidth>el.clientWidth+1) failures.push([el.className,el.innerText.slice(0,42),rect.width,el.scrollWidth]);
        }
        return failures;
      });
      assert.deepEqual(issues,[]);
    };
    await menu("Help").click();
    await menu("Export Logs…").click();
    await scope.waitFor();
    assert.equal(await scope.getByRole("radio").count(),3);
    await shot("window");
    await fits();
    await press("Check, then copy or save…");
    const preview=page.locator(".log-preview");
    await preview.waitFor();
    await shot("check");
    await fits();
    assert((await preview.innerText()).includes("[user]"));
    await press("Copy clean text");
    await button("Copied").waitFor();
    assert(copied.includes("[file]") && copied.includes("Fatal Python error") && !copied.includes("dana") && !copied.includes("Desk PC"));
    await press("Show all");
    await preview.getByText(/dana/).first().waitFor();
    await press("Copy to clipboard");
    await button("Copied").waitFor();
    assert(copied.includes("dana") && copied.includes("Desk PC"));
    await press("Hide all");
    await press("Whole file");
    await preview.getByText(/Added history/).first().waitFor();
    const words=page.getByRole("textbox",{name:"Hide something else"});
    await words.fill("unlisted");
    await words.press("Enter");
    await page.getByText(/isn't in this file/).waitFor();
    await words.fill("acme");
    await words.press("Enter");
    await preview.locator("mark").getByText("[hidden]",{exact:true}).waitFor();
    await press("Stop hiding acme");
    await preview.getByText(/Acme/).first().waitFor();
    await press("Save clean copy…");
    await button("Show saved file").waitFor();
    assert(saved.text.includes("[user]") && !saved.text.includes("dana"));
    assert.equal(saved.name,"openwhisper-logs-2026-12-22.txt");
    await press("Warnings 1");
    await page.locator(".log-entry.warning").waitFor();
    await page.getByText(/^1 entry\./).waitFor();
    await press("Errors 2");
    await page.getByText(/^3 entries\./).waitFor();
    await page.keyboard.press("Control+f");
    const search=page.getByRole("searchbox");
    await search.fill("device lost");
    await page.getByText(/^1 entry\./).waitFor();
    await page.keyboard.press("Control+s");
    await scope.waitFor();
    assert.equal(await scope.getByRole("radio").count(),4);
    await page.keyboard.press("Escape");
    await scope.waitFor({state:"hidden"});
    await search.focus();
    await page.keyboard.press("Escape");
    assert.equal(await search.inputValue(),"");
    await page.getByRole("button",{name:/2026-12-21/}).click({modifiers:["Control"]});
    await button("Warnings 2").waitFor();
    await page.keyboard.press("F5");
    await page.waitForSelector(".log-export:enabled");
    assert.equal(await page.locator('.log-days [aria-pressed="true"]').count(),2);
    await page.getByRole("button",{name:/Crash log/}).click();
    await page.locator(".log-crash-text").waitFor();
    assert(await search.isDisabled());
    await press("Export…");
    await preview.waitFor();
    await press("Copy clean text");
    await button("Copied").waitFor();
    assert(copied.includes("Fatal Python error") && !copied.includes("Transcription"));
    await press("Close review");
    await press("Close logs");
    await menu("Help").click();
    await menu("View Logs…").click();
    await page.locator(".log-entry.error").first().waitFor();
    assert(!await scope.count());
    await page.locator(".log-entry.error").first().click();
    await page.keyboard.press("Control+a");
    const direct = await page.locator(".log-entries").evaluate(list => {
      const clipboardData = new DataTransfer();
      list.dispatchEvent(new ClipboardEvent("copy", {bubbles:true,cancelable:true,clipboardData}));
      return clipboardData.getData("text/plain");
    });
    assert(direct.startsWith("2026-12-22 15:59:00,121 - INFO - ow_engine"));
    assert(direct.includes("Traceback") && direct.includes("/home/dana/") && direct.endsWith("Added history entry\n"));
    await page.keyboard.press("Escape");
    await page.locator(".log-window").waitFor({state:"hidden"});
    assert.deepEqual(errors,[]);
    console.log("Log browser, scopes, masking, copy and save passed",width,height,scale,font,theme);
  } catch(error) {
    await shot("failure").catch(()=>{});
    console.error(width,errors,await page.locator(".log-window").innerText({timeout:500}).then(s=>s.slice(-360)).catch(()=>""));
    throw error;
  } finally {
    fixture.stdin.end();
    await page.close();
  }
}
(async()=>{
  const browser=await chromium.launch({headless:true});
  try{
    for(const size of [[1120,740,1,1,"dark"],[760,540,1.25,1,"light"],[600,480,1,1.3,"dark"],[1024,640,1.5,1.1,"dark"]]){
      await exercise(browser,...size);
    }
  }finally{await browser.close();}
})().catch(e=>{console.error(e);process.exitCode=1;});
