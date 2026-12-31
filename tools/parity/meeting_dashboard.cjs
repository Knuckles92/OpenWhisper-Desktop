// Launched by ow-meeting's isolated loopback browser test.
// Only the fixture progress signals go to stdout. The Rust fixture supplies the next batch.
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const path = require("node:path");

// Synthetic mono silence. The isolated browser exercises real media metadata,
// seeking and playback without opening an audio device or reading saved audio.
async function mockRecording(page) {
  const wav = Buffer.alloc(44 + 8000 * 2 * 30);
  wav.write("RIFF", 0);
  wav.writeUInt32LE(wav.length - 8, 4);
  wav.write("WAVEfmt ", 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(8000, 24);
  wav.writeUInt32LE(16000, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write("data", 36);
  wav.writeUInt32LE(wav.length - 44, 40);
  let fail = false;
  await page.route(/\/api\/meetings\/[^/]+\/audio\?/, route => {
    if (fail) return route.fulfill({status:404,body:"No audio"});
    const range = route.request().headers().range?.match(/^bytes=(\d+)-(\d*)$/);
    const first = range ? Number(range[1]) : 0;
    const last = Math.min(Number(range?.[2] || wav.length - 1), wav.length - 1);
    const headers = { "Accept-Ranges":"bytes", "Cache-Control":"no-store" };
    if (range) headers["Content-Range"] = `bytes ${first}-${last}/${wav.length}`;
    return route.fulfill({status:range ? 206 : 200, contentType:"audio/wav", headers, body:wav.subarray(first, last + 1)});
  });
  return value => { fail = value; };
}

async function checkReplay(page, fail) {
  const audio = page.locator("#audioEl");
  const read = () => audio.evaluate(el => ({time:el.currentTime, paused:el.paused, src:el.src}));
  const bar = page.locator("#audioBar");
  await page.locator("#btnAudioExpand").click();
  await page.locator("#btnAudioForward").click();
  assert.equal((await read()).time,10);
  await page.locator("#btnAudioBack").click();
  assert.equal((await read()).time,0);
  await page.setViewportSize({width:390,height:844});
  assert(await bar.evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().left >= 0));
  await page.locator("#btnAudioClose").click();
  await page.setViewportSize({width:1280,height:720});
  await page.locator("#seg-sg_1 .seg-ts").click();
  await page.locator("#replayQuote").filter({hasText:"Review item 1"}).waitFor();
  await page.waitForFunction(() => !document.querySelector("#audioEl").paused);
  const playing = await read();
  assert(playing.time >= 2);
  await page.locator("#btnAudioExpand").click();
  const docked = await read();
  assert.equal(docked.src, playing.src);
  assert(docked.time >= playing.time && !docked.paused);
  await page.locator("#btnAudioExpand").click();
  await page.locator("#btnAudioClose").press("Escape");
  assert.equal((await read()).paused,true);
  assert.equal(await page.locator("#replayQuote").isVisible(),false);
  fail(true);
  await page.locator("#btnAudioExpand").click();
  await page.locator("#btnAudioReload").click();
  await page.locator("#btnAudioReload").filter({hasText:"Retry"}).waitFor();
  fail(false);
  await page.locator("#btnAudioReload").click();
  await page.waitForFunction(() => !document.querySelector("#audioEl").paused);
  assert((await read()).time >= docked.time);
  await page.locator("#btnAudioClose").click();
}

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
    const failRecording = await mockRecording(page);
    await page.goto(url.href);
    const rows = page.locator("#transcriptList .segment");
    try {
      await page.locator('#seg-sg_1').first().waitFor({state:"attached"});
      assert.equal(await rows.count(),550);
      await checkReplay(page, failRecording);
      await page.locator('#voiceHead').click();
      assert.match(await page.locator('#voiceExamples').innerText(), /Cleo, mark that as a decision/);
      await page.locator('#dismissVoiceHelp').click();
      assert.equal(await page.locator('#voiceHelp').isVisible(),false);
      await page.locator('#btnBrief').click();
      await page.locator('#meetingBrief').fill('Check the levels before Friday');
      await page.locator('#briefForm button[type="submit"]').click();
      await page.locator('#summaryBody').getByText('Check the levels before Friday', {exact:false}).waitFor();
      await page.locator('#moments').getByRole('button',{name:/Mix review/}).click();
      await page.locator('#seg-sg_1.highlight').waitFor();
      await page.locator('#btnTheme').click();
      for (const design of ['sunlit','sage','original','focus','studio']) {
        await page.locator('#displayDesign').selectOption(design);
        assert.equal(await page.locator('html').getAttribute('data-design'), design);
      }
      for (const mode of ['dark','light']) {
        await page.locator('#displayTheme').selectOption(mode);
        assert.equal(await page.locator('html').getAttribute('data-theme'), mode);
      }
      await page.locator('#displayTheme').selectOption('system');
      await page.locator('#appearance button').click();
      await page.locator('#btnRoom').click();
      assert.match(await page.locator('#roomBody').innerText(), /Review item 550/);
      assert.match(await page.locator('#roomBody').innerText(), /Approve the revised mix/);
      assert.equal(await page.locator('#roomTopics').innerText(), 'Mix review');
      await screenshot('room');
      await page.locator('#exitRoom').click();
      assert.equal(await page.locator('#roomDisplay').isVisible(),false);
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
      const switchPane = async name => {
        const tab = page.locator('#pocket').getByRole('button',{name,exact:true});
        await tab.click();
        assert.equal(await tab.getAttribute('aria-pressed'),'true');
      };
      await switchPane('Notes');
      await page.locator('[data-card=live_notes]').waitFor();
      assert.equal(await page.locator('.pane-transcript').isVisible(),false);
      await switchPane('People');
      await page.locator('#participantsBody').waitFor();
      await switchPane('Captured');
      await page.locator('[data-card=action_items]').waitFor();
      await page.locator('#ledger [data-filter=action_items]').click();
      assert.equal(await page.locator('[data-card=decisions]').isVisible(),false);
      await page.locator('[data-card=action_items]').getByText('Morgan · Due Friday').waitFor();
      await page.locator('#ledger [data-filter=all]').click();
      await switchPane('Live');
      await page.locator('.pane-transcript').waitFor();
      await page.locator('#spotlightItems').getByText('Deliver the master',{exact:false}).first().click();
      assert.equal(await page.locator('#pocket [data-pane=captured]').getAttribute('aria-pressed'),'true');
      await switchPane('Live');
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
      assert.equal(await guest.locator('#btnBrief').count(),0);
      await guest.locator('#summaryBody').getByText('Check the levels before Friday',{exact:false}).waitFor();
      assert.equal(await guest.locator('#audioBar').isVisible(),false);
      await page.locator('#transcriptSearch').fill('Final');
      await page.locator('#transcriptSearch').selectText();
      await page.locator('#offerCorrection').click();
      assert.equal(await page.locator('#correctionSource').textContent(),'Final');
      // isDisabled() follows the enclosing label to its select. Check the option itself.
      assert.equal(await page.locator('#correctionScope option[value="once"]').evaluate(option => option.disabled),true);
      assert.equal(await page.locator('#correctionScope').inputValue(),'');
      await page.locator('#correctionTarget').fill('Last');
      await page.locator('#saveCorrection').click();
      await page.locator('#correctionError').filter({hasText:'Choose the whole meeting'}).waitFor();
      await page.locator('#correctionScope').selectOption('all');
      await page.locator('#saveCorrection').click();
      await guest.locator('#seg-sg_final .seg-text').filter({hasText:'Last transcript'}).waitFor({state:'attached'});
      await page.locator('#btnUndo').click();
      await page.locator('#transcriptSearch').fill('');
      await page.locator('#btnEditSummary').click();
      await page.locator('#summaryTextarea').fill('Draft while the guest edits');
      const sharedDraft = page.locator('[data-add-card=user_notes] input');
      await sharedDraft.fill('Unsent note while the guest edits');
      await guest.locator('#summaryBody .summary-text').selectText();
      await guest.locator('#offerCorrection').click();
      await guest.locator('#correctionNote').fill('Retain the review context.');
      await guest.locator('#saveCorrection').click();
      await page.locator('.card-item-text').filter({hasText:'Retain the review context.'}).waitFor();
      assert.equal(await page.locator('#summaryTextarea').inputValue(),'Draft while the guest edits');
      assert.equal(await sharedDraft.inputValue(),'Unsent note while the guest edits');
      await sharedDraft.fill('');
      await page.locator('#btnCancelSummary').click();
      const byBoth = text => Promise.all([page, guest].map(p =>
        p.locator('#seg-sg_final .seg-text').filter({hasText:text}).waitFor({state:'attached'})));
      for (const scope of ['once', 'all']) {
        await page.locator('#seg-sg_final .seg-text').evaluate(line => {
          const range = document.createRange();
          range.setStart(line.firstChild, 0);
          range.setEnd(line.firstChild, 5);
          document.getSelection().removeAllRanges();
          document.getSelection().addRange(range);
        });
        await page.locator('#offerCorrection').click();
        assert.equal(await page.locator('#correctionSource').textContent(), 'Final');
        await page.locator('#correctionTarget').fill('Revised');
        await page.locator('#correctionScope').selectOption(scope);
        await page.locator('#saveCorrection').click();
        await byBoth('Revised transcript');
        await page.locator('#btnUndo').click();
        await byBoth('Final transcript');
      }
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
      assert.equal(await guest.locator('[data-person],[data-speaker]').count(),0);
      const speaker = async value => {
        await page.locator('#seg-sg_3 [data-speaker]').click();
        await page.locator('#personSelect').selectOption(value);
        await page.locator('#personSave').click();
        await page.locator('#personDialog').waitFor({state:'hidden'});
      };
      const named = name => Promise.all([page,guest].map(p =>
        p.locator('#seg-sg_3 .speaker-tag').filter({hasText:name}).waitFor({state:'attached'})));
      await speaker('p_me');
      await page.locator('#participantsBody [data-person=p_me]').click();
      await page.locator('#personName').fill(' ');
      await page.locator('#personSave').click();
      await page.locator('#personError').filter({hasText:'Enter a name'}).waitFor();
      await page.locator('#personName').fill('Alex');
      await page.locator('#personSave').click();
      await named('Alex');
      await speaker('');
      await named('Others');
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
      await page.locator('#btnSkipFinalization').waitFor();
      await page.locator('#finalization').waitFor();
      assert.equal(await guest.locator('#btnSkipFinalization').isVisible(),false);
      await page.locator('#btnSkipFinalization').click();
      await status('ENDED');
      assert.equal(await page.locator('#btnSkipFinalization').isVisible(),false);
      assert.equal(await page.locator('#btnAudioCheck').isVisible(),false);
      assert.equal(await page.locator('#agentActivity').innerHTML(),"");
      await page.waitForFunction(() => new URL(location).searchParams.has('history'));
      assert.equal(await page.locator('#btnEndMeeting').isVisible(),false);
      assert.equal(await page.locator('#btnReturnLive').isVisible(),false);
      assert.equal(await guest.locator('#btnReturnLive').isVisible(),false);
      await page.locator('#seg-sg_final').waitFor({state:'attached'});
      assert.equal(await rows.count(),552);
      const report = page.locator('#meetingReport');
      const picker = report.getByLabel('Report view');
      assert.deepEqual(await picker.locator('option').allTextContents(), ['Ribbon','Brief','Signal','Editorial','Handoff']);
      assert.equal(await report.locator('.report-track [data-start]').count() >= 552, true);
      await report.getByText('Mix decisions', {exact:false}).first().waitFor();
      await picker.selectOption('brief');
      await report.getByText('Who owes what').waitFor();
      await picker.selectOption('signal');
      await report.getByText('Three minutes worth hearing').waitFor();
      await picker.selectOption('editorial');
      await report.getByRole('navigation',{name:'Report sections'}).waitFor();
      await picker.selectOption('handoff');
      await report.getByRole('heading',{name:'Morgan'}).waitFor();
      await page.evaluate(() => {
        Object.defineProperty(navigator,'clipboard',{ configurable:true, value:{
          writeText:async text => { window.copiedDraft=text; }
        }});
        window.print = () => {
          const copy = document.querySelector('.meeting-print');
          window.printedReport = {scope:document.body.dataset.printScope, title:document.title,
            turns:copy.querySelectorAll('.report-turn').length, text:copy.textContent};
          window.dispatchEvent(new Event('afterprint'));
        };
      });
      await report.getByRole('button',{name:'Copy email'}).click();
      assert.match(await page.evaluate(() => window.copiedDraft),/Morgan[\s\S]*Deliver the master.*Friday/);
      assert.match(await report.getByText('Open in email app').getAttribute('href'),/^mailto:\?subject=/);
      const originalTitle = await page.title();
      for (const [label,scope,count] of [['Summary','summary',0],['Full meeting','full',552]]) {
        await report.getByRole('button',{name:label,exact:true}).click();
        const printed = await page.evaluate(() => window.printedReport);
        assert.equal(printed.scope,scope);
        assert.equal(printed.turns,count);
        assert.match(printed.text,/Deliver the master/);
        assert.equal(await page.title(),originalTitle);
        assert.equal(await page.locator('.meeting-print').count(),0);
      }
      await screenshot("handoff");
      const review = page.locator('#reviewPanel');
      assert.equal(await guest.locator('#reviewPanel').isVisible(),false);
      await review.getByRole('button',{name:'Skip'}).click();
      await review.getByRole('button',{name:'Reopen'}).click();
      const deadline = review.getByLabel(/Agreed deadline/);
      await deadline.fill('Monday');
      await review.getByText('Save clarification').click();
      await review.getByText(/Update the wording/).waitFor();
      assert.equal(await deadline.inputValue(),'Monday');
      await review.getByLabel('Corrected insight wording').fill('Deliver the master on Monday');
      await review.getByText('Save clarification').click();
      await report.locator('.report-corrections').filter({hasText:'Monday'}).waitFor();
      await page.reload();
      await page.locator('#seg-sg_final').waitFor({state:'attached'});
      assert.equal(await picker.inputValue(),'handoff');
      await report.locator('.report-owners').filter({hasText:'Due Monday'}).waitFor();
      assert.equal(await rows.count(),552);
      assert.equal(await page.locator('#audioBar').isVisible(),false);
      await screenshot("saved");
      await page.setViewportSize({width:390,height:844});
      await switchPane('Transcript');
      await page.locator('#seg-sg_3 .speaker-tag').filter({hasText:'Others'}).waitFor();
      assert.equal(await page.locator('#seg-sg_3').getByText('Pinned').count(),1);
      await switchPane('People');
      await page.locator('#participantsBody').filter({hasText:'Alex'}).waitFor();
      await switchPane('Report');
      await report.waitFor();
      await page.setViewportSize({width:1280,height:720});
      await page.locator('#reportRequestInput').fill('Write a handoff');
      await page.locator('#btnGenerateReport').click();
      const reports = page.locator('#reportsList');
      await reports.getByText('running').waitFor();
      assert(await page.locator('#btnGenerateReport').isDisabled());
      assert.equal(await reports.getByRole('link').count(),0);
      console.log('report');
      await reports.getByText('The corrected date is Monday.').waitFor();
      const draft = await page.request.get(await reports.getByRole('link').evaluate(a => a.href));
      assert.equal(draft.status(),200);
      assert.match(await draft.text(),/^# Handoff ready/);
      page.once('dialog',d => d.accept());
      await reports.getByRole('button',{name:'Delete'}).click();
      await reports.locator('.report-card').waitFor({state:'detached'});
      await page.locator('#btnHistory').click();
      const more = page.getByRole("button",{name:"Load more meetings"});
      await more.waitFor();
      assert.equal(await page.locator('.history-row').count(),50);
      await more.click();
      await page.locator('[data-open-meeting="past_00"]').waitFor();
      assert.equal(await page.locator('.history-row').count(),56);
      await page.locator('#historySearch').fill('approved the revised mix');
      await page.getByLabel('Search mode').selectOption('semantic');
      await page.locator('.history-hit').first().waitFor();
      await page.locator('#historyMessage').filter({hasText:/local|keyword/i}).waitFor();
      await page.getByLabel('Search mode').selectOption('keyword');
      await page.locator('.history-hit').first().waitFor();
      await page.getByLabel('Search mode').selectOption('meetings');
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
      page.once('dialog',d => d.dismiss());
      await page.getByRole('button',{name:'Delete meeting'}).click();
      assert.match(await page.locator('#meetingTitle').innerText(),/Earlier review 54/);
      page.once('dialog',d => d.accept());
      await page.getByRole('button',{name:'Delete meeting'}).click();
      await page.locator('#historyModal').waitFor();
      await page.getByRole("button",{name:"Load more meetings"}).waitFor();
      assert.equal(await page.locator('[data-open-meeting="past_54"]').count(),0);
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
