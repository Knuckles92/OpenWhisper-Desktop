'use strict';

// Saved records may change while a host switches between the archive and a live session.
function createArchiveControls({app, $, apiJson, qs, load, refresh, onDelete, jump, toast}) {
  const panel = $('reviewPanel');
  const controls = $('archiveControls');
  const pending = new Set();
  const later = new Set();
  function el(tag, text, cls) {
    const e = document.createElement(tag);
    if (text) e.textContent = text;
    if (cls) e.className = cls;
    return e;
  }
  function button(label, click, style = '') {
    const b = el('button',label,'btn btn-sm ' + style);
    b.type = 'button';
    b.onclick = click;
    return b;
  }
  function label(name, input) {
    const wrapper = el('label',name);
    wrapper.append(input);
    return wrapper;
  }
  async function send(id, action, body, message, feedback) {
    if (!app.viewingArchive || app.meetingId !== id || pending.has(id) || app.role !== 'host') return;
    const path = '/api/meetings/' + encodeURIComponent(id);
    const query = '?' + qs({token:app.token});
    pending.add(id);
    setBusy(true);
    feedback.textContent = message;
    try {
      const result = await apiJson(path + action + query, action ? {
        method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)
      } : {method:'DELETE'});
      if (app.meetingId !== id || !app.viewingArchive) return;
      if (result.ok === false) throw new Error(result.error || result.reason || 'Could not save.');
      if (!action) {
        onDelete();
        toast('Meeting deleted');
      } else if (action === '/review') {
        const next = result.state || (await apiJson(path + '/state' + query)).state;
        if (app.meetingId !== id || !app.viewingArchive) return;
        app.state = next;
        refresh();
      } else {
        await load(id);
      }
    } catch (err) {
      if (app.meetingId !== id) return;
      const messages = {
        review_changed:'The insight changed. Reopen this meeting to review the latest version.',
        review_wording_required:'Update the wording to match the new owner or deadline.',
        already_closed:'This question has been answered. Reopen it to make another change.'
      };
      feedback.textContent = messages[err.message] || err.message;
    } finally {
      pending.delete(id);
      if (app.meetingId === id) setBusy(false);
    }
  }
  function setBusy(busy) {
    for (const parent of [controls,panel]) {
      parent.setAttribute('aria-busy',String(busy));
      for (const b of parent.querySelectorAll('button,input,select,textarea')) b.disabled = busy;
    }
  }
  function reviewRow(id,q) {
    const row = el('article',null,'review-row');
    const item = Object.values(app.state.cards || {}).flat().find(i => i.id === q.item_id);
    const error = el('p',null,'review-error');
    error.setAttribute('role','status');
    const run = (op,extra) => send(id,'/review',{op,question_id:q.id,...extra},'Saving…',error);
    row.append(el('h4',q.prompt || 'Check this insight'),el('p',q.note || item?.text || 'This insight is no longer available.'));
    const sources = el('details');
    sources.append(el('summary','Source excerpts'));
    const lines = app.segments.filter(s => q.evidence?.includes(s.id));
    for (const s of lines) sources.append(button(s.text,() => jump(s.id),'review-quote'));
    if (!lines.length) sources.append(el('p','No source excerpt is available.'));
    row.append(sources);
    if (!item || (q.revision != null && q.revision !== item.revision) || (item.status === 'removed' && !q.note)) {
      row.append(el('p','The original insight has changed. Retry review to check it again.'));
      return row;
    }
    const buttons = el('div',null,'report-actions');
    if (q.status !== 'open') {
      buttons.append(button('Reopen',() => run('review_reopen')));
    } else {
      const form = el('div',null,'review-fields');
      const text = el('textarea',null,'textarea');
      text.maxLength = 3500;
      text.value = item.text;
      const owner = el('select',null,'input');
      const name = el('input',null,'input');
      const deadline = el('input',null,'input');
      const editingField = ['owner','deadline'].includes(q.field);
      if (q.field === 'owner') {
        owner.add(new Option('Unassigned',''));
        for (const p of app.state.participants || []) {
          if (!p.is_provisional) owner.add(new Option(p.display_name,p.id));
        }
        owner.add(new Option('Someone else','someone_else'));
        owner.value = item.data?.owner_participant_id || (item.data?.owner_name ? 'someone_else' : '');
        name.value = item.data?.owner_name || '';
        name.maxLength = 120;
        const person = label('Name',name);
        owner.onchange = () => person.classList.toggle('hidden',owner.value !== 'someone_else');
        owner.onchange();
        form.append(label('Owner',owner),person);
      }
      if (q.field === 'deadline') {
        deadline.value = item.data?.deadline || item.data?.due_date || '';
        deadline.maxLength = 120;
        form.append(label('Agreed deadline (leave blank if none)',deadline));
      }
      form.append(label('Corrected insight wording',text));
      form.classList.toggle('hidden',!editingField);
      const respond = answer => {
        if (answer === 'edit' && form.classList.contains('hidden')) {
          form.classList.remove('hidden');
          text.focus();
          return;
        }
        run('review_answer',{answer,text:text.value.trim(),owner_participant_id:owner.value && owner.value !== 'someone_else' ? owner.value : null,
          owner_name:owner.value === 'someone_else' ? name.value.trim() : '',deadline:deadline.value.trim()});
      };
      const options = q.field === 'acceptance' ? [['accepted','Agreed'],['offered','Only proposed']] :
        q.field === 'resolution' ? [['open','Still open'],['resolved','Resolved']] : editingField ? [] : [['accurate','Accurate']];
      for (const [choice,caption] of options) buttons.append(button(caption,() => respond(choice)));
      buttons.append(button(editingField ? 'Save clarification' : 'Correct it',() => respond('edit'),'btn-primary'),
        button('Incorrect',() => respond('incorrect')),button('Skip',() => run('review_skip')));
      row.append(form);
    }
    row.append(buttons,error);
    return row;
  }

  function render() {
    const id = app.meetingId;
    const archived = !!id && app.viewingArchive && app.role === 'host' && !!app.state && app.archive?.id === id;
    controls.replaceChildren();
    controls.classList.toggle('hidden',!archived);
    panel.replaceChildren();
    panel.classList.add('hidden');
    if (!archived) return;
    const state = app.state;
    const feedback = el('p',null,'review-error');
    feedback.setAttribute('role','status');
    const actions = el('div',null,'report-actions');
    if (app.archive.has_transcript) {
      actions.append(button('Rerun insights',() => {
        if (confirm('Generate new insights for this saved meeting? Check the desktop for an approval request.')) {
          send(id,'/reinsights',{},'Generating insights. Check the desktop for approval…',feedback);
        }
      }));
    }
    if (app.archive.can_rerun_speakers) {
      actions.append(button('Identify speakers',() => send(id,'/respeakers',{},'Checking speaker settings…',feedback)));
    }
    actions.append(button('Delete meeting',() => {
      if (confirm('Delete “' + (state.title || 'Untitled meeting') + '” and its saved recording? This cannot be undone.')) {
        send(id,'',{},'Deleting…',feedback);
      }
    },'btn-danger'));
    controls.append(actions,feedback);
    const review = state.review;
    if (state.status === 'ended' && (review?.items?.length || state.runtime?.insight_review_sensitivity)) {
      panel.className = 'card card-body';
      const header = el('div',null,'report-actions');
      const count = (review?.items || []).filter(q => q.status === 'open').length;
      header.append(el('h3','Review uncertain insights · ' + count + ' open','card-title'));
      if (review?.items?.length) {
        header.append(button(later.has(id) ? 'Continue review' : 'Review later', () => {
          if (later.has(id)) later.delete(id); else later.add(id);
          render();
        }));
      }
      const status = el('p',review?.message,'review-error');
      status.setAttribute('role','status');
      if (state.runtime?.insight_review_sensitivity && state.cloud_enabled) {
        header.append(button('Retry review', () => send(id,'/review',{op:'start'},'Checking insights with the local model…',status)));
      }
      panel.append(header,status);
      if (!later.has(id)) for (const q of review?.items || []) panel.append(reviewRow(id,q));
    }
    setBusy(pending.has(id));
  }
  return {render};
}
