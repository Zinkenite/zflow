import { $, $$, enhanceSelects, esc, openSelectDropdown, syncSelectUI } from './dom.js';
import { hasModifierOnlyCombo, isModifierCode, keyName, vkOf } from './keys.js';
import {
  buildPolishPrompts,
  effectiveModeId,
  findTemplateVariables,
  getStylePromptPreview,
  isCommandModeAllowed,
  isModeAllowed,
  isS1MiniModel,
  MAX_SNIPPET_TRIGGER_LENGTH,
  MODES,
  resolveSnippetVariables,
  SNIPPET_VARIABLE_NAMES,
  snippetTriggerKey,
} from './text.js';

export function initSettings({
  invoke,
  getState,
  persist,
  log,
  toast,
  callPolish,
  updateStatus,
  startWatcher,
  stopWatcherForBind,
  canStartKeyBind,
}) {
  let mics = [];

  function renderEffectivePrompt() {
    const st = getState();
    const textarea = $('#styleEffectiveTxt');
    const label = $('#styleEffectiveLabel');
    const hint = $('#styleEffectiveHint');
    if (!textarea) return;
    const preview = getStylePromptPreview(st.cfg, st.dict);
    if (label) {
      label.textContent = preview.lockedByModel
        ? 'OpenWhispr cleanup prompt (sent to AI)'
        : preview.modelPreset === 's1-mini'
          ? `${preview.mode.n} prompt (S1-mini control line)`
          : preview.mode.id === 'custom'
            ? 'Actual prompt sent to AI'
            : `${preview.mode.n} prompt (sent to AI)`;
    }
    textarea.rows = 6;
    textarea.value = preview.prompt;
    if (hint) {
      let hintText = '';
      if (preview.lockedByModel) {
        hintText =
          'Writing styles are disabled while an OpenWhispr text-edit model is selected (it only cleans up transcripts).';
      } else if (preview.modelPreset === 's1-mini') {
        hintText =
          'S1-mini supports Clean, Email, Chat, and Notes via its built-in control tags. AI prompt and Custom styles are disabled.';
      } else if (st.cfg.refineEngine === 'off') {
        hintText =
          'Text refinement is currently off in Settings, so this prompt is not sent until Local server is enabled.';
      } else if (preview.mode.id === 'clean' && !st.dict.length) {
        hintText =
          'Short dictations (under 7 words without self-corrections or lists) use basic punctuation cleanup instead.';
      }
      hint.textContent = hintText;
      hint.hidden = !hintText;
    }
  }

  function renderStylePrompt() {
    const st = getState();
    const field = $('#stylePromptField');
    const textarea = $('#customTxt');
    const isCustom = isModeAllowed(st.cfg, 'custom') && effectiveModeId(st.cfg) === 'custom';
    if (field) field.hidden = !isCustom;
    if (textarea && isCustom) {
      textarea.value = st.cfg.custom || '';
    }
    renderEffectivePrompt();
  }

  function renderChips() {
    const st = getState();
    const activeMode = effectiveModeId(st.cfg);
    $('#chips').innerHTML = MODES.map((m) => {
      const allowed = isModeAllowed(st.cfg, m.id);
      const disabledAttr = allowed ? '' : ' disabled';
      return `<button class="chip" type="button" data-mode="${m.id}" aria-pressed="${allowed && activeMode === m.id}"${disabledAttr}>${m.n}</button>`;
    }).join('');
    $('#modes').innerHTML = MODES.map((m) => {
      const allowed = isModeAllowed(st.cfg, m.id);
      const disabledAttr = allowed ? '' : ' disabled';
      return `<button class="mode" type="button" data-mode="${m.id}" aria-pressed="${allowed && activeMode === m.id}"${disabledAttr}><b>${m.n}</b><span>${m.d}</span></button>`;
    }).join('');
    renderStylePrompt();
  }

  function onModeClick(event) {
    const button = event.target.closest('[data-mode]');
    if (!button || button.disabled) return;
    if (!isModeAllowed(getState().cfg, button.dataset.mode)) return;
    getState().cfg.mode = button.dataset.mode;
    persist();
    renderChips();
  }
  $('#chips').addEventListener('click', onModeClick);
  $('#modes').addEventListener('click', onModeClick);

  let activeSnippetTextarea = $('#sText');
  let previewSeq = 0;

  function autoSizeTextarea(el) {
    if (!el) return;
    el.rows = Math.min(Math.max(1, el.value.split('\n').length), 8);
    el.style.height = 'auto';
    if (el.scrollHeight > 0) {
      el.style.height = `${Math.max(38, Math.min(el.scrollHeight, 220))}px`;
    } else {
      el.style.height = '';
    }
  }

  async function updateSnippetPreview(sourceEl = activeSnippetTextarea) {
    const previewEl = $('#snipPreview');
    if (!previewEl) return;
    const text = sourceEl?.value ?? '';
    const vars = findTemplateVariables(text);
    if (!vars.size) {
      previewEl.hidden = true;
      previewEl.textContent = '';
      return;
    }
    const seq = ++previewSeq;
    const context = {};
    if (vars.has('clipboard')) {
      try {
        const clip = await invoke('read_clipboard');
        if (typeof clip === 'string' && clip.length > 0) context.clipboard = clip;
      } catch {
        // Keep {{clipboard}} placeholder when clipboard is unavailable.
      }
    }
    if (seq !== previewSeq) return;
    previewEl.textContent = `Preview: ${resolveSnippetVariables(text, context)}`;
    previewEl.hidden = false;
  }

  const snipVarsEl = $('#snipVars');
  if (snipVarsEl) {
    snipVarsEl.innerHTML =
      '<span class="snip-vars-label">Variables:</span>' +
      SNIPPET_VARIABLE_NAMES.map(
        (name) =>
          `<button type="button" class="chip snip-var" data-snip-var="{{${name}}}">{{${name}}}</button>`,
      ).join('');
    snipVarsEl.addEventListener('click', (event) => {
      const btn = event.target.closest('[data-snip-var]');
      if (!btn) return;
      const target =
        activeSnippetTextarea && document.contains(activeSnippetTextarea)
          ? activeSnippetTextarea
          : $('#sText');
      if (!target) return;
      const token = btn.dataset.snipVar;
      const start = target.selectionStart ?? target.value.length;
      const end = target.selectionEnd ?? target.value.length;
      target.value = `${target.value.slice(0, start)}${token}${target.value.slice(end)}`;
      const caret = start + token.length;
      target.focus();
      target.setSelectionRange(caret, caret);
      autoSizeTextarea(target);
      if (target.dataset.s !== undefined) {
        const idx = Number(target.dataset.s);
        getState().snips[idx].text = target.value;
        persist();
      }
      updateSnippetPreview(target);
    });
  }

  const sTextEl = $('#sText');
  if (sTextEl) {
    sTextEl.addEventListener('focus', () => {
      activeSnippetTextarea = sTextEl;
      updateSnippetPreview(sTextEl);
    });
    sTextEl.addEventListener('input', () => {
      autoSizeTextarea(sTextEl);
      updateSnippetPreview(sTextEl);
    });
  }

  function renderRows() {
    const st = getState();
    $('#dictRows').innerHTML =
      st.dict
        .map(
          (word, idx) =>
            `<div class="row row-single">` +
            `<input value="${esc(word)}" aria-label="Dictionary word" data-d="${idx}">` +
            `<button type="button" data-dx="${idx}">Remove</button>` +
            `</div>`,
        )
        .join('') || '<div class="empty">No words yet.</div>';

    $('#snipRows').innerHTML =
      st.snips
        .map(
          (s, idx) =>
            `<div class="row">` +
            `<input maxlength="${MAX_SNIPPET_TRIGGER_LENGTH}" value="${esc(s.trigger)}" aria-label="Spoken trigger" data-s="${idx}" data-k="trigger">` +
            `<textarea rows="1" aria-label="Expanded text" data-s="${idx}" data-k="text">${esc(s.text)}</textarea>` +
            `<button type="button" data-sx="${idx}">Remove</button>` +
            `</div>`,
        )
        .join('') || '<div class="empty">No snippets yet.</div>';

    for (const ta of $$('#snipRows textarea')) {
      autoSizeTextarea(ta);
    }
  }

  $('#dictRows').addEventListener('change', (event) => {
    const input = event.target;
    if (input.dataset.d === undefined) return;
    const st = getState();
    const idx = Number(input.dataset.d);
    const val = input.value.trim();
    if (!val) {
      input.value = st.dict[idx];
      return;
    }
    const lower = val.toLowerCase();
    const dupIdx = st.dict.findIndex((w, i) => i !== idx && w.toLowerCase() === lower);
    if (dupIdx !== -1) {
      input.value = st.dict[idx];
      return;
    }
    st.dict[idx] = val;
    input.value = val;
    persist();
    renderEffectivePrompt();
  });

  $('#dictRows').addEventListener('click', (event) => {
    const dictDel = event.target.closest('[data-dx]');
    if (!dictDel) return;
    getState().dict.splice(Number(dictDel.dataset.dx), 1);
    persist();
    renderRows();
    renderEffectivePrompt();
  });

  $('#snipRows').addEventListener('focusin', (event) => {
    const el = event.target;
    if (el.tagName === 'TEXTAREA' && el.dataset.s !== undefined) {
      activeSnippetTextarea = el;
      updateSnippetPreview(el);
    }
  });

  $('#snipRows').addEventListener('input', (event) => {
    const el = event.target;
    if (el.tagName === 'TEXTAREA' && el.dataset.s !== undefined) {
      autoSizeTextarea(el);
      updateSnippetPreview(el);
    }
  });

  $('#snipRows').addEventListener('change', (event) => {
    const input = event.target;
    if (input.dataset.s === undefined) return;
    const st = getState();
    const idx = Number(input.dataset.s);
    if (input.dataset.k === 'trigger') {
      const val = input.value.trim().slice(0, MAX_SNIPPET_TRIGGER_LENGTH).trim();
      const key = snippetTriggerKey(val);
      const dupIdx = st.snips.findIndex((s, i) => i !== idx && snippetTriggerKey(s.trigger) === key);
      if (!val || !key || dupIdx !== -1) {
        input.value = st.snips[idx].trigger;
        return;
      }
      st.snips[idx].trigger = val;
      input.value = val;
    } else {
      if (!input.value.trim()) {
        input.value = st.snips[idx].text;
        autoSizeTextarea(input);
        return;
      }
      st.snips[idx].text = input.value;
    }
    persist();
  });

  $('#snipRows').addEventListener('click', (event) => {
    const snipDel = event.target.closest('[data-sx]');
    if (!snipDel) return;
    getState().snips.splice(Number(snipDel.dataset.sx), 1);
    persist();
    renderRows();
    activeSnippetTextarea = $('#sText');
    updateSnippetPreview(activeSnippetTextarea);
  });

  $('#dictAdd').onsubmit = (event) => {
    event.preventDefault();
    const word = $('#dWord').value.trim();
    if (!word) return;
    const st = getState();
    const lower = word.toLowerCase();
    const existingIdx = st.dict.findIndex((w) => w.toLowerCase() === lower);
    if (existingIdx !== -1) {
      st.dict[existingIdx] = word;
    } else {
      st.dict.unshift(word);
    }
    $('#dWord').value = '';
    persist();
    renderRows();
    renderEffectivePrompt();
  };

  $('#snipAdd').onsubmit = (event) => {
    event.preventDefault();
    const trigger = $('#sTrig').value.trim().slice(0, MAX_SNIPPET_TRIGGER_LENGTH).trim();
    const text = $('#sText').value;
    const key = snippetTriggerKey(trigger);
    if (!trigger || !key || !text.trim()) return;
    const st = getState();
    const existingIdx = st.snips.findIndex((s) => snippetTriggerKey(s.trigger) === key);
    if (existingIdx !== -1) {
      st.snips[existingIdx] = { trigger, text };
    } else {
      st.snips.unshift({ trigger, text });
    }
    $('#sTrig').value = '';
    $('#sText').value = '';
    autoSizeTextarea($('#sText'));
    activeSnippetTextarea = $('#sText');
    updateSnippetPreview(activeSnippetTextarea);
    persist();
    renderRows();
  };

  /* ---------- Local Server Model Discovery & Test ---------- */

  function filterModelsForRole(models, role) {
    return models
      .filter((m) => {
        if (typeof m === 'string') return true;
        return !role || m.kind === role || m.kind === 'unknown';
      })
      .map((m) => (typeof m === 'string' ? m : m.id));
  }

  function renderModelSelect(select, models, current) {
    if (!select) return;
    select.dataset.emptyText = 'Click Refresh to load models';
    const items = [];
    if (!current) {
      const placeholder = new Option('Select a model…', '');
      placeholder.dataset.placeholder = 'true';
      items.push(placeholder);
    }
    for (const model of models) {
      items.push(new Option(model, model));
    }
    if (current && !models.includes(current)) {
      items.push(new Option(current, current));
    }
    select.replaceChildren(...items);
    select.value = current || '';
    syncSelectUI(select);
  }

  async function refreshModels({
    url,
    role,
    select,
    getCurrent,
    button,
    statusEl,
    silent = false,
    openOnSuccess = false,
  }) {
    const trimmed = String(url || '').trim();
    if (!trimmed) {
      renderModelSelect(select, [], getCurrent());
      if (!silent && statusEl) {
        statusEl.className = 'key-status err';
        statusEl.textContent = 'Enter a Server URL first.';
      }
      return;
    }
    if (button) button.disabled = true;
    if (!silent && statusEl) {
      statusEl.className = 'key-status';
      statusEl.textContent = 'Loading models…';
    }
    const roleLabel =
      role === 'transcription'
        ? 'speech-to-text '
        : role === 'chat'
          ? 'text refinement '
          : '';
    try {
      const allModels = await invoke('list_local_models', { localUrl: trimmed });
      const models = filterModelsForRole(allModels, role);
      const filtered = models.length < allModels.length;
      renderModelSelect(select, models, getCurrent());
      if (!silent && statusEl) {
        if (models.length) {
          const label = filtered ? roleLabel : '';
          statusEl.className = 'key-status ok';
          statusEl.textContent = `Found ${models.length} ${label}model${models.length === 1 ? '' : 's'}.`;
        } else if (allModels.length) {
          statusEl.className = 'key-status';
          statusEl.textContent = `Connected, but no ${roleLabel}models were found.`;
        } else {
          statusEl.className = 'key-status';
          statusEl.textContent = 'Connected, but no models were listed.';
        }
      }
      if (openOnSuccess && models.length) {
        openSelectDropdown(select);
      }
    } catch (err) {
      renderModelSelect(select, [], getCurrent());
      if (!silent && statusEl) {
        statusEl.className = 'key-status err';
        statusEl.textContent = String(err?.message || err);
      }
    } finally {
      if (button) button.disabled = false;
    }
  }

  async function runRefineTest(statusSelector, buttonSelector) {
    const statusEl = $(statusSelector);
    const buttonEl = $(buttonSelector);
    if (!statusEl || !buttonEl) return;
    buttonEl.disabled = true;
    statusEl.className = 'key-status';
    statusEl.textContent = 'Testing refinement…';
    const started = performance.now();
    try {
      const result = await callPolish(
        buildPolishPrompts(
          { ...getState().cfg, mode: 'clean', refineEngine: 'local' },
          'um hello world this is a quick test',
        ),
        { throwOnError: true },
      );
      const ms = Math.round(performance.now() - started);
      if (!result) {
        statusEl.className = 'key-status err';
        statusEl.textContent = 'Configure a Server URL and Model first.';
      } else {
        statusEl.className = 'key-status ok';
        statusEl.textContent = `OK (${ms} ms): "${result.slice(0, 60)}"`;
      }
    } catch (err) {
      statusEl.className = 'key-status err';
      statusEl.textContent = String(err?.message || err);
    } finally {
      buttonEl.disabled = false;
    }
  }

  $('#testRefineLocal').onclick = () => void runRefineTest('#refineLocalStatus', '#testRefineLocal');

  /* ---------- Talk Key Binding & Microphones ---------- */

  function showKey() {
    const holdKeys = getState().cfg.holdKeys;
    const button = $('#keyCap');
    if (button) button.textContent = holdKeys.map(keyName).join(' + ');
    const hint = $('#modOnlyHint');
    if (hint) {
      hint.hidden = !hasModifierOnlyCombo(holdKeys);
    }
  }

  $('#keyCap').onclick = async () => {
    if (!canStartKeyBind()) return;
    if (!(await stopWatcherForBind())) return;

    const button = $('#keyCap');
    const down = new Set();
    button.textContent = 'Press your key now…';
    button.focus();
    let done = false;

    const finishBind = (commit) => {
      if (done) return;
      done = true;
      removeEventListener('keydown', onDown, true);
      removeEventListener('keyup', onUp, true);
      if (commit) {
        const bound = [...down].filter(vkOf).slice(0, 3);
        if (bound.length) {
          getState().cfg.holdKeys = bound;
          persist({ immediate: true });
          log(`talk key set to ${bound.join(' + ')}`);
        } else {
          toast("That key can't be used. Try another.");
        }
      }
      void startWatcher();
      showKey();
      updateStatus();
    };

    const onDown = (event) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.code === 'Escape') {
        down.clear();
        finishBind(false);
        return;
      }
      down.add(event.code);
      button.textContent = [...down].map(keyName).join(' + ');
      if (!isModifierCode(event.code)) {
        setTimeout(() => finishBind(true), 120);
      }
    };
    const onUp = (event) => {
      event.preventDefault();
      event.stopPropagation();
      if (down.size && [...down].every(isModifierCode)) {
        finishBind(true);
      }
    };
    addEventListener('keydown', onDown, true);
    addEventListener('keyup', onUp, true);
  };

  function renderMics() {
    const sel = $('#micSel');
    const current = getState().cfg.mic || '';
    sel.replaceChildren(
      new Option('System default', ''),
      ...mics.map((mic) => new Option(mic.name, mic.id)),
    );
    if (current && !mics.some((mic) => mic.id === current || mic.name === current)) {
      sel.add(new Option(`${current} (not connected)`, current));
    }
    const matchedByName = current && mics.find((mic) => mic.name === current);
    sel.value = matchedByName ? matchedByName.id : current;
    syncSelectUI(sel);
  }

  async function refreshMics() {
    try {
      mics = await invoke('list_microphones');
      renderMics();
    } catch (err) {
      log(`Could not list microphones: ${err}`);
    }
  }

  function syncCommandModeUI() {
    const c = getState().cfg;
    const allowed = isCommandModeAllowed(c);
    const cmdToggle = $('#commandMode');
    const wakeInput = $('#wake');
    const cmdRow = $('#cmdRow');
    const cmdHint = $('#cmdHint');
    if (cmdToggle) {
      cmdToggle.disabled = !allowed;
      cmdToggle.checked = allowed && c.commandMode !== false;
    }
    if (wakeInput) {
      wakeInput.disabled = !allowed;
    }
    if (cmdRow) {
      cmdRow.classList.toggle('is-disabled', !allowed);
    }
    if (cmdHint) {
      if (!allowed) {
        cmdHint.textContent = isS1MiniModel(c.localRefineModel)
          ? 'Unavailable with S1-mini text-normalization models.'
          : 'Unavailable with OpenWhispr text-edit models.';
      } else {
        cmdHint.innerHTML = `Say “Hey <span id="wakeEx">${esc(c.wake || 'ZFlow')}</span>, …” to edit or write`;
      }
    }
  }

  function syncEngineUI() {
    const c = getState().cfg;
    const refine = c.refineEngine === 'off' ? 'off' : 'local';
    for (const btn of $$('#refineSeg button')) {
      btn.setAttribute('aria-pressed', String(btn.dataset.refine === refine));
    }
    $('#refineLocalFields').hidden = refine !== 'local';
    $('#refineOffNote').hidden = refine !== 'off';
    syncCommandModeUI();
    renderChips();
  }

  function bindSettings() {
    const c = getState().cfg;
    const sttModelSel = $('#sttModel');
    const refineModelSel = $('#localRefineModel');

    renderModelSelect(sttModelSel, [], c.sttModel);
    renderModelSelect(refineModelSel, [], c.localRefineModel);

    $('#refreshSttModels').onclick = () =>
      void refreshModels({
        url: $('#sttUrl').value,
        role: 'transcription',
        select: sttModelSel,
        getCurrent: () => getState().cfg.sttModel,
        button: $('#refreshSttModels'),
        statusEl: $('#sttModelsStatus'),
        openOnSuccess: true,
      });

    $('#refreshRefineModels').onclick = () =>
      void refreshModels({
        url: $('#localRefineUrl').value,
        role: 'chat',
        select: refineModelSel,
        getCurrent: () => getState().cfg.localRefineModel,
        button: $('#refreshRefineModels'),
        statusEl: $('#refineLocalStatus'),
        openOnSuccess: true,
      });

    $('#refineSeg').onclick = (event) => {
      const btn = event.target.closest('button[data-refine]');
      if (!btn) return;
      c.refineEngine = btn.dataset.refine;
      persist();
      syncEngineUI();
      updateStatus();
    };

    for (const key of ['sttUrl', 'sttModel', 'wake', 'localRefineUrl', 'localRefineModel']) {
      const el = $(`#${key}`);
      if (!el) continue;
      el.value = c[key] || '';
      el.onchange = () => {
        c[key] = el.value.trim();
        persist();
        syncEngineUI();
        updateStatus();
        if (key === 'sttUrl') {
          if (c.sttUrl) {
            void refreshModels({
              url: c.sttUrl,
              role: 'transcription',
              select: sttModelSel,
              getCurrent: () => getState().cfg.sttModel,
              button: $('#refreshSttModels'),
              statusEl: $('#sttModelsStatus'),
            });
          } else {
            renderModelSelect(sttModelSel, [], c.sttModel);
            $('#sttModelsStatus').textContent = '';
          }
        } else if (key === 'localRefineUrl') {
          if (c.localRefineUrl) {
            void refreshModels({
              url: c.localRefineUrl,
              role: 'chat',
              select: refineModelSel,
              getCurrent: () => getState().cfg.localRefineModel,
              button: $('#refreshRefineModels'),
              statusEl: $('#refineLocalStatus'),
            });
          } else {
            renderModelSelect(refineModelSel, [], c.localRefineModel);
            $('#refineLocalStatus').textContent = '';
          }
        }
      };
    }

    if (c.sttUrl) {
      void refreshModels({
        url: c.sttUrl,
        role: 'transcription',
        select: sttModelSel,
        getCurrent: () => getState().cfg.sttModel,
        silent: true,
      });
    }
    if (c.localRefineUrl) {
      void refreshModels({
        url: c.localRefineUrl,
        role: 'chat',
        select: refineModelSel,
        getCurrent: () => getState().cfg.localRefineModel,
        silent: true,
      });
    }

    renderStylePrompt();
    $('#customTxt').oninput = () => {
      if (getState().cfg.mode !== 'custom') return;
      c.custom = $('#customTxt').value;
      renderEffectivePrompt();
    };
    $('#customTxt').onchange = () => {
      if (getState().cfg.mode !== 'custom') return;
      c.custom = $('#customTxt').value;
      renderEffectivePrompt();
      persist();
    };
    const cmdToggle = $('#commandMode');
    if (cmdToggle) {
      cmdToggle.onchange = () => {
        if (!isCommandModeAllowed(c)) {
          cmdToggle.checked = false;
          return;
        }
        c.commandMode = cmdToggle.checked;
        persist();
      };
    }

    for (const key of ['autoPaste', 'restoreClipboard', 'notify', 'soundCues']) {
      const el = $(`#${key}`);
      el.checked = Boolean(c[key]);
      el.onchange = () => {
        c[key] = el.checked;
        persist();
      };
    }

    $('#hands').checked = c.hands !== false;
    $('#hands').onchange = () => {
      c.hands = $('#hands').checked;
      persist();
      updateStatus();
      void startWatcher();
    };

    $('#autostart').onchange = async () => {
      const el = $('#autostart');
      try {
        await invoke('set_autostart', { enabled: el.checked });
      } catch (err) {
        el.checked = !el.checked;
        toast(`Could not update startup setting: ${err}`);
      }
    };
    invoke('get_autostart')
      .then((enabled) => {
        $('#autostart').checked = Boolean(enabled);
      })
      .catch(log);

    $('#micSel').onchange = () => {
      c.mic = $('#micSel').value;
      persist();
      void startWatcher();
    };
    $('#micRef').onclick = async () => {
      await refreshMics();
      await startWatcher();
    };
    renderMics();
    enhanceSelects();
    syncEngineUI();
  }

  return { bindSettings, refreshMics, renderChips, renderRows, showKey, syncEngineUI };
}
