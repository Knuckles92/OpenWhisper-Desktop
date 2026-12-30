// Run against ui/dist with Playwright. All Tauri APIs and the clipboard are
// simulated. This test never reads a real display or changes the clipboard.
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright");

const root = path.resolve(__dirname, "../..");
const dist = process.env.OW_UI_DIST || path.join(root, "ui/dist");
async function windowFor(browser, mode, scale, width, height, walkthrough = false, meetingSeconds) {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: scale });
  page.setDefaultTimeout(5000);
  page.on("pageerror", (error) => { console.error(error); process.exitCode = 1; });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.origin !== "http://localhost") return route.abort();
    if (url.pathname !== "/" && !url.pathname.startsWith("/assets/")) return route.abort();
    return route.fulfill({ path: path.join(dist, url.pathname === "/" ? "index.html" : url.pathname) });
  });
  await page.addInitScript(({mode,walkthrough,meetingSeconds}) => {
    const source = document.createElement("canvas");
    source.width = 1920;
    source.height = 1080;
    const ctx = source.getContext("2d");
    ctx.fillStyle = "#23354a";
    ctx.fillRect(0, 0, source.width, source.height);
    ctx.fillStyle = "#517caa";
    ctx.fillRect(0, 0, source.width, 114);
    ctx.fillStyle = "#d1e8fd";
    for (let i = 0; i < 4; i++) ctx.fillRect(130, 280 + 160*i, 1260 - 80*i, 60);
    // Fine stripes and a color gradient reveal nearest-neighbor copies or missing effects.
    for (let x=540; x<1380; x++) {
      ctx.fillStyle = `rgb(${Math.floor((x-540)*255/840)},${(x%4 < 2) ? 10 : 230},72)`;
      ctx.fillRect(x, 430, 1, 220);
    }
    const image = source.toDataURL();
    Object.defineProperty(navigator, "clipboard", { value: {
      async write([data]) {
        const img = await createImageBitmap(await data.getType("image/png"));
        window.copied = [img.width, img.height];
      },
    } });
    const callbacks = new Map();
    const events = new Map();
    const detail = {
      id: "guide", title: "Guide", shots: [], shotCount: 0, durationSec: 12, status: "capturing", notesEnabled: true,
    };
    window.commands = [];
    window.readyCalls = [];
    const ready = {
      id: "guide", title: "Guide to menus", version: 2, reference: "W-21", shotCount: 3,
      durationSec: 64, writtenUp: true, copied: true, exportFormat: "pdf", pastePending: false,
      pasteStatus: null, writeUpError: null,
    };
    window.send = (name, payload) => callbacks.get(events.get(name))?.({ payload });
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: mode }, currentWebview: { label: mode } },
      transformCallback(fn) {
        const id = callbacks.size + 1;
        callbacks.set(id, fn);
        return id;
      },
      unregisterCallback(id) { callbacks.delete(id); },
      async invoke(cmd, args) {
        window.commands.push(cmd);
        switch (cmd) {
          case "plugin:window|scale_factor": return devicePixelRatio;
          case "plugin:event|listen":
            if (["snap:clear","snap:keep","live:changed","walkthrough:ready","walkthrough:shot-kept"].includes(args.event) &&
                (args.target.kind !== "AnyLabel" || args.target.label !== mode)) {
              throw Error("Screenshot events must target exactly one display");
            }
            events.set(args.event, args.handler);
            return args.handler;
          case "plugin:event|unlisten": return;
          case "get_settings": return { themeMode: "dark", fontScale: 100, globalHotkeysEnabled: true,
            language: "en", dictationLanguages: ["en"], languageOptions: ["en"], overlayLook: "bars" };
          case "walkthrough_flight_target": window.target=args; return;
          case "get_walkthrough_writing": return window.writing ?? null;
          case "stop_walkthrough":
            detail.status = "ready";
            // Make the saved snapshot distinguishable from the recording frame.
            detail.shots[0].title = "Saved step";
            window.writing = {id:detail.id, operation:"guide-auto", automatic:true, stopping:false};
            window.send("walkthrough:writing", window.writing);
            window.send("walkthrough:updated", {walkthroughId:detail.id, status:"ready"});
            return new Promise(resolve => {
              window.finishWriting = () => {
                window.writing = null;
                window.send("walkthrough:writing", null);
                resolve(structuredClone(detail));
              };
            });
          case "cancel_walkthrough_writeup":
            window.stopped = args;
            window.writing.stopping = true;
            window.send("walkthrough:writing", {...window.writing});
            return true;
          case "get_walkthrough_ready":
            // A paste result may arrive before the mount snapshot resolves.
            window.send("walkthrough:ready", ready);
            return { ...ready, pastePending: true };
          case "resize_walkthrough_ready":
            window.readyHeight = args.height;
            return;
          case "copy_walkthrough":
          case "copy_walkthrough_reference":
          case "open_walkthrough_document":
          case "drag_walkthrough_document":
          case "dismiss_walkthrough_ready":
            window.readyCalls.push({ cmd, ...args });
            if (cmd === "dismiss_walkthrough_ready") window.send("walkthrough:ready", null);
            return;
          case "get_overlay_state": return { state: "Recording", look: "bars", recordingDestination: "Quick Record · Private" };
          case "resize_overlay": return;
          // Stored Auto Mode is on but this guide has no click observer.
          case "get_core_settings": return { walkthrough_capture_delay: 0, walkthrough_auto_mode: true,
            walkthrough_snap_mode: window.chosen ?? "region", snap_to_edges: window.snapping ?? true,
            snap_box_infill: window.infill ?? false, snap_redact_style:window.style ?? "blackout" };
          case "patch_core_settings":
            if(args.patch.snap_redact_style) window.style = args.patch.snap_redact_style;
            if("snap_box_infill" in args.patch) window.infill = args.patch.snap_box_infill;
            if("snap_to_edges" in args.patch) window.snapping = args.patch.snap_to_edges;
            return args.patch;
          case "live_redaction_backdrop": return image;
          case "list_walkthroughs": return mode === "overlay" ? [] : [structuredClone(detail)];
          case "get_walkthrough_detail": return structuredClone(detail);
          case "get_walkthrough_preview":
            if (args.thumbnail !== true) {
              window.requestedFullImage = true;
              throw Error("The recording panel requested a full desktop image");
            }
            return { imageDataUrl: image };
          case "request_walkthrough_snap":
            if (args.mode) {
              window.chosen = args.mode;
              window.send("openwhisper://settings-updated", {});
            }
            if (window.chosen === "delayed") {
              window.send("snap:countdown", { id: args.id, seconds: 3 });
              return;
            }
            detail.shotCount++;
            detail.shots.push({ id: String(detail.shotCount), title: "Step", imagePath: "shot-1.png", timestampSec: 5 });
            break;
          case "edit_walkthrough_board":
            if (args.edit.action !== "undo") throw Error("Expected undo");
            detail.shots.pop();
            detail.shotCount--;
            break;
          case "hold_walkthrough_note":
            window.send("walkthrough:note", {walkthroughId: args.id, held: args.held, atSec: args.held ? 1 : 4});
            return;
          case "pause_walkthrough": detail.status = args.paused ? "paused" : "capturing"; break;
          case "cancel_snap_countdown":
            window.send("snap:countdown", { id: args.id, seconds: 0 });
            return;
          case "get_snap_frame": return { imageUrl:image, walkthrough, meetingSeconds, width:1920, height:1080,
            targets:[{ x:300, y:180, width:900, height:540 }] };
          case "get_live_drawing": {
            window.actions = [];
            window.ink = {shortcuts:[true,true],redactStyle:"blackout", rev:0,revision:0,close:false,canvas:null,tool:null,color:0,autoMode:false,
              infill:false,keep:false,snapEdges:true,delay:0,countdownMs:0,canUndo:false,canRedo:false,
              busy:false,hasRegion:false};
            return window.ink;
          }
          case "live_drawing_action": {
            const {action} = args;
            window.actions.push(action);
            const s=window.ink;
            if (action.kind==="tool") s.tool=action.tool;
            if (action.kind==="drop") s.tool=null;
            if (action.kind==="redact_style") s.redactStyle=action.style;
            if (action.kind==="draw") s.canvas.marks.push({...action,redactStyle:s.redactStyle,color:s.color,fill:s.infill,step:s.canvas.step++});
            if (action.kind==="color") s.color=action.index;
            if (action.kind==="delay") s.delay=action.seconds;
            s.revision++;
            window.send("live:changed",structuredClone(s));
            return;
          }
          case "snap_ready": return;
          case "choose_snap_screen": return;
          case "close_snap":
            if (args.image) {
              const bitmap = await createImageBitmap(await (await fetch(args.image)).blob());
              const saved = new OffscreenCanvas(bitmap.width,bitmap.height).getContext("2d");
              saved.drawImage(bitmap,0,0);
              window.keptPixel = (x,y) => Array.from(saved.getImageData(x,y,1,1).data);
              // The quadratic arrow from (225,135) to (675,405) bows upward.
              const center = saved.getImageData(bitmap.width/2+4, bitmap.height/2-14, 6, 6).data;
              window.hasArrow = center.some((n,i) => i%4 === 0 && n>230 && center[i+1]<100 && center[i+2]<100);
              window.kept = [bitmap.width,bitmap.height];
              window.selection = args.selection;
              if (bitmap.width===1920) {
                const line = saved.getImageData(700,540,520,1).data;
                window.strip = Array.from({length:520},(_,i)=>Array.from(line.slice(i*4,i*4+4)));
              }
            } else window.dismissed = true;
            return;
          case "hide_window": return true;
          default: throw Error("Unexpected IPC " + cmd);
        }
        window.send("walkthrough:updated", { walkthroughId: detail.id, status: detail.status });
        return structuredClone(detail);
      },
    };
  }, {mode,walkthrough,meetingSeconds});
  await page.goto("http://localhost/?window=" + mode);
  return page;
}

async function checkReadyWindow(browser) {
  const page = await windowFor(browser, "walkthrough-ready", 1.25, 420, 580);
  const button = name => page.getByRole("button", {name, exact: true});
  await page.locator(".ow-ready-summary img").waitFor();
  const sizeMatchesCard = () => page.waitForFunction(() => {
    const height = document.querySelector(".ow-ready-body").getBoundingClientRect().height;
    return height > 100 && window.readyHeight === Math.ceil(height);
  });
  await page.locator(".ow-ready-summary img").evaluate(img => img.decode());
  await sizeMatchesCard();
  const initial = await page.evaluate(() => window.readyHeight);
  await button("W-21").click();
  await page.getByText("Reference copied.").waitFor();
  await button("More actions").click();
  await page.waitForFunction(height => window.readyHeight > height + 100, initial);
  const expanded = await page.evaluate(() => window.readyHeight);
  await button("Copy Markdown").click();
  await page.getByText("Copied Markdown.").waitFor();
  await sizeMatchesCard();
  assert((await page.evaluate(() => window.readyHeight)) < expanded - 100);
  const file = button("Markdown");
  assert.equal(await file.getAttribute("title"), "Open or drag the saved Markdown file");
  const box = await file.boundingBox();
  await page.mouse.move(box.x + 12, box.y + 10);
  await page.mouse.down();
  await page.mouse.move(box.x + 14, box.y + 12);
  assert.equal(await page.evaluate(() => window.readyCalls.length), 2);
  await page.mouse.move(box.x + 24, box.y + 12);
  await page.mouse.move(box.x + 28, box.y + 13);
  await page.mouse.up();
  await page.waitForFunction(() => window.readyCalls.length >= 3);
  await file.click();
  await file.waitFor({state:"detached"});
  const guide = { id: "guide", version: 2 };
  assert.deepEqual(await page.evaluate(() => window.readyCalls), [
    {cmd: "copy_walkthrough_reference", ...guide},
    {cmd: "copy_walkthrough", ...guide, format: "agent"},
    {cmd: "drag_walkthrough_document", ...guide, action: "open_markdown"},
    {cmd: "open_walkthrough_document", ...guide, action: "open_markdown"},
    {cmd: "dismiss_walkthrough_ready", ...guide, review: false},
  ]);
  await page.close();
  console.log("Walkthrough card passed simulated native delivery, file actions and resizing.");
}

async function checkStartup(page) {
  const resources = await page.evaluate(() => performance.getEntriesByType("resource").map(r => r.name));
  assert(resources.some(url => /\/index-.*\.js$/.test(url)));
  assert.deepEqual(resources.filter(url => /\/(App|page-settings|page-setup|pages-tabs|MeetingModeTab|WalkthroughTab|WalkthroughReview|WalkthroughLibraryModal|ScratchpadView)-.*\.js$/.test(url)), []);
}

async function testWaveform(browser) {
  const page = await windowFor(browser, "overlay", 1.25, 240, 64);
  // Recording started before the listeners were installed. Recover from
  // get_overlay_state alone, then accept live updates and stop cleanly.
  await page.waitForFunction(() => {
    const canvas = document.querySelector("canvas");
    return canvas && canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data.some(n => n);
  });
  await checkStartup(page);
  const panel = await page.evaluate(() => performance.getEntriesByType("resource").some(r => r.name.includes("/WalkthroughColumn-")));
  assert(!panel, "Waveform loaded the walkthrough panel");
  const destination = page.getByText("Quick Record · Private", { exact: true });
  await destination.waitFor();
  await page.evaluate(() => window.send("overlay:state", { state: "Hidden" }));
  await page.locator("canvas").waitFor({ state: "hidden" });
  await page.evaluate(() => window.send("overlay:state", { state: "Recording", look: "bars" }));
  await page.locator("canvas").waitFor();
  await destination.waitFor({ state: "hidden" });
  await page.close();
  console.log("Waveform recovered the initial recording and restarted without loading the main pages.");
}

async function testRedaction(browser) {
  for (const style of ["Blackout","Blur","Pixelate"]) {
    const picker = await windowFor(browser,"snap",1.5,1280,720,true);
    await picker.waitForFunction(() => window.commands.includes("snap_ready"));
    await picker.getByRole("button", {name:"Annotate"}).click();
    await picker.waitForFunction(() => document.querySelector(".ow-snap__footer .ow-btn--primary:enabled"));
    await picker.keyboard.press("r");
    const choice=picker.getByRole("button",{name:style,exact:true});
    await choice.click();
    await picker.waitForFunction(s=>window.style===s,style.toLowerCase());
    const r = await picker.locator(".ow-snap__canvas").boundingBox();
    await picker.mouse.move(r.x+r.width*.33,r.y+r.height*.43);
    await picker.mouse.down();
    await picker.mouse.move(r.x+r.width*.67,r.y+r.height*.57,{steps:8});
    await picker.mouse.up();
    if(process.argv.includes("--screenshots")) await picker.screenshot({
      path:path.join(root,"target","ui-check",`editor-${style}.png`),scale:"css"
    });
    // Changing the next style must leave the existing mark alone.
    await picker.getByRole("button",{name:style==="Blur"?"Pixelate":"Blur",exact:true}).click();
    await picker.getByRole("button",{name:"Keep screenshot"}).click();
    await picker.waitForFunction(()=>!!window.strip);
    const strip = await picker.evaluate(()=>window.strip);
    assert(strip.every(p=>p[3]===255));
    if(style==="Blackout") assert(strip.every(p=>p[0]===24 && p[1]===26 && p[2]===32));
    else {
      const greens=strip.map(p=>p[1]), reds=new Set(strip.map(p=>p[0]));
      assert(Math.min(...greens)>65 && Math.max(...greens)<175,style+" must obscure fine stripes");
      assert(style==="Blur" ? reds.size>100 : reds.size>=20 && reds.size<=30,style+" distinct reds "+reds.size);
    }
    await picker.close();
  }
  console.log("Blackout, Blur and Pixelate checked on kept 1920x1080 PNGs at 150%.");
}

async function testDrawing(browser) {
  for (const [width,height,scale] of [[955,50,1],[850,50,1.25],[620,96,1.5],[464,96,2],[396,96,1]]) {
    const bar=await windowFor(browser,"ink",scale,width,height);
    const tools=bar.getByRole("group",{name:"Live drawing toolbar"});
    await tools.waitFor();
    await checkStartup(bar);
    for(const auto of [false,true]){
      await bar.evaluate(auto=>{
        window.ink.autoMode=auto;
        window.ink.revision++;
        window.send("live:changed",structuredClone(window.ink));
      },auto);
      if(auto) await bar.getByRole("combobox").selectOption("2");
      else assert(await bar.getByRole("button",{name:"Undo"}).isDisabled());
      await bar.getByRole("button",{name:"Pen",exact:true}).click();
      await bar.waitForFunction(()=>window.ink.tool==="pen");
      if(process.argv.includes("--screenshots")) await bar.screenshot({
        path:path.join(root,"target","ui-check",`drawing-${width}-${auto?"auto":"manual"}.png`), omitBackground:true
      });
      await bar.getByRole("button",{name:"Redact",exact:true}).click();
      await bar.getByRole("button",{name:"Blur",exact:true}).click();
      await bar.waitForFunction(()=>window.ink.redactStyle==="blur");
      if (process.argv.includes("--screenshots")) await bar.screenshot({
        path:path.join(root,"target","ui-check",`redact-${width}-${auto?"auto":"manual"}.png`), omitBackground:true
      });
      const clipped=await tools.evaluate(el=>Array.from(el.querySelectorAll("button,select")).filter(b=>{
        const rect=b.getBoundingClientRect();
        return rect.bottom>innerHeight || rect.right>innerWidth || rect.left<0;
      }).map(b=>b.getAttribute("aria-label")));
      assert.deepEqual(clipped,[],`${width}px clipped controls: ${clipped.join(",")}`);
    }
    await bar.close();
  }
  const canvas=await windowFor(browser,"ink",1.5,800,500);
  await canvas.locator(".ink-bar").waitFor();
  await canvas.evaluate(()=>{
    Object.assign(window.ink,{revision:10,tool:"box",canvas:{
      width:1200,height:750,scale:1.5,targets:[{x:90,y:90,width:450,height:300}],region:null,step:1,marks:[],
    }});
    window.send("live:changed",structuredClone(window.ink));
  });
  const ink=canvas.locator(".ink-surface");
  await ink.waitFor();
  const drag=async(x,y,u,v)=>{
    await canvas.mouse.move(x,y);await canvas.mouse.down();
    await canvas.mouse.move(u,v,{steps:6});await canvas.mouse.up();
  };
  await canvas.keyboard.down("Control");
  await drag(62,64,358,259);
  await canvas.keyboard.up("Control");
  await canvas.waitForFunction(()=>window.ink.canvas.marks.length===1);
  const box=await canvas.evaluate(()=>window.ink.canvas.marks[0]);
  assert.deepEqual(box.points,[{x:60,y:60},{x:360,y:260}]);
  assert(box.pinned);
  for (const [key, tool, r] of [["p","pen",2],["h","highlight",9]]) {
    await canvas.keyboard.press(key);
    await canvas.waitForFunction(tool => window.ink.tool===tool,tool);
    await canvas.mouse.click(450,115);
    await ink.locator(`circle[r="${r}"]`).waitFor();
    assert.equal(await canvas.evaluate(() => window.ink.canvas.marks.at(-1)?.points.length),1);
  }
  for(const [key,tool] of [["p","pen"],["h","highlight"],["a","arrow"],["r","redact"],["o","ellipse"]]){
    await canvas.keyboard.press(key);
    await canvas.waitForFunction(tool=>window.ink.tool===tool,tool);
    await drag(430,175,590,250);
    await canvas.waitForFunction(tool=>window.ink.canvas.marks.at(-1)?.tool===tool,tool);
  }
  assert.equal(await canvas.evaluate(()=>window.commands.includes("live_redaction_backdrop")),false);
  await canvas.evaluate(()=>{
    Object.assign(window.ink, {tool:"redact",redactStyle:"pixelate"});
    window.ink.revision++;
    window.send("live:changed", structuredClone(window.ink));
  });
  await drag(260,205,530,286);
  await ink.locator("foreignObject canvas").waitFor();
  await canvas.waitForFunction(() => {
    const c = document.querySelector("foreignObject canvas");
    const center = c?.getContext("2d").getImageData(c.width/2,c.height/2,1,1).data;
    return center && center[1] > 80 && center[1] < 160 && center[3]===255;
  });
  await canvas.keyboard.press("t");
  await canvas.waitForFunction(()=>window.ink.tool==="text");
  await canvas.mouse.click(70,310);
  await canvas.getByLabel("Text label").fill("Cancel instead");
  await canvas.keyboard.press("Control+z");
  await canvas.waitForFunction(()=>window.actions.at(-1)?.kind==="abort");
  assert.equal(await canvas.getByLabel("Text label").count(),0);
  await canvas.mouse.click(75,310);
  await canvas.getByLabel("Text label").fill("Keep the label");
  await canvas.keyboard.press("Enter");
  await canvas.waitForFunction(()=>window.ink.canvas.marks.at(-1)?.text==="Keep the label");
  await canvas.mouse.click(100,360);
  await canvas.getByLabel("Text label").fill("Snap while typing");
  await canvas.evaluate(() => {
    window.ink.finishText=true;
    window.ink.revision++;
    window.send("live:changed",structuredClone(window.ink));
  });
  await canvas.waitForFunction(()=>window.ink.canvas.marks.at(-1)?.text==="Snap while typing");
  await canvas.keyboard.press("n");
  await canvas.waitForFunction(()=>window.ink.tool==="step");
  await canvas.mouse.click(65,60);
  await canvas.waitForFunction(()=>window.ink.canvas.marks.at(-1)?.tool==="step");
  await canvas.keyboard.press("Escape");
  await canvas.waitForFunction(()=>window.ink.tool===null);
  assert.equal(await canvas.evaluate(()=>window.commands.includes("get_snap_frame")),false);
  await canvas.evaluate(()=>{
    const icon=document.createElement("canvas");
    icon.width=180;icon.height=100;
    const ctx=icon.getContext("2d");
    ctx.fillStyle="#212c44";ctx.fillRect(0,0,180,100);
    ctx.fillStyle="#53b6ed";ctx.fillRect(0,0,180,20);
    ctx.fillStyle="#ddedff";ctx.fillRect(22,52,132,10);
    window.ink.flight={shotId:"1",durationMs:680,elapsedMs:0,image:icon.toDataURL(),
      source:{x:0,y:0,width:1200,height:750},target:{x:870,y:530,width:300,height:180}};
    window.ink.revision++;
    window.send("live:changed",structuredClone(window.ink));
  });
  const flying = canvas.locator(".ink-flight");
  await flying.waitFor();
  assert.equal(await flying.evaluate(el=>getComputedStyle(el).pointerEvents),"none");
  const frames=await flying.evaluate(async el=>{
    const sizes=[];
    for(let i=0;i<7;i++) {
      await new Promise(r=>requestAnimationFrame(r));
      const r=el.getBoundingClientRect();
      sizes.push([r.width,r.left,r.top,el.offsetWidth,el.offsetHeight]);
    }
    return sizes;
  });
  assert(frames.every(r=>r[3]===frames[0][3] && r[4]===frames[0][4] && r[3]<=540 && r[4]<=540));
  assert(frames[0][0]>frames.at(-1)[0] && frames[0][1]<frames.at(-1)[1],JSON.stringify(frames));
  if(process.argv.includes("--screenshots")) await canvas.screenshot({path:path.join(root,"target","ui-check","shot-flight.png"),omitBackground:true});
  await flying.waitFor({state:"hidden",timeout:2000});
  await canvas.close();
  console.log("Live toolbar fit five viewport sizes. All eight tools, snapping, pinning, text entry and Esc passed.");
}

async function testAnnotation(browser) {
  const page = await windowFor(browser, "snap", 1.25, 1536, 864, true);
  const key = key => page.keyboard.press(key);
  const button = name => page.getByRole("button", {name});
  await page.waitForFunction(() => window.commands.includes("snap_ready"));
  await page.mouse.move(100,120);
  await page.mouse.down();
  await page.mouse.move(420,760);
  await page.mouse.up();
  const edit = async () => {
    await button("Annotate").click();
    await page.waitForFunction(() => document.querySelector(".ow-snap__footer .ow-btn--primary:enabled"));
  };
  await edit();
  const editor = page.locator(".ow-snap__canvas");
  assert.deepEqual(await editor.evaluate(el => [el.width,el.height]),[400,800]);
  const rect = await editor.boundingBox();
  const xy = (x,y) => [rect.x + rect.width*x/400, rect.y + rect.height*y/800];
  const click = (x,y) => page.mouse.click(...xy(x,y));
  await key("b");
  await key("i");
  await key("s");
  await page.waitForFunction(() => window.infill && window.snapping === false);
  await click(100,100);
  await page.getByText("No markup annotations").waitFor();
  await key("p");
  await click(50,50);
  await key("h");
  await page.mouse.move(...xy(40,100));
  await page.mouse.down();
  await page.mouse.move(...xy(40,250),{steps:10});
  await page.mouse.move(...xy(180,250),{steps:10});
  await page.mouse.up();
  await key("t");
  const label = page.getByLabel("Text label");
  for (const cancel of ["Escape","Control+z"]) {
    await click(90,350);
    await label.fill("discard me");
    await key("Tab");
    assert(await label.isVisible());
    await key(cancel);
    assert.equal(await label.count(),0);
    await page.getByText("1 pen, 1 highlight", {exact:true}).waitFor();
  }
  await click(90,350);
  await label.fill("Save me • Español");
  await key("Enter");
  await page.getByText("1 pen, 1 highlight, 1 text", {exact:true}).waitFor();
  assert.equal(await page.evaluate(() => window.kept),undefined);
  await click(90,550);
  await label.fill("Click elsewhere to finish");
  await click(360,710);
  assert.equal(await label.count(),0);
  await page.getByText("1 pen, 1 highlight, 2 texts", {exact:true}).waitFor();
  await key("Control+z");
  await key("Control+z");
  await button("Back to selection").click();
  assert.equal(await button("Snap to edges").getAttribute("aria-pressed"),"false");
  await button("Whole screen").click();
  await edit();
  await key("Control+y");
  await page.getByText("1 pen, 1 highlight, 1 text", {exact:true}).waitFor();
  assert.equal(await button("Infill").getAttribute("aria-pressed"),"true");
  await button("Back to selection").click();
  await button("Keep screenshot").click();
  await page.waitForFunction(() => !!window.kept);
  assert.deepEqual(await page.evaluate(() => window.kept), [1920,1080]);
  const pixels = await page.evaluate(() => [
    window.keptPixel(175,200), window.keptPixel(165,325),
    window.keptPixel(255,275), window.keptPixel(220,515),
  ]);
  assert(pixels[0][0]>225 && pixels[0][1]<110, JSON.stringify(pixels));
  assert(pixels[1][0]>215 && pixels[1][1]<200, JSON.stringify(pixels));
  assert.deepEqual(pixels[2],[35,53,74,255]); // Inside the L, outside the highlighter stroke.
  assert(pixels[3][0]>220 && pixels[3][1]<110, JSON.stringify(pixels));
  await page.close();
  console.log("Portrait markup kept labels, pen, highlighter, preferences and history after changing the crop.");
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.OW_CHROMIUM_EXECUTABLE || undefined });
  try {
    if (process.argv.includes("--annotation")) return await testAnnotation(browser);
    await checkReadyWindow(browser);
    if (process.argv.includes("--ready")) return;
    await testWaveform(browser);
    await testDrawing(browser);
    await testRedaction(browser);
    await testAnnotation(browser);
    if(process.argv.includes("--drawing")) return;
    for (const scale of [1, 1.25, 1.5, 2]) {
      const page = await windowFor(browser, "walkthrough-column", scale, 324, Math.round(1040 * 0.74 / scale) + 28);
      const button = (name) => page.getByRole("button", { name, exact: true });
      const checkClock = async (stamp) => {
        const [total, section] = await page.evaluate(() => {
          const seconds = (selector) => {
            const [,m,s] = document.querySelector(selector).textContent.match(/(\d+):(\d+)/);
            return Number(m)*60 + Number(s);
          };
          return [seconds(".ow-live-status"), seconds(".ow-live-slot time")];
        });
        assert(Math.abs(total-section-stamp) <= 1, JSON.stringify({total,section,stamp}));
      };
      const hear = (level) => page.evaluate((n) => window.send("audio:level", { level:n, source:"mic" }), level);
      const speak = async (n) => {
        await page.evaluate(async (count) => {
          for (let i = 0; i < count; ++i) {
            window.send("audio:level", { level:0.54 + 0.38*Math.cos(i*0.77), source:"mic" });
            await new Promise((r) => setTimeout(r, 80));
          }
        }, n);
      };
      await button("Hold for note").waitFor();
      if (scale === 1.25) await speak(32);
      await hear(0.82);
      await page.locator(".ow-writing-row i").first().waitFor();
      await button("Hold for note").hover();
      await page.mouse.down();
      await page.locator(".ow-live-slot.is-note").waitFor();
      await hear(0.70);
      await page.locator(".ow-live-ticks.is-note i").first().waitFor();
      if (scale === 1.25) await speak(17);
      await page.mouse.up();
      await page.locator(".ow-live-slot.is-note").waitFor({state:"detached"});
      await button("Snap").click();
      await page.locator("figure img").waitFor();
      await page.evaluate(()=>window.send("walkthrough:shot-kept",{id:"guide",shotId:"1"}));
      await page.waitForFunction(()=>!!window.target);
      const target=await page.evaluate(()=>window.target);
      const card=await page.locator("figure").first().boundingBox();
      assert.equal(target.shotId,"1");
      for (const name of ["x","y","width","height"]) assert(Math.abs(target.target[name]-card[name])<2, JSON.stringify({scale,name,target,card}));
      await page.emulateMedia({reducedMotion:"reduce"});
      await page.evaluate(()=>{window.target=null;window.send("walkthrough:shot-kept",{id:"guide",shotId:"1"});});
      await page.evaluate(()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r()))));
      assert.equal(await page.evaluate(()=>window.target),null);
      await page.emulateMedia({reducedMotion:"no-preference"});
      await page.getByText("Note for the agent · 0:03 · not in the document").waitFor();
      assert.equal(await page.locator(".ow-closed-speech .ow-live-ticks svg path").count(),2);
      await page.evaluate(() => window.send("audio:level", { level: 0.88, source: "mic" }));
      await page.locator(".ow-live-ticks i").first().waitFor();
      if (scale === 1.25) await speak(56);
      await checkClock(5);
      for (const item of await page.locator("footer button").all()) {
        assert(await item.evaluate((b) => {
          const bounds = b.getBoundingClientRect();
          return bounds.x >= 14 && bounds.right <= innerWidth - 14 && bounds.bottom <= innerHeight - 14
            && b.clientWidth >= b.scrollWidth;
        }), await item.textContent());
      }
      if (process.argv.includes("--screenshots")) {
        await page.screenshot({ path: path.join(root, "target/ui-check/column-" + scale + ".png"), scale: "css" });
      }
      await button("Choose what to capture").click();
      assert.equal(await page.getByRole("menuitemradio").count(),4);
      if (process.argv.includes("--screenshots")) {
        await page.screenshot({ path: path.join(root, "target/ui-check/snap-menu-" + scale + ".png"), scale: "css" });
      }
      await page.getByRole("menuitemradio", { name: /In 3 seconds/ }).click();
      await page.getByTitle("Cancel countdown").click();
      await button("Choose what to capture").click();
      assert.equal(await page.getByRole("menuitemradio", { name: /In 3 seconds/ }).getAttribute("aria-checked"),"true");
      await page.keyboard.press("Escape");
      await button("Pause").click();
      await button("Resume").waitFor();
      assert(await button("Snap").isDisabled());
      await button("Undo last capture").click();
      await page.locator("figure").waitFor({ state: "detached" });
      await page.locator(".ow-writing .is-note i").first().waitFor();
      assert.equal(await page.locator(".ow-closed-speech").count(),0);
      await checkClock(0);
      const before = await page.locator(".ow-writing i").count();
      if (scale === 1.25) assert(await page.locator(".ow-writing svg path").count() >= 1);
      await hear(0.93);
      await page.waitForTimeout(160);
      assert.equal(await page.locator(".ow-writing i").count(),before);
      await button("Resume").click();
      await button("Pause").waitFor();
      // Reuse the fixture ID and image path to catch a stale removal cache.
      await button("Choose what to capture").click();
      await page.getByRole("menuitemradio", {name:/Whole screen/}).click();
      await page.locator("figure img").waitFor();
      assert.equal(await page.evaluate(() => window.chosen),"screen");
      const previews = await page.evaluate(() => window.commands.filter((cmd) => cmd === "get_walkthrough_preview").length);
      assert.equal(previews, 2);
      await button("Cancel").click();
      await button("Discard").waitFor();
      if (process.argv.includes("--screenshots")) {
        await page.screenshot({ animations: "disabled", path: path.join(root, "target/ui-check/column-cancel-" + scale + ".png"), scale:"css" });
      }
      await button("Keep").click();
      await button("Done").click();
      const cancelWriting = button("Cancel write-up");
      await cancelWriting.waitFor();
      assert.equal(await button("Discard").count(), 0);
      assert.equal(await button("Snap").count(), 0);
      await page.getByAltText("Saved step").waitFor();
      assert.equal(await page.evaluate(() => !!window.requestedFullImage), false);
      if (process.argv.includes("--screenshots")) {
        await page.screenshot({ animations: "disabled", path: path.join(root, "target/ui-check/column-writing-" + scale + ".png"), scale:"css" });
      }
      await cancelWriting.click();
      await page.getByText(/Stopping the write-up/).waitFor();
      assert(await cancelWriting.isDisabled());
      assert.deepEqual(await page.evaluate(() => window.stopped), {id:"guide",operation:"guide-auto"});
      await page.evaluate(() => window.finishWriting());
      await cancelWriting.waitFor({state:"hidden"});
      assert.equal(await page.evaluate(() => window.commands.includes("cancel_walkthrough")), false);
      await page.close();
      console.log("Walkthrough panel passed at", scale);
    }
    const snap = await windowFor(browser, "snap", 1, 960, 640);
    const copy = snap.getByRole("button", { name: "Copy image" });
    await copy.waitFor();
    if (process.argv.includes("--screenshots")) {
      await snap.screenshot({ path: path.join(root, "target/ui-check/standalone-snap.png") });
    }
    await copy.click();
    await snap.waitForFunction(() => !!window.copied);
    assert.deepEqual(await snap.evaluate(() => window.copied), [1920, 1080]);
    assert.deepEqual(await snap.evaluate(() =>
      window.commands.filter((cmd) => cmd.includes("walkthrough") || cmd.includes("capture"))), []);
    assert.equal(await snap.evaluate(() => window.commands.filter((cmd) => cmd === "get_snap_frame").length),1);
    await snap.close();
    for (const seconds of [0, 3665]) {
      const meeting = await windowFor(browser, "snap", 1.5, 1280, 720, false, seconds);
      await meeting.getByText(seconds ? /Meeting .*01:01:05/ : /Meeting .*00:00:00/).waitFor();
      await meeting.waitForFunction(() => window.commands.includes("snap_ready"));
      await meeting.mouse.move(200,120);
      await meeting.mouse.down();
      await meeting.mouse.move(800,480);
      await meeting.mouse.up();
      await meeting.getByText("900 × 540").waitFor();
      if (seconds) {
        await meeting.getByRole("button", {name:"Annotate"}).click();
        const save = meeting.getByRole("button", {name:"Save with recording"});
        await meeting.waitForFunction(() => document.querySelector(".ow-snap__footer .ow-btn--primary:enabled"));
        await save.click();
        await meeting.waitForFunction(() => !!window.kept);
        assert.deepEqual(await meeting.evaluate(() => window.kept), [900,540]);
      } else {
        await meeting.keyboard.press("Escape");
        await meeting.waitForFunction(() => !!window.dismissed);
        assert.equal(await meeting.evaluate(() => window.kept), undefined);
      }
      assert.equal(await meeting.evaluate(() => window.copied), undefined);
      assert.equal(await meeting.evaluate(() => window.commands.some(cmd => cmd.includes("walkthrough"))), false);
      await meeting.close();
    }
    console.log("Meeting Snap kept the timestamp and selection separate from the clipboard and guides.");
    for (const scale of [1,1.25,1.5,2]) {
      const width = Math.round(1920 / scale), height = Math.round(1080 / scale);
      const picker = await windowFor(browser, "snap", scale, width, height, true);
      await picker.getByRole("button", { name:"Keep screenshot" }).waitFor();
      await picker.waitForFunction(() => window.commands.includes("snap_ready"));
      await picker.mouse.move(300/scale+4,180/scale+3);
      await picker.mouse.down();
      await picker.mouse.move(1200/scale-6,720/scale-3);
      await picker.mouse.up();
      await picker.getByText("900 × 540").waitFor();
      if (process.argv.includes("--screenshots")) {
        await picker.screenshot({ path: path.join(root, "target/ui-check/snap-region-" + scale + ".png"), scale:"css" });
      }
      if (scale === 1) {
        await picker.getByRole("button", {name:"Annotate"}).click();
        const save = picker.getByRole("button", {name:"Keep screenshot"});
        await picker.waitForFunction(() => document.querySelector(".ow-snap__footer .ow-btn--primary:enabled"));
        const rect = await picker.locator(".ow-snap__canvas").boundingBox();
        assert(Math.abs(rect.width/rect.height - 900/540) < 0.01);
        await picker.mouse.move(rect.x + rect.width*0.25, rect.y + rect.height*0.25);
        await picker.mouse.down();
        await picker.mouse.move(rect.x + rect.width*0.75, rect.y + rect.height*0.75, {steps:6});
        await picker.mouse.up();
        if (process.argv.includes("--screenshots")) {
          await picker.screenshot({ path: path.join(root,"target/ui-check/snap-annotate.png"),scale:"css" });
        }
        await save.click();
      } else {
        await picker.evaluate(() => window.send("snap:keep",null));
      }
      await picker.waitForFunction(() => !!window.kept);
      assert.deepEqual(await picker.evaluate(() => window.kept),[900,540]);
      assert.deepEqual(await picker.evaluate(()=>window.selection),{x:300,y:180,width:900,height:540});
      assert.equal(await picker.evaluate(() => window.hasArrow),scale === 1, "saved arrow position");
      assert.equal(await picker.evaluate(() => window.copied),undefined);
      await picker.close();
    }
    const dropped = await windowFor(browser, "snap", 1, 960, 540, true);
    await dropped.getByRole("button",{name:"Keep screenshot"}).waitFor();
    await dropped.waitForFunction(() => window.commands.includes("snap_ready"));
    const drag = async (x,y,endX,endY) => {
      await dropped.mouse.move(x,y);
      await dropped.mouse.down();
      await dropped.mouse.move(endX,endY,{steps:4});
      await dropped.mouse.up();
    };
    await drag(630,380,200,160);
    await dropped.getByText("860 × 440").waitFor();
    await drag(250,240,270,260);
    const moved = await dropped.locator(".ow-picker-box").boundingBox();
    assert.deepEqual([moved.x, moved.y],[220,180]);
    await drag(650,400,660,420);
    await dropped.getByText("880 × 480").waitFor();
    await dropped.evaluate(() => window.send("snap:clear",null));
    await dropped.locator(".ow-picker-box").waitFor({state:"detached"});
    await dropped.keyboard.press("Escape");
    await dropped.waitForFunction(() => window.dismissed);
    assert.equal(await dropped.evaluate(() => window.kept),undefined);
    await dropped.close();
    console.log("Snap menu, cancellation, edge selection, repeated shortcut and annotation passed at four scales.");
    console.log("Standalone Snap kept the input dimensions and made no walkthrough calls.");
  } finally {
    await browser.close();
  }
})().catch((error) => { console.error(error); process.exitCode = 1; });
