/* Native dashboard report views. The dashboard never sends the document to a print service. */
'use strict';
// Shared by the live cards and all report views, including the print output.
function meetingItemLabels(st, item) {
  const check = st.citation_checks?.[item.id] || item.data?.citation_check;
  const labels = [];
  if (check && (check.revision == null || check.revision === item.revision)) {
    const status = check.invalidated ? 'stale' : check.status ||
      (check.supported ? 'supported' : item.evidence?.length ? 'unsupported' : 'missing');
    const label = {supported:'Citation supports claim', contradicted:'Citation conflicts with claim',
      unsupported:'Check citation', missing:'Missing citation', uncertain:'Citation uncertain',
      unavailable:'Citation check unavailable', stale:'Citation needs recheck'}[status];
    if (label) labels.push(label);
  }
  const review = st.review?.items?.find(r => r.item_id === item.id);
  const state = review?.status || item.data?.review?.state;
  if (state === 'open' || state === 'unsupported') labels.push('Needs verification');
  else if (state === 'skipped' || state === 'provisional') labels.push('Provisional');
  else if (state === 'human' || review?.note) labels.push('User clarified');
  if (item.author_id === 'voice_command') labels.push(item.card === 'live_notes' ? 'Spoken note' : 'Spoken request');
  if (item.answer_source) labels.push(item.answer_source === 'audio' ? 'Answered in the room' : 'Answered by a participant');
  return labels;
}
function createMeetingReport({root, audio, seek, jump, toast, markdown, cards}) {
  const labels = new Map([['ribbon','Ribbon'], ['brief','Brief'], ['signal','Signal'],
    ['editorial','Editorial'], ['handoff','Handoff']]);
  const viewKey = 'ow_report_view';
  let selected, removeClock, finishPrint;
  try { selected = localStorage.getItem(viewKey); } catch {}
  const node = (tag, cls, ...children) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    e.append(...children.filter(x => x != null));
    return e;
  };
  function button(text, action, cls = 'btn btn-sm') {
    const b = node('button', cls, text);
    b.type = 'button';
    b.onclick = action;
    return b;
  }
  function rich(text) {
    const box = node('div', 'report-prose');
    box.innerHTML = markdown(String(text || ''));
    return box;
  }
  function clock(at) {
    const s = Math.round(Math.max(0, at));
    return Math.floor(s/60) + ':' + String(s%60).padStart(2, '0');
  }
  function copy(text, label) {
    return button(label, async event => {
      const target = event.currentTarget;
      try {
        await navigator.clipboard.writeText(text);
        target.textContent = 'Copied';
        setTimeout(() => { target.textContent = label; }, 2000);
      } catch {
        toast('Clipboard unavailable. Select the text and copy it instead.', true);
        const area = node('textarea', 'input', text);
        area.readOnly = true;
        area.rows = 6;
        area.setAttribute('aria-label', 'Text to copy');
        target.replaceWith(area);
        area.select();
      }
    });
  }
  function render(app, complete) {
    finishPrint?.();
    removeClock?.();
    removeClock = null;
    root.replaceChildren();
    const st = app.state;
    const available = st && (st.status === 'ended' || ['complete','completed'].includes(st.finalization?.status));
    root.classList.toggle('hidden', !available);
    if (!available) return;
    const raw = st.runtime?.report_views ?? st.report_views;
    const configured = ['ribbon', 'brief', 'signal'];
    const allowed = Array.isArray(raw) ? [...new Set(raw.filter(k => configured.includes(k)))] : configured;
    if (!allowed.length) allowed.push('ribbon');
    allowed.push('editorial','handoff');
    const active = allowed.includes(selected) ? selected : allowed.includes('ribbon') ? 'ribbon' : allowed[0];
    const title = st.title || app.archive?.display_title || 'Meeting';
    const turns = app.segments;
    const segs = new Map(turns.map(s => [s.id, s]));
    const people = new Map((st.participants || []).map(p => [p.id,p.display_name]));
    const names = (st.participants || []).map(p => p.display_name + (p.is_provisional ? ' (suggested)' : '')).join(', ');
    const who = seg => people.get(seg.speaker_participant_id) || seg.speaker_label || (seg.channel === 'mic' ? 'Me' : 'Others');
    const owner = item => people.get(item.data?.owner_participant_id) || String(item.data?.owner || item.data?.owner_name || '').trim();
    const due = item => item.data?.deadline || item.data?.due_date;
    const alive = kind => (st.cards?.[kind] || []).filter(i => i.status !== 'removed');
    const sorted = kind => alive(kind).sort((a,b) => Number(!!b.pinned)-Number(!!a.pinned) ||
      String(b.updated_at || '').localeCompare(String(a.updated_at || '')));
    const decisions = sorted('decisions'), actions = sorted('action_items'), risks = sorted('risks');
    const questions = (st.questions || []).filter(q => q.status === 'open');
    const answered = (st.questions || []).filter(q => q.status === 'resolved' && q.answer_text);
    const pulses = [...(st.highlights || [])].sort((a,b) => a.start_s-b.start_s);
    const summary = (st.rolling_summary || '').trim();
    const lede = (summary.match(/[^.!?]+[.!?]+|[^.!?]+$/g) || [summary]).slice(0,2).join(' ').trim();
    const length = turns.reduce((end, s) => Math.max(end,s.end_s || 0), 0);
    const play = app.role === 'host' && app.hasAudio !== false;
    const day = new Date(st.started_at);
    const when = [Number.isFinite(day.getTime()) ? day.toLocaleDateString(undefined,{month:'short',day:'numeric',year:'numeric'}) : '',
      length ? Math.max(1,Math.round(length/60)) + ' min' : ''].filter(Boolean).join(' · ');
    const evidence = item => (item.evidence || []).map(id => segs.get(id)).filter(Boolean);
    function at(item) {
      if (Number.isFinite(item.data?.start_s)) return item.data.start_s;
      return evidence(item).reduce((t,s) => t == null ? s.start_s : Math.min(t,s.start_s), null);
    }
    function stamp(second, text, label) {
      if (second == null) return null;
      return play ? button(clock(second), () => seek(second,text,label), 'report-time')
        : node('time','report-time',clock(second));
    }
    function citations(item) {
      return evidence(item).map(seg => {
        const b = button('↗ ' + clock(seg.start_s), () => jump(seg.id), 'report-source no-print');
        b.title = who(seg) + ' · ' + seg.text;
        b.setAttribute('aria-label','Find source at ' + clock(seg.start_s) + ' · ' + who(seg));
        return b;
      });
    }
    function line(item, kind = '') {
      const meta = [kind, owner(item), due(item) ? 'Due ' + due(item) : '', item.data?.severity,
        ...meetingItemLabels(st, item)].filter(Boolean);
      return node('li','report-item',stamp(at(item),item.text,kind),
        node('div','',rich(item.text),item.answer_text && rich(item.answer_text),
          meta.length ? node('small','',meta.join(' · ')) : null, ...citations(item)));
    }
    function section(name, items, empty) {
      if (!items.length && !empty) return null;
      return node('section','report-block',node('h3','',name),
        items.length ? node('ul','report-lines',...items.map(x => line(x))) : node('p','muted',empty));
    }
    function heading(name = title) {
      return node('header','report-heading',node('small','',when),node('h2','',name),
        node('p','muted',names));
    }
    function corrections() {
      const notes = (st.review?.items || []).filter(i => i.status !== 'skipped' && i.note?.trim());
      return notes.length ? node('aside','report-corrections',node('strong','','Review corrections'),
        ...notes.map(i => node('p','',i.note,...citations(i)))) : null;
    }

    // One recording element serves both the transcript and the report playhead.
    function minimap() {
      const duration = Math.max(length,1);
      const track = node('div','report-track');
      const names = new Map();
      const bars = turns.map(seg => {
        const bar = node('i');
        const span = Math.max(.4,seg.end_s-seg.start_s);
        const name = who(seg);
        if (!names.has(name)) names.set(name,['accent','blue','clay','purple','warn'][names.size%5]);
        bar.style.background = 'var(--' + names.get(name) + ')';
        bar.style.left = (100*seg.start_s/duration) + '%';
        bar.style.width = Math.max(.35,100*span/duration) + '%';
        bar.style.height = (18 + Math.min(40,span*1.9)) + 'px';
        bar.title = clock(seg.start_s) + ' · ' + name + ' · ' + seg.text.slice(0,110);
        bar.dataset.start = seg.start_s;
        track.append(bar);
        return bar;
      });
      for (const [kind,items] of [['Decision',decisions],['Risk',risks],['Commitment',actions]]) {
        for (const item of items) {
          const t = at(item);
          if (t == null) continue;
          const marker = node('i','report-marker');
          marker.dataset.kind = kind;
          marker.dataset.start = t;
          marker.title = kind + ' · ' + clock(t) + ' · ' + item.text;
          marker.style.left = Math.min(99,t/duration*100) + '%';
          track.append(marker);
        }
      }
      if (play) {
        const head = node('b','report-playhead');
        track.append(head);
        track.tabIndex = 0;
        track.setAttribute('role','slider');
        track.setAttribute('aria-label','Recording timeline');
        track.setAttribute('aria-valuemin','0');
        track.setAttribute('aria-valuemax',duration);
        let previous;
        const tick = () => {
          const now = Math.min(duration, audio.currentTime || 0);
          head.hidden = !now && audio.paused;
          head.style.left = now/duration*100 + '%';
          track.setAttribute('aria-valuenow',now);
          track.setAttribute('aria-valuetext', clock(now));
          const idx = turns.findLastIndex(s => s.start_s <= now && Math.max(s.end_s,s.start_s+.4) > now);
          previous?.classList.remove('playing');
          previous = head.hidden ? undefined : bars[idx];
          previous?.classList.add('playing');
        };
        audio.addEventListener('timeupdate',tick);
        removeClock = () => audio.removeEventListener('timeupdate',tick);
        tick();
        const go = t => seek(Math.min(duration,Math.max(0,t)),title,'Timeline');
        track.onclick = e => {
          const bounds = track.getBoundingClientRect();
          go(e.target.dataset.start != null ? Number(e.target.dataset.start) : (e.clientX-bounds.left)/bounds.width*duration);
        };
        track.onkeydown = e => {
          const t = audio.currentTime || 0;
          const keys = new Map([['ArrowLeft',t-5],['ArrowDown',t-5],['ArrowRight',t+5],['ArrowUp',t+5],
            ['PageUp',t+30],['PageDown',t-30],['Home',0],['End',duration]]);
          if (keys.has(e.key)) { e.preventDefault(); go(keys.get(e.key)); }
        };
      }
      return node('div','report-map',track,node('div','report-axis',...[0,.25,.5,.75,1].map(f => node('time','',clock(f*duration)))));
    }

    function ribbon() {
      const beats = alive('timeline').sort((a,b) => (at(a) ?? Infinity) - (at(b) ?? Infinity));
      const groups = new Map(beats.map(b => [b, []]));
      const extras = [];
      for (const [kind,items] of [['Decided',decisions],['Watch',risks],['Owed',actions]]) {
        for (const item of items) {
          const t = at(item);
          const beat = t == null ? null : beats.findLast(b => at(b) != null && at(b) <= t);
          (groups.get(beat) || extras).push(line(item,kind));
        }
      }
      const body = node('div','report-ribbon',heading(),minimap());
      if (!beats.length) body.append(node('p','muted','No timeline entries were recorded for this meeting.'));
      const notes = alive('live_notes');
      for (const [beat,lines] of groups) {
        const time = at(beat);
        const note = time == null ? null : notes.find(n => at(n) != null && Math.abs(at(n)-time) <= 30);
        body.append(node('section','report-block',node('h3','',stamp(time,beat.text,'Topic'),beat.text),
          ...citations(beat),note && rich(note.text),node('ul','report-lines',...lines)));
      }
      if (extras.length) body.append(node('section','report-block',node('h3','','Additional insights'),node('ul','report-lines',...extras)));
      return body;
    }
    function brief() {
      return node('div','report-brief',heading(),rich(summary),section('What was decided',decisions),
        section('Who owes what',actions),section('What to watch',risks),section('Answered questions',answered),
        section('Still open',questions),section('Key points',sorted('key_points')));
    }
    function quote(seg) {
      return node('blockquote','',seg.text,node('footer','',stamp(seg.start_s,seg.text,who(seg)),
        button(who(seg), () => jump(seg.id),'report-source')));
    }
    function signal() {
      const severity = new Map([['high',0],['medium',1],['low',2]]);
      const highest = [...risks].sort((a,b) => (severity.get(a.data?.severity) ?? 3)-(severity.get(b.data?.severity) ?? 3))[0];
      const picks = new Set([decisions[0],highest,alive('action_items')[0]].filter(Boolean).map(i => evidence(i)[0]).filter(Boolean));
      const words = (decisions[0]?.text || st.topic || title).trim().split(/\s+/);
      const headline = words.slice(0,14).join(' ') + (words.length>14 ? '…' : '');
      const watch = [...risks,...questions];
      return node('div','report-signal',heading(headline),rich(lede),
        node('div','report-columns',section('Decided · ' + decisions.length,decisions,'No decisions'),
          section('Owed · ' + actions.length,actions,'No actions'),section('Watch · ' + watch.length,watch,'Nothing outstanding')),
        picks.size ? node('section','report-block',node('h3','','Three minutes worth hearing'),...[...picks].map(quote)) : null);
    }
    function editorial() {
      const nav = node('nav','report-toc no-print');
      nav.setAttribute('aria-label','Report sections');
      const body = node('div','report-editorial',heading(),nav);
      const add = (label, block) => {
        if (!block) return;
        nav.append(button(label, () => {
          block.tabIndex = -1;
          block.focus({preventScroll:true});
          block.scrollIntoView({block:'start'});
        },'report-source'));
        body.append(block);
      };
      add('Lead',rich(summary || 'No summary was written for this meeting.'));
      add('Decisions',section('Decided',decisions));
      const pulse = [...pulses].sort((a,b) => b.confidence-a.confidence)[0];
      if (pulse) add('Moment',node('blockquote','',pulse.text, node('footer','',
        stamp(pulse.start_s,pulse.text,pulse.kind),pulse.kind,...citations({evidence:[pulse.segment_id]}))));
      add('Actions',section('Actions',actions));
      add('Answers',section('Answered during the meeting',answered));
      add('Open',section('Still open',questions));
      add('Watch',section('What to watch',risks));
      add('Key points',section('Key points',sorted('key_points')));
      return body;
    }
    function handoff() {
      const groups = new Map();
      const loose = [];
      for (const item of actions) {
        const name = owner(item);
        if (!name) { loose.push(item); continue; }
        const id = item.data?.owner_participant_id || 'name:' + name.toLowerCase();
        if (!groups.has(id)) groups.set(id,{name,items:[]});
        groups.get(id).items.push(item);
      }
      if (loose.length) groups.set(null,{name:'Unassigned',items:loose});
      const list = node('div','report-owners');
      list.setAttribute('aria-label','Actions by owner');
      const lines = ['Hi all,','','Thanks for the time today. ' + (lede || 'Here is where “' + title + '” landed.')];
      if (decisions.length) lines.push('','Decisions',...decisions.map(i => '- ' + i.text));
      if (groups.size) lines.push('','Actions');
      else list.append(node('p','muted','No action items were captured in this meeting.'));
      function task(i, time) {
        const details = [due(i) && 'due ' + due(i),time && at(i)!=null && 'at ' + clock(at(i))].filter(Boolean);
        return '- ' + i.text + (details.length ? ' (' + details.join(', ') + ')' : '');
      }
      for (const [id,{name,items}] of groups) {
        const text = [(id == null ? 'Unassigned follow-ups' : name + ' — your follow-ups') + ' from “' + title + '”',
          ...items.map(i => task(i,true))].join('\n');
        const group = section(name,items);
        group.append(copy(text,'Copy for email'));
        list.append(group);
        lines.push(name + ':',...items.map(i => task(i,false)));
      }
      if (questions.length) lines.push('','Still open',...questions.map(i => '- ' + i.text));
      lines.push('','Thanks,');
      const subject = 'Recap: ' + title.replace(/[\r\n]+/g, ' ');
      const message = lines.join('\n');
      const draft = 'Subject: ' + subject + '\n\n' + message;
      const open = node('a','btn btn-sm','Open in email app');
      const shortened = message.length > 1500 ? message.slice(0,1500).trimEnd() + '\n\n[Use Copy email for the full recap.]' : message;
      open.href = 'mailto:?subject=' + encodeURIComponent(subject.toWellFormed()) + '&body=' + encodeURIComponent(shortened.toWellFormed());
      return node('div','report-handoff',heading(),list,section('Still open',questions),
        node('section','report-block',node('h3','','Recap email'),node('pre','',draft),
          node('div','report-actions no-print',copy(draft,'Copy email'),open)));
    }

    function fullDocument() {
      const body = node('div','report-full',heading(),corrections());
      function block(label, text) {
        if (text) body.append(node('section','report-block',node('h3','',label),rich(text)));
      }
      block('Meeting brief', st.meeting_brief);
      block('Topic', st.topic);
      block('Previously', (st.runtime?.topic_history || []).slice(0,-1).map(x => x.text).join('\n'));
      block('Summary',summary);
      block('Meeting pulses', pulses.map(p => clock(p.start_s) + ' · ' + p.kind + ' · ' + p.text).join('\n'));
      for (const card of cards) {
        const group = section(card.title,alive(card.key));
        if (group) body.append(group);
      }
      const inbox = section('Questions',[...answered,...questions]);
      if (inbox) body.append(inbox);
      block('Participants',names);
      if (app.role === 'host') {
        for (const doc of st.custom_reports || []) {
          if (doc.status === 'ready') block(doc.title || 'Custom report',doc.markdown);
        }
      }
      body.append(node('h3','','Transcript'));
      for (const s of turns) {
        body.append(node('p','report-turn',node('strong','',clock(s.start_s) + ' · ' + who(s) + '  '),s.text));
      }
      return body;
    }

    const sheet = node('article','report-sheet',corrections(),({ribbon,brief,signal,editorial,handoff})[active]());
    function print(scope) {
      if (finishPrint || (scope === 'full' && !complete)) return;
      const previousTitle = document.title;
      const view = scope === 'full' ? fullDocument() : sheet.cloneNode(true);
      const output = node('main','meeting-print',view);
      document.body.append(output);
      const media = matchMedia('print');
      function onChange(e) { if (!e.matches) cleanup(); }
      function cleanup() {
        output.remove();
        document.title = previousTitle;
        document.body.removeAttribute('data-print-scope');
        window.removeEventListener('afterprint',cleanup);
        media.removeEventListener('change',onChange);
        finishPrint = null;
      }
      finishPrint = cleanup;
      document.title = (title.replace(/[\\/:*?"<>|]+/g,' ').trim() || 'Meeting') + ' — ' +
        (scope === 'full' ? 'Meeting' : labels.get(active));
      document.body.dataset.printScope = scope;
      window.addEventListener('afterprint',cleanup);
      media.addEventListener('change',onChange);
      try { window.print(); }
      catch { cleanup(); toast('Printing is unavailable in this browser.',true); }
    }
    const picker = node('select','input');
    picker.setAttribute('aria-label','Report view');
    for (const key of allowed) picker.add(new Option(labels.get(key), key, false, key === active));
    picker.onchange = () => {
      selected = picker.value;
      try { localStorage.setItem(viewKey,selected); } catch {}
      render(app,complete);
      root.querySelector('select').focus({preventScroll:true});
    };
    const full = button('Full meeting', () => print('full'));
    full.disabled = !complete;
    full.title = complete ? 'Print or save the complete transcript and meeting record' : 'Waiting for the complete transcript';
    root.append(node('div','report-actions report-toolbar',picker,node('span','muted','Print or save PDF'),
      button('Summary', () => print('summary')),full),sheet);
  }
  return {render};
}
