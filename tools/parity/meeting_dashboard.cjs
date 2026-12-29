// Launched by ow-meeting's isolated loopback browser test.
// Only the fixture progress signals go to stdout. The Rust fixture supplies the next batch.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

async function main() {
  const url = new URL(process.env.OW_TEST_DASHBOARD);
  assert.equal(url.hostname, "127.0.0.1");
  const browser = await chromium.launch({headless:true});
  try {
    const page = await browser.newPage({ viewport: {width:1280, height:720} });
    page.setDefaultTimeout(12000);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    const screenshot = async label => {
      if (process.env.OW_DASHBOARD_SCREENSHOTS) {
        await page.screenshot({path:path.join(process.env.OW_DASHBOARD_SCREENSHOTS, "dashboard-" + label + ".png")});
      }
    };
    await page.goto(url.href);
    const rows = page.locator("#transcriptList .segment");
    try {
      await page.locator('#seg-sg_1').first().waitFor({state:"attached"});
      assert.equal(await rows.count(),550);
      await page.locator('[data-edit-seg="sg_550"]').click();
      await page.locator("#editSegInput").fill("An unfinished edit");
      await page.locator('[data-jump-seg="sg_1"]').waitFor({state:"attached"});
      const editing = await page.locator("#editSegInput").elementHandle();
      console.log("loaded");
      await page.locator("#seg-sg_551").waitFor({state:"attached"});
      assert.equal(await editing.evaluate(input => input.isConnected),true);
      console.log("appended");
      await page.locator("#seg-sg_0").waitFor({state:"attached"});
      assert.equal(await rows.first().getAttribute("data-seg-id"),"sg_0");
      assert.equal(await page.locator("#editSegInput").inputValue(),"An unfinished edit");
      await page.locator('[data-cancel-seg]').click();
      console.log("edited");
      await page.locator("#seg-sg_final").waitFor({state:"attached"});
      assert.equal(await rows.count(),552);
      assert.equal(await page.locator("#seg-sg_0").count(),0);
      assert.equal(await rows.first().locator(".seg-text").textContent(),"Final transcript");
      const anchor = page.locator('[data-jump-seg="sg_decision"]');
      await anchor.waitFor();
      assert.equal(await page.getByText("Unverified draft only").count(),0);
      await anchor.click();
      await page.locator("#seg-sg_decision.highlight").waitFor();
      await page.waitForFunction(() => {
        const row = document.querySelector("#seg-sg_decision").getBoundingClientRect();
        const panel = document.querySelector("#transcriptScroll").getBoundingClientRect();
        return row.top >= panel.top && row.bottom <= panel.bottom;
      });
      for (const [width,height] of [[1280,720],[960,650],[650,660],[390,844]]) {
        await page.setViewportSize({width,height});
        await page.locator("#insightsScroll").evaluate(el => { el.scrollTop = 0; });
        await screenshot(String(width));
        const issues = await page.evaluate(() => {
          const issues = [];
          for (const el of document.querySelectorAll('.insights-scroll, .pane, .topbar, .card, .workspace, .app-shell')) {
            if (el.offsetWidth && el.scrollWidth > el.clientWidth+2) issues.push(el.id || el.className);
          }
          for (const el of document.querySelectorAll('#summaryCard,#questionsCard,#reportsCard')) {
            if (el.offsetWidth && (el.offsetHeight < 75 || el.scrollHeight > el.clientHeight+2)) issues.push(el.id);
          }
          return issues;
        });
        assert.deepEqual(issues,[], "Overflow at " + width + ": " + issues.join(", "));
      }
      await page.setViewportSize({width:1280,height:720});
      const guest = await browser.newPage({viewport:{width:650,height:700}});
      guest.setDefaultTimeout(10000);
      guest.on('pageerror', e => errors.push(e.message));
      const guestUrl = new URL(process.env.OW_TEST_GUEST);
      assert.equal(guestUrl.origin,url.origin);
      await guest.goto(guestUrl.href);
      await guest.locator('#guestNameInput').fill('Sam');
      await guest.locator('#guestNameInput').press('Enter');
      await guest.locator('#seg-sg_final').waitFor({state:'attached'});
      assert.equal(await guest.locator('#btnHistory').isVisible(),false);
      console.log("replaced");
      for (const p of [page,guest]) {
        await p.getByText("Bookmark saved", {exact:true}).first().waitFor();
        assert.equal(await p.getByText("Bookmark saved", {exact:true}).count(),1);
        const strip = p.locator('#previewStrip');
        await strip.getByRole('status').filter({hasText:'Microphone unavailable'}).waitFor();
        assert.match(await strip.innerText(), /Me Can you hear the mix\?/);
        assert.match(await strip.innerText(), /Others Yes, the levels sound good\./);
      }
      await page.locator('#agentActivity').getByText('Reviewing the discussion').first().waitFor();
      assert.equal(await guest.locator('#agentActivity').innerHTML(),"");
      assert.equal(await guest.locator('#btnAudioCheck').isVisible(),false);
      await page.locator('#btnAudioCheck').click();
      assert(await page.locator('#micCheck').isDisabled());
      const done = () => page.getByRole('button',{name:'Done',exact:true}).click();
      await done();
      await screenshot("captions");
      await page.locator('[data-ch=loopback]').click();
      assert.doesNotMatch(await page.locator('#previewStrip').innerText(),/Me /);
      await page.locator('[data-ch=all]').click();
      console.log("commit");
      for (const p of [page,guest]) {
        await p.getByText("Transcription is catching up.").waitFor();
        await p.locator('#previewStrip [role=status]').waitFor({state:'detached'});
        const strip = await p.locator('#previewStrip').innerText();
        assert.doesNotMatch(strip,/Me |Stale words|Microphone unavailable/);
        assert.match(strip,/Others Yes/);
      }
      await page.locator('#btnAudioCheck').click();
      await page.locator('#micCheck').click();
      await page.locator('#loopbackCheck').click();
      await page.getByText('Speak into the microphone now', {exact:false}).waitFor();
      console.log('signal');
      await page.locator('#micResult').filter({hasText:'Audio signal detected'}).waitFor();
      await screenshot("audio-check");
      await page.locator('#micCheck').click();
      console.log('changed');
      await page.locator('#micResult').filter({hasText:'Speak for five seconds'}).waitFor();
      await page.locator('#loopbackResult').filter({hasText:'No signal detected'}).waitFor();
      await done();
      const status = state => Promise.all([page,guest].map(p =>
          p.locator('#meetingStatusPill').filter({hasText:state}).waitFor()));
      await page.locator('#btnPauseResume').click();
      await status('PAUSED');
      await page.locator('#btnAudioCheck').click();
      assert(await page.locator('#micCheck').isDisabled());
      assert(await page.locator('#loopbackCheck').isDisabled());
      await done();
      for (const p of [page,guest]) assert.equal(await p.locator('#previewStrip').isVisible(), false);
      await page.locator('#btnPauseResume').click();
      await status('LIVE');
      page.once('dialog', dialog => dialog.accept());
      await page.locator('#btnEndMeeting').click();
      await status('ENDED');
      assert.equal(await page.locator('#btnAudioCheck').isVisible(),false);
      assert.equal(await page.locator('#agentActivity').innerHTML(),"");
      await page.waitForFunction(() => new URL(location).searchParams.has('history'));
      assert.equal(await page.locator('#btnEndMeeting').isVisible(),false);
      assert.equal(await page.locator('#btnReturnLive').isVisible(),false);
      assert.equal(await guest.locator('#btnReturnLive').isVisible(),false);
      await page.locator('#seg-sg_final').waitFor({state:'attached'});
      assert.equal(await rows.count(),552);
      await page.reload();
      await page.locator('#seg-sg_final').waitFor({state:'attached'});
      assert.equal(await rows.count(),552);
      assert.equal(await page.locator('#audioBar').isVisible(),false);
      await screenshot("saved");
      await page.locator('#btnHistory').click();
      const more = page.getByRole("button",{name:"Load more meetings"});
      await more.waitFor();
      assert.equal(await page.locator('.history-row').count(),50);
      await more.click();
      await page.locator('[data-open-meeting="past_00"]').waitFor();
      assert.equal(await page.locator('.history-row').count(),56);
      await page.locator('#historySearch').fill('approved the revised mix');
      await page.locator('#historySearch').press('Enter');
      await page.waitForFunction(() => document.querySelectorAll('.history-row').length === 1);
      await page.locator('.history-row').click();
      await page.locator('#seg-sg_final').waitFor({state:'attached'});
      await page.locator('#btnHistory').click();
      await page.getByRole("button",{name:"Load more meetings"}).waitFor();
      await page.setViewportSize({width:390, height:844});
      await screenshot("history");
      await page.locator('[data-open-meeting="past_54"]').click();
      await page.locator('#meetingTitle').filter({hasText:"Earlier review 54"}).waitFor();
      assert.equal(await rows.count(),0);
      assert.deepEqual(errors,[]);
    } catch (e) {
      await screenshot("failure");
      console.error("Dashboard errors",errors,"segments",await rows.count());
      throw e;
    }
  } finally {
    await browser.close();
  }
}

main().catch(e => {console.error(e);process.exitCode=1;});
