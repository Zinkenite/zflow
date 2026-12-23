import { hasModifierOnlyCombo, isModifierCode, keyName, vkOf } from './keys.js';
import {
  clearHistory,
  exportHistoryData,
  getState,
  loadState,
  saveState,
} from './state.js';
import {
  applyDictionary,
  basicCleanup,
  buildCommandPrompts,
  buildPolishPrompts,
  computeStats,
  computeUsage,
  countWords,
  DEFAULT_MODELS,
  extractVoiceCommands,
  formatDuration,
  MODES,
  parseCommandMode,
  protectSnippets,
  restoreLineBreakTokens,
  restoreSnippets,
  shouldUseAiCleanup,
  stripLocalWhisperTimestamps,
} from './text.js';
import { WaveformCanvas } from './waveform.js';

const { invoke, Channel } = window.__TAURI__.core;
const $ = (selector) => document.querySelector(selector);
const $$ = (selector) => [...document.querySelectorAll(selector)];
const esc = (value) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch],
  );

const LOG = [];
const waveform = new WaveformCanvas($('#wave'));

let st = getState();
let keyStatus = { configured: false, masked: '' };
let engineOk = false;
let phase = 'idle';
let capture = null;
let manualPending = false;
let watcherVersion = 0;
let watcherStarting = true;
let watcherReady = false;
let mics = [];
let clearConfirmTimer = null;
let indicatorQueue = Promise.resolve();

function log(message) {
  const entry = `${new Date().toLocaleTimeString()}  ${String(message).trim()}`;
  LOG.unshift(entry);
  LOG.length = Math.min(LOG.length, 40);
  const dbg = $('#dbg');
  if (dbg) dbg.textContent = LOG.join('\n');
}

function persist() {
  saveState((err) => toast(err));
}

function setStateLabel(text) {
  $('#state').textContent = text;
}

function toast(message) {
  log(message);
  if (phase === 'idle') setStateLabel('Ready to listen');
  $('#live').textContent = message;
}

function playCue(kind) {
  if (st.cfg.soundCues) {
    invoke('play_cue', { kind }).catch(log);
  }
}

/* ---------- Navigation & Window Chrome ---------- */

function openView(name) {
  const target = $(`[data-v="${name}"]`);
  $$('#nav button').forEach((button) => {
    if (button === target) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  });
  $$('.view').forEach((view) => view.classList.toggle('on', view.id === `v-${name}`));
  const main = $('#main');
  main.dataset.view = name;
  main.scrollTo(0, 0);
  if (name === 'history') renderHistory();
  waveform.draw();
}

$('#nav').onclick = (event) => {
  const button = event.target.closest('button');
  if (button) openView(button.dataset.v);
};
$('#openHistory').onclick = () => openView('history');

const mainWindow = window.__TAURI__.window.getCurrentWindow();
async function updateMaximizeButton() {
  const maximized = await mainWindow.isMaximized();
  const button = $('#winMax');
  const label = maximized ? 'Restore' : 'Maximize';
  button.classList.toggle('restoring', maximized);
  button.title = label;
  button.setAttribute('aria-label', label);
}
$('#winMin').onclick = () => mainWindow.minimize().catch(log);
$('#winMax').onclick = () => mainWindow.toggleMaximize().then(updateMaximizeButton).catch(log);
$('#winClose').onclick = () => mainWindow.close().catch(log);
void mainWindow.onResized(() => updateMaximizeButton().catch(log)).catch(log);
void updateMaximizeButton().catch(log);

/* ---------- Usage, Stats & History ---------- */

function formatUsageValue(seconds) {
  return seconds >= 60 ? `${(seconds / 60).toFixed(1)} min` : `${Math.round(seconds)} s`;
}

function renderUsage() {
  const usage = computeUsage(st.use);
  st.use = usage.filtered;
  const pairs = [
    ['sh', usage.hour],
    ['sd', usage.day],
  ];
  for (const [id, data] of pairs) {
    const bar = $(`#${id}Bar`);
    const label = $(`#${id}Txt`);
    if (!bar || !label) continue;
    bar.style.width = `${data.pct}%`;
    bar.classList.toggle('hi', data.pct >= 80);
    label.textContent =
      `${formatUsageValue(data.used)} / ${formatUsageValue(data.limit)}` +
      (data.hasEntries ? ` · frees up in ${formatDuration(data.freesInMs)}` : '');
  }
}

setInterval(() => {
  try {
    renderUsage();
  } catch {
    // Ignore transient DOM update errors.
  }
}, 30000);

function renderStats() {
  renderUsage();
  const stats = computeStats(st.hist);
  const ustats = $('#ustats');
  if (ustats) {
    const cards = [
      [stats.todayCount, 'dictations today'],
      [stats.todayWords, 'words today'],
      [`${stats.todayMins} min`, 'talked today'],
      [stats.weekWords, 'words this week'],
      [stats.allTimeWords, 'words all time'],
    ];
    ustats.innerHTML = cards
      .map(([value, label]) => `<div><b>${value}</b><span>${label}</span></div>`)
      .join('');
  }
  $('#sWords').textContent = stats.weekWords.toLocaleString();
  $('#sWpm').textContent = String(stats.avgWpm);
  $('#sSaved').textContent =
    stats.savedMinutes >= 60
      ? `${(stats.savedMinutes / 60).toFixed(1)}h`
      : `${Math.round(stats.savedMinutes)}m`;
  $('#sCount').textContent = String(stats.totalCount);
}

function formatWhen(timestamp) {
  const date = new Date(timestamp);
  const day = date.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  const time = date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  return `${day} · ${time}`;
}

function entryHTML(entry) {
  const mode = MODES.find((m) => m.id === entry.mode);
  const modeName = entry.mode === 'command' ? 'Command Mode' : mode ? mode.n : entry.mode;
  const secs = Number(entry.secs || 0).toFixed(1);
  return (
    `<div class="entry">` +
    `<p>${esc(entry.out)}</p>` +
    `<div class="acts">` +
    `<button data-copy="${entry.t}" type="button">Copy</button>` +
    `<button data-del="${entry.t}" type="button" aria-label="Delete">✕</button>` +
    `</div>` +
    `<div class="meta">${esc(formatWhen(entry.t))} · ${esc(modeName)} · ${entry.words} words · ${secs}s</div>` +
    `</div>`
  );
}

function renderRecent() {
  const recent = st.hist.slice(0, 4);
  $('#recent').innerHTML = recent.length
    ? recent.map(entryHTML).join('')
    : '<div class="empty">Nothing yet. Your first dictation shows up here.</div>';
  renderStats();
}

function renderHistory() {
  const query = ($('#q').value || '').toLowerCase();
  const matches = st.hist.filter((entry) => {
    if (!query) return true;
    const out = String(entry?.out ?? '').toLowerCase();
    const raw = String(entry?.raw ?? '').toLowerCase();
    return out.includes(query) || raw.includes(query);
  });
  $('#hist').innerHTML = matches.length
    ? matches.map(entryHTML).join('')
    : `<div class="empty">${query ? 'No matches.' : 'No history yet.'}</div>`;
}

$('#q').oninput = renderHistory;

$('#exportHist').onclick = () => {
  const blob = new Blob([exportHistoryData()], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = `zflow-history-${new Date().toISOString().slice(0, 10)}.json`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
};

$('#clearHist').onclick = () => {
  const button = $('#clearHist');
  if (button.dataset.confirm === '1') {
    clearTimeout(clearConfirmTimer);
    delete button.dataset.confirm;
    button.textContent = 'Clear history';
    clearHistory((err) => toast(err));
    renderRecent();
    renderHistory();
    return;
  }
  button.dataset.confirm = '1';
  button.textContent = 'Click again to clear';
  clearConfirmTimer = setTimeout(() => {
    delete button.dataset.confirm;
    button.textContent = 'Clear history';
  }, 4000);
};

document.addEventListener('click', async (event) => {
  const copyBtn = event.target.closest('[data-copy]');
  const delBtn = event.target.closest('[data-del]');
  if (copyBtn) {
    const entry = st.hist.find((item) => String(item.t) === copyBtn.dataset.copy);
    if (!entry) return;
    try {
      await navigator.clipboard.writeText(String(entry.out ?? ''));
      copyBtn.textContent = 'Copied';
    } catch {
      copyBtn.textContent = 'Select & copy';
    }
    setTimeout(() => {
      copyBtn.textContent = 'Copy';
    }, 1400);
  }
  if (delBtn) {
    st.hist = st.hist.filter((item) => String(item.t) !== delBtn.dataset.del);
    persist();
    renderRecent();
    renderHistory();
  }
});

/* ---------- Modes, Dictionary & Snippets ---------- */

function renderStylePrompt() {
  const field = $('#stylePromptField');
  const textarea = $('#customTxt');
  if (!textarea) return;
  const mode = MODES.find((m) => m.id === st.cfg.mode) || MODES[0];
  const isCustom = mode.id === 'custom';
  if (field) field.hidden = !isCustom;
  textarea.readOnly = !isCustom;
  textarea.classList.toggle('is-locked', !isCustom);
  if (isCustom) {
    textarea.value = st.cfg.custom || '';
  }
}

function renderChips() {
  $('#chips').innerHTML = MODES.map(
    (m) =>
      `<button class="chip" type="button" data-mode="${m.id}" aria-pressed="${st.cfg.mode === m.id}">${m.n}</button>`,
  ).join('');
  $('#modes').innerHTML = MODES.map(
    (m) =>
      `<button class="mode" type="button" data-mode="${m.id}" aria-pressed="${st.cfg.mode === m.id}"><b>${m.n}</b><span>${m.d}</span></button>`,
  ).join('');
  renderStylePrompt();
}

document.addEventListener('click', (event) => {
  const button = event.target.closest('[data-mode]');
  if (!button) return;
  st.cfg.mode = button.dataset.mode;
  persist();
  renderChips();
});

function renderRows() {
  $('#dictRows').innerHTML =
    st.dict
      .map(
        (d, idx) =>
          `<div class="row">` +
          `<input value="${esc(d.from)}" aria-label="Heard as" data-d="${idx}" data-k="from">` +
          `<input value="${esc(d.to)}" aria-label="Write as" data-d="${idx}" data-k="to">` +
          `<button type="button" data-dx="${idx}">Remove</button>` +
          `</div>`,
      )
      .join('') || '<div class="empty">No words yet.</div>';

  $('#snipRows').innerHTML =
    st.snips
      .map(
        (s, idx) =>
          `<div class="row">` +
          `<input value="${esc(s.trigger)}" aria-label="Spoken trigger" data-s="${idx}" data-k="trigger">` +
          `<input value="${esc(s.text)}" aria-label="Expanded text" data-s="${idx}" data-k="text">` +
          `<button type="button" data-sx="${idx}">Remove</button>` +
          `</div>`,
      )
      .join('') || '<div class="empty">No snippets yet.</div>';
}

document.addEventListener('change', (event) => {
  const input = event.target;
  if (input.dataset.d !== undefined) {
    const idx = Number(input.dataset.d);
    const val = input.value.trim();
    if (!val && input.dataset.k === 'from') {
      input.value = st.dict[idx].from;
      return;
    }
    st.dict[idx][input.dataset.k] = input.dataset.k === 'from' ? val : input.value.trim();
    persist();
  }
  if (input.dataset.s !== undefined) {
    const idx = Number(input.dataset.s);
    if (input.dataset.k === 'trigger') {
      const val = input.value.trim();
      if (!val) {
        input.value = st.snips[idx].trigger;
        return;
      }
      st.snips[idx].trigger = val;
    } else {
      if (!input.value.trim()) {
        input.value = st.snips[idx].text;
        return;
      }
      st.snips[idx].text = input.value;
    }
    persist();
  }
});

document.addEventListener('click', (event) => {
  const dictDel = event.target.closest('[data-dx]');
  const snipDel = event.target.closest('[data-sx]');
  if (dictDel) {
    st.dict.splice(Number(dictDel.dataset.dx), 1);
    persist();
    renderRows();
  }
  if (snipDel) {
    st.snips.splice(Number(snipDel.dataset.sx), 1);
    persist();
    renderRows();
  }
});

$('#dictAdd').onsubmit = (event) => {
  event.preventDefault();
  const from = $('#dFrom').value.trim();
  const to = $('#dTo').value.trim();
  if (!from || !to) return;
  st.dict.unshift({ from, to });
  $('#dFrom').value = '';
  $('#dTo').value = '';
  persist();
  renderRows();
};

$('#snipAdd').onsubmit = (event) => {
  event.preventDefault();
  const trigger = $('#sTrig').value.trim();
  const text = $('#sText').value;
  if (!trigger || !text.trim()) return;
  st.snips.unshift({ trigger, text });
  $('#sTrig').value = '';
  $('#sText').value = '';
  persist();
  renderRows();
};

/* ---------- Settings & Secure Key Storage ---------- */

function renderKeyStatus() {
  const label = $('#keyStatus');
  if (!label) return;
  if (keyStatus.configured) {
    label.textContent = `Saved in Windows Credential Manager (${keyStatus.masked})`;
    label.classList.add('ok');
  } else if (keyStatus.masked) {
    label.textContent = `Stored key looks invalid (${keyStatus.masked}). Enter a valid Groq key.`;
    label.classList.remove('ok');
  } else {
    label.textContent = 'No Groq key saved yet.';
    label.classList.remove('ok');
  }
}

async function refreshKeyStatus() {
  try {
    keyStatus = await invoke('get_groq_key_status');
  } catch (err) {
    log(`Could not check Groq key status: ${err}`);
  }
  renderKeyStatus();
  updateStatus();
}

$('#saveGroqKey').onclick = async () => {
  const input = $('#groqKey');
  const value = input.value.trim();
  if (!value) {
    toast('Paste a Groq API key before clicking Save key.');
    return;
  }
  try {
    keyStatus = await invoke('set_groq_key', { key: value });
    input.value = '';
    renderKeyStatus();
    updateStatus();
    toast(
      keyStatus.configured
        ? 'Groq API key saved securely.'
        : 'Key saved, but it does not look like a valid Groq key.',
    );
  } catch (err) {
    toast(`Could not save Groq key: ${err}`);
  }
};

$('#clearGroqKey').onclick = async () => {
  try {
    keyStatus = await invoke('set_groq_key', { key: '' });
    $('#groqKey').value = '';
    renderKeyStatus();
    updateStatus();
    toast('Groq API key removed from Windows Credential Manager.');
  } catch (err) {
    toast(`Could not clear Groq key: ${err}`);
  }
};

$('#pickWhisper').onclick = async () => {
  try {
    const picked = await invoke('pick_whisper_executable');
    if (!picked) return;
    const quoted = picked.includes(' ') ? `"${picked}"` : picked;
    const current = ($('#localCmd').value || '').trim();
    if (!current) {
      st.cfg.localCmd = `${quoted} -m "%USERPROFILE%\\whisper\\ggml-base.en.bin" -f "{file}" -nt -np`;
    } else {
      const rest = current.replace(/^(?:"[^"]+"|\S+)\s*/, '');
      st.cfg.localCmd = rest ? `${quoted} ${rest}` : `${quoted} -f "{file}" -nt -np`;
    }
    $('#localCmd').value = st.cfg.localCmd;
    persist();
    updateStatus();
  } catch (err) {
    toast(`Could not open file picker: ${err}`);
  }
};

$('#pickGguf').onclick = async () => {
  try {
    const picked = await invoke('pick_gguf_model');
    if (!picked) return;
    st.cfg.localRefineModelPath = picked;
    $('#localRefineModelPath').value = picked;
    persist();
    updateStatus();
  } catch (err) {
    toast(`Could not open file picker: ${err}`);
  }
};

$('#pickLlmExe').onclick = async () => {
  try {
    const picked = await invoke('pick_llm_executable');
    if (!picked) return;
    st.cfg.localRefineExe = picked;
    $('#localRefineExe').value = picked;
    persist();
    updateStatus();
  } catch (err) {
    toast(`Could not open file picker: ${err}`);
  }
};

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
        { ...st.cfg, mode: 'clean', aiClean: true },
        st.dict,
        'um hello world this is a quick test',
      ),
      { throwOnError: true },
    );
    const ms = Math.round(performance.now() - started);
    if (!result) {
      statusEl.className = 'key-status err';
      statusEl.textContent = 'Refinement is not configured yet.';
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

$('#testRefineGroq').onclick = () => void runRefineTest('#refineGroqStatus', '#testRefineGroq');
$('#testRefineLocal').onclick = () => void runRefineTest('#refineLocalStatus', '#testRefineLocal');

$('#resetModels').onclick = () => {
  st.cfg.groqWhisperModel = DEFAULT_MODELS.whisper;
  st.cfg.groqFastModel = DEFAULT_MODELS.fast;
  st.cfg.groqLargeModel = DEFAULT_MODELS.large;
  $('#groqWhisperModel').value = DEFAULT_MODELS.whisper;
  $('#groqFastModel').value = DEFAULT_MODELS.fast;
  $('#groqLargeModel').value = DEFAULT_MODELS.large;
  persist();
  toast('Groq models reset to defaults.');
};

function showKey() {
  const button = $('#keyCap');
  if (button) button.textContent = st.cfg.holdKeys.map(keyName).join(' + ');
  const hint = $('#modOnlyHint');
  if (hint) {
    hint.hidden = !hasModifierOnlyCombo(st.cfg.holdKeys);
  }
}

/* ---------- Custom Themed Dropdowns ---------- */

const CHEVRON_SVG =
  '<svg class="dropdown-chevron" viewBox="0 0 12 12" aria-hidden="true">' +
  '<path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" d="M2.5 4.25L6 7.75l3.5-3.5"/>' +
  '</svg>';

function closeAllDropdowns(except = null) {
  for (const el of $$('.dropdown.open')) {
    if (el === except) continue;
    el.classList.remove('open');
    const trigger = el.querySelector('.dropdown-trigger');
    if (trigger) trigger.setAttribute('aria-expanded', 'false');
  }
}

function syncSelectUI(select) {
  if (!select || !select._dropdown) return;
  const { wrap, label, menu } = select._dropdown;
  const selected = select.options[select.selectedIndex];
  label.textContent = selected ? selected.textContent : '';
  menu.replaceChildren();
  for (const opt of select.options) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'dropdown-option';
    btn.role = 'option';
    btn.textContent = opt.textContent;
    btn.setAttribute('aria-selected', String(opt.value === select.value));
    btn.onclick = () => {
      if (select.value !== opt.value) {
        select.value = opt.value;
        select.dispatchEvent(new Event('change', { bubbles: true }));
      }
      syncSelectUI(select);
      closeAllDropdowns();
      wrap.querySelector('.dropdown-trigger')?.focus();
    };
    menu.append(btn);
  }
}

function enhanceSelects() {
  for (const select of $$('select')) {
    if (select._dropdown) {
      syncSelectUI(select);
      continue;
    }
    const wrap = document.createElement('div');
    wrap.className = 'dropdown';
    select.parentNode.insertBefore(wrap, select);
    wrap.append(select);
    select.classList.add('dropdown-native');
    select.tabIndex = -1;

    const trigger = document.createElement('button');
    trigger.type = 'button';
    trigger.className = 'dropdown-trigger';
    trigger.setAttribute('aria-haspopup', 'listbox');
    trigger.setAttribute('aria-expanded', 'false');
    const label = document.createElement('span');
    label.className = 'dropdown-label';
    trigger.append(label);
    trigger.insertAdjacentHTML('beforeend', CHEVRON_SVG);

    const menu = document.createElement('div');
    menu.className = 'dropdown-menu';
    menu.role = 'listbox';

    wrap.append(trigger, menu, select);
    select._dropdown = { wrap, trigger, label, menu };

    trigger.onclick = (event) => {
      event.preventDefault();
      event.stopPropagation();
      const opening = !wrap.classList.contains('open');
      closeAllDropdowns(opening ? wrap : null);
      wrap.classList.toggle('open', opening);
      trigger.setAttribute('aria-expanded', String(opening));
    };

    trigger.onkeydown = (event) => {
      if (event.key === 'Escape') {
        closeAllDropdowns();
      } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const dir = event.key === 'ArrowDown' ? 1 : -1;
        const next = Math.max(0, Math.min(select.options.length - 1, select.selectedIndex + dir));
        if (next !== select.selectedIndex) {
          select.selectedIndex = next;
          select.dispatchEvent(new Event('change', { bubbles: true }));
          syncSelectUI(select);
        }
      }
    };

    syncSelectUI(select);
  }
}

document.addEventListener('click', (event) => {
  if (!event.target.closest('.dropdown')) closeAllDropdowns();
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') closeAllDropdowns();
});

function renderMics() {
  const sel = $('#micSel');
  const current = st.cfg.mic || '';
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

function syncEngineUI() {
  const c = st.cfg;
  const isLocalStt = c.engine === 'local';
  for (const btn of $$('#sttSeg button')) {
    btn.setAttribute('aria-pressed', String(btn.dataset.engine === c.engine));
  }
  $('#sttGroqField').hidden = isLocalStt;
  $('#sttLocalField').hidden = !isLocalStt;

  const refine = c.refineEngine || 'groq';
  for (const btn of $$('#refineSeg button')) {
    btn.setAttribute('aria-pressed', String(btn.dataset.refine === refine));
  }
  $('#refineGroqFields').hidden = refine !== 'groq';
  $('#refineLocalFields').hidden = refine !== 'local';
  $('#refineOffNote').hidden = refine !== 'off';

  const isGguf = (c.localRefineMode || 'gguf') === 'gguf';
  $('#refineGgufFields').hidden = !isGguf;
  $('#refineExeFields').hidden = !isGguf;
  $('#refineUrlField').hidden = isGguf;
  $('#refineModelField').hidden = isGguf;

  const needsGroq = c.engine === 'groq' || refine === 'groq';
  $('#groqAccountCard').hidden = !needsGroq;
}

function bindSettings() {
  const c = st.cfg;

  $('#sttSeg').onclick = (event) => {
    const btn = event.target.closest('button[data-engine]');
    if (!btn) return;
    c.engine = btn.dataset.engine;
    persist();
    syncEngineUI();
    updateStatus();
  };

  $('#refineSeg').onclick = (event) => {
    const btn = event.target.closest('button[data-refine]');
    if (!btn) return;
    c.refineEngine = btn.dataset.refine;
    c.aiClean = c.refineEngine !== 'off';
    persist();
    syncEngineUI();
    updateStatus();
  };

  for (const key of [
    'localCmd',
    'lang',
    'wake',
    'localRefineMode',
    'localRefineModelPath',
    'localRefineExe',
    'localRefineUrl',
    'localRefineModel',
  ]) {
    const el = $(`#${key}`);
    if (!el) continue;
    el.value = c[key] || '';
    el.onchange = () => {
      c[key] = el.value.trim();
      persist();
      $('#wakeEx').textContent = c.wake || 'ZFlow';
      syncEngineUI();
      updateStatus();
    };
  }
  for (const [id, field] of [
    ['groqWhisperModel', 'groqWhisperModel'],
    ['groqFastModel', 'groqFastModel'],
    ['groqLargeModel', 'groqLargeModel'],
  ]) {
    const el = $(`#${id}`);
    el.value = c[field] || '';
    el.onchange = () => {
      c[field] = el.value.trim();
      persist();
    };
  }

  renderStylePrompt();
  $('#customTxt').onchange = () => {
    if (st.cfg.mode !== 'custom') return;
    c.custom = $('#customTxt').value;
    persist();
  };
  $('#wakeEx').textContent = c.wake || 'ZFlow';
  const cmdToggle = $('#commandMode');
  if (cmdToggle) {
    cmdToggle.checked = c.commandMode !== false;
    cmdToggle.onchange = () => {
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

/* ---------- Status & Banner ---------- */

function isRefinementReady() {
  const c = st.cfg;
  if (c.refineEngine === 'groq') return keyStatus.configured;
  if (c.refineEngine === 'local') {
    return c.localRefineMode === 'server'
      ? Boolean(c.localRefineUrl)
      : Boolean(c.localRefineModelPath && c.localRefineExe);
  }
  return false;
}

function updateBanner() {
  const container = $('#banner');
  const needsGroqKey =
    (st.cfg.engine === 'groq' || st.cfg.refineEngine === 'groq') && !keyStatus.configured;
  container.innerHTML = needsGroqKey
    ? '<div class="banner"><p><b>Add your free Groq key</b> for Groq Cloud, or switch Speech-to-text and Text refinement to Local in Settings.</p><button id="bSet" type="button">Open Settings</button></div>'
    : '';
  const openBtn = $('#bSet');
  if (openBtn) openBtn.onclick = () => openView('settings');
}

function updateStatus() {
  const c = st.cfg;
  const sttOk = c.engine === 'groq' ? keyStatus.configured : Boolean(c.localCmd);
  const sttLabel = c.engine === 'groq' ? 'Groq' : 'Local';
  const refineLabel =
    c.refineEngine === 'groq' ? 'Groq AI' : c.refineEngine === 'local' ? 'Local AI' : 'Raw';
  const label = !sttOk
    ? c.engine === 'groq'
      ? 'Groq setup needed'
      : 'Local setup needed'
    : `${sttLabel} · ${refineLabel}`;
  engineOk = sttOk;
  $('#engDot').classList.toggle('on', sttOk);
  $('#engLbl').textContent = label;

  const shortcut = $('#keyLbl');
  shortcut.replaceChildren(
    watcherReady
      ? c.hands !== false
        ? 'Hold or tap to talk'
        : 'Hold to talk'
      : watcherStarting
        ? 'Checking the key listener…'
        : 'Key listener unavailable',
  );
  if (watcherReady) {
    for (const [idx, code] of c.holdKeys.entries()) {
      if (idx) shortcut.append('+');
      const kbd = document.createElement('kbd');
      kbd.textContent = keyName(code);
      shortcut.append(kbd);
    }
  }
  updateTalkButton();
  updateBanner();
}

function updateTalkButton() {
  const button = $('#talk');
  button.disabled = manualPending || phase === 'busy' || capture === 'hold' || !watcherReady;
  button.textContent =
    phase === 'busy'
      ? 'Processing…'
      : phase === 'rec' || phase === 'locked'
        ? 'Stop dictation'
        : 'Start dictation';
}

function setUiPhase(nextPhase, { syncOverlay = false } = {}) {
  phase = nextPhase;
  $('.console').dataset.phase = nextPhase;
  setStateLabel(
    nextPhase === 'rec'
      ? 'Listening…'
      : nextPhase === 'locked'
        ? 'Hands-free listening…'
        : nextPhase === 'busy'
          ? 'Working…'
          : 'Ready to listen',
  );
  $('#live').textContent =
    nextPhase === 'rec'
      ? capture === 'hold'
        ? st.cfg.hands !== false
          ? 'Release quickly to lock hands-free, or hold while speaking (Esc cancels).'
          : 'Release your talk key to transcribe (Esc cancels).'
        : 'Stop dictation to transcribe (Esc cancels).'
      : nextPhase === 'locked'
        ? 'Hands-free locked. Tap your talk key to stop (Esc cancels).'
        : '';
  updateTalkButton();
  waveform.setPhase(nextPhase);
  const busy = nextPhase === 'busy';
  indicatorQueue = indicatorQueue
    .then(() => (syncOverlay ? invoke('set_recording_indicator', { phase: nextPhase }) : undefined))
    .then(() => invoke('set_busy', { busy }))
    .catch(log);
}

/* ---------- Talk Key Binding & Watcher ---------- */

$('#keyCap').onclick = async () => {
  if (phase !== 'idle' || manualPending) return;
  watcherVersion += 1;
  watcherReady = false;
  updateStatus();
  try {
    await invoke('stop_watcher');
  } catch (err) {
    toast(`Could not pause the key listener: ${err}`);
    return;
  }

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
        st.cfg.holdKeys = bound;
        persist();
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

async function startWatcher() {
  if (phase !== 'idle' || manualPending) {
    toast('Finish the current dictation before changing the listener.');
    return;
  }
  const keys = st.cfg.holdKeys.map(vkOf).filter(Boolean);
  if (!keys.length) return;
  const version = ++watcherVersion;
  const events = new Channel();
  watcherStarting = true;
  watcherReady = false;
  updateStatus();

  events.onmessage = (line) => {
    if (version === watcherVersion) onWatcherEvent(line);
  };
  try {
    await invoke('start_watcher', {
      keys,
      mic: st.cfg.mic || '',
      handsFree: st.cfg.hands !== false,
      events,
    });
  } catch (err) {
    if (version === watcherVersion) {
      watcherStarting = false;
      watcherReady = false;
      toast(`Could not start the key listener: ${err}`);
    }
  }
  updateStatus();
}

function onWatcherEvent(line) {
  if (line.startsWith('level|')) {
    if (capture && (phase === 'rec' || phase === 'locked')) {
      waveform.pushLevel(Number(line.slice(6)));
    }
    return;
  }
  if (line === 'ready') {
    watcherStarting = false;
    watcherReady = true;
    updateStatus();
    log('Key listener ready');
    return;
  }
  if (line === 'EXIT' || line.startsWith('recorderr ')) {
    if (line === 'EXIT') {
      watcherStarting = false;
      watcherReady = false;
    }
    manualPending = false;
    capture = null;
    setUiPhase('idle', { syncOverlay: true });
    updateStatus();
    toast(
      line === 'EXIT'
        ? 'The key listener stopped. Refresh microphones to restart it.'
        : line.slice(10),
    );
    return;
  }
  if (line.startsWith('warn ') || line === 'hookfail') {
    log(line);
    return;
  }
  if (line === 'DOWN' || line === 'DOWN manual') {
    if (line === 'DOWN manual') manualPending = false;
    if (phase === 'idle' && engineOk) {
      capture = line === 'DOWN' ? 'hold' : 'manual';
      playCue('start');
      setUiPhase('rec');
    } else {
      invoke('control_recorder', { action: 'cancel' }).catch(log);
    }
    return;
  }
  if (line === 'manual rejected') {
    manualPending = false;
    updateTalkButton();
    return;
  }
  if (line === 'LOCKED' && capture === 'hold') {
    playCue('lock');
    setUiPhase('locked');
    return;
  }
  if (line === 'SHORT') {
    manualPending = false;
    capture = null;
    setUiPhase('idle');
    return;
  }
  if (line === 'CANCELLED') {
    manualPending = false;
    const wasManualOrHold = capture !== null;
    capture = null;
    if (wasManualOrHold) {
      playCue('cancel');
      setUiPhase('idle');
      $('#live').textContent = 'Cancelled.';
    }
    return;
  }
  if (line === 'STOPPED') {
    if (!capture) return;
    manualPending = false;
    playCue('stop');
    setUiPhase('busy');
    return;
  }
  if (line.startsWith('SAVED|')) {
    const [, clipIdRaw, secsRaw] = line.split('|');
    const clipId = Number(clipIdRaw);
    const secs = Number(secsRaw);
    capture = null;
    if (phase !== 'busy') setUiPhase('busy');
    void processCapture(clipId, secs);
  }
}

async function controlRecorder(action) {
  manualPending = true;
  updateTalkButton();
  try {
    await invoke('control_recorder', { action });
  } catch (err) {
    manualPending = false;
    updateTalkButton();
    toast(`Microphone listener unavailable: ${err}`);
  }
}

function toggleDictation() {
  if (manualPending || phase === 'busy' || capture === 'hold' || !watcherReady) return;
  if (capture === 'manual') {
    void controlRecorder('stop');
    return;
  }
  if (!engineOk) {
    openView('settings');
    toast('Finish engine setup first.');
    return;
  }
  void controlRecorder('start');
}

/* ---------- Transcription & AI Processing ---------- */

async function callPolish(prompts, { throwOnError = false } = {}) {
  const c = st.cfg;
  if (c.refineEngine === 'off') {
    return null;
  }
  if (c.refineEngine === 'local') {
    const isServer = c.localRefineMode === 'server';
    if (!isRefinementReady()) {
      if (throwOnError) {
        throw new Error(
          isServer
            ? 'Configure your local refinement server URL in Settings.'
            : 'Select a local GGUF model and LLM executable in Settings.',
        );
      }
      return null;
    }
    try {
      return await invoke('polish', {
        systemPrompt: prompts.systemPrompt,
        userContent: prompts.userContent,
        instruction: prompts.instruction ?? null,
        model: null,
        large: prompts.large,
        provider: isServer ? 'local_server' : 'local_gguf',
        localUrl: isServer ? c.localRefineUrl || null : null,
        localModel: isServer ? c.localRefineModel || null : null,
        localExe: isServer ? null : c.localRefineExe || null,
        localModelPath: isServer ? null : c.localRefineModelPath || null,
      });
    } catch (err) {
      log(`Local cleanup failed: ${err}`);
      if (throwOnError) throw err;
      return null;
    }
  }

  if (!keyStatus.configured) {
    if (throwOnError) {
      throw new Error('Add your Groq API key in Settings first.');
    }
    return null;
  }
  const model = prompts.large ? c.groqLargeModel : c.groqFastModel;
  try {
    return await invoke('polish', {
      systemPrompt: prompts.systemPrompt,
      userContent: prompts.userContent,
      instruction: prompts.instruction ?? null,
      model: model || null,
      large: prompts.large,
      provider: 'groq',
      localUrl: null,
      localModel: null,
      localExe: null,
      localModelPath: null,
    });
  } catch (err) {
    log(`Cleanup failed: ${err}`);
    if (throwOnError) throw err;
    return null;
  }
}

async function grabSelection() {
  try {
    return await invoke('read_selection');
  } catch (err) {
    log(`Could not copy selection: ${err}`);
    return '';
  }
}

async function paste(text, enter = false) {
  try {
    await invoke('paste_text', {
      text,
      enter,
      restoreClipboard: Boolean(st.cfg.restoreClipboard),
    });
    return true;
  } catch (err) {
    toast(`Paste failed: ${err.message || err}`);
    return false;
  }
}

async function processCapture(clipId, secs) {
  try {
    const c = st.cfg;
    setStateLabel('Transcribing…');
    const hintTerms = st.dict.map((d) => d.to);
    if (c.commandMode !== false && c.wake) {
      hintTerms.unshift(c.wake);
    }
    const hint = hintTerms
      .join(', ')
      .replace(/[^\w ,.\-]/g, '')
      .slice(0, 400);
    const transcribed = await invoke('transcribe', {
      clipId,
      localCommand: c.engine === 'local' ? c.localCmd : null,
      model: c.engine === 'groq' ? c.groqWhisperModel || null : null,
      language: c.lang,
      hint,
    });
    const raw =
      c.engine === 'local'
        ? stripLocalWhisperTimestamps(transcribed)
        : String(transcribed ?? '').trim();

    if (!raw) {
      setUiPhase('idle', { syncOverlay: true });
      toast('Heard nothing. Check your microphone.');
      return;
    }

    await finishDictation(raw, secs);
  } catch (err) {
    setUiPhase('idle', { syncOverlay: true });
    toast(`Dictation failed: ${err.message || err}`);
  }
}

async function finishDictation(raw, secs) {
  const c = st.cfg;
  let out;
  let enter = false;
  let trail = '';

  const rawWithDict = applyDictionary(raw, st.dict);
  const command = c.commandMode !== false ? parseCommandMode(rawWithDict, c.wake) : null;
  if (command) {
    if (c.refineEngine === 'off' || !isRefinementReady()) {
      setUiPhase('idle', { syncOverlay: true });
      toast('Command Mode needs Groq Cloud or a local refinement model. Configure one in Settings.');
      return;
    }
    const selection = await grabSelection();
    setStateLabel(selection ? 'Rewriting selection…' : 'Running command…');
    try {
      out = await callPolish(buildCommandPrompts(command.instruction, selection), {
        throwOnError: true,
      });
    } catch (err) {
      setUiPhase('idle', { syncOverlay: true });
      toast(`Command Mode failed: ${err.message || err}`);
      return;
    }
    if (out === null) {
      setUiPhase('idle', { syncOverlay: true });
      toast('Command Mode needs Groq Cloud or a local refinement model. Configure one in Settings.');
      return;
    }
  } else {
    const vc = extractVoiceCommands(raw);
    enter = vc.enter;
    const withDict = applyDictionary(vc.text, st.dict);
    const protectedSnips = protectSnippets(withDict, st.snips);
    let working = protectedSnips.text.replace(/(\[\[N[PL]\]\]\s*)+$/, (match) => {
      trail = match.includes('NP') ? '\n\n' : '\n';
      return '';
    });

    if (!shouldUseAiCleanup(c, working)) {
      out = c.mode === 'raw' ? working : basicCleanup(working);
    } else {
      setStateLabel('Polishing…');
      const polished = await callPolish(buildPolishPrompts(c, st.dict, working));
      out = polished === null ? basicCleanup(working) : applyDictionary(polished, st.dict);
    }
    out = restoreSnippets(out, protectedSnips.tokens);
    out = restoreLineBreakTokens(out) + trail;
  }

  const entry = {
    t: Date.now(),
    raw,
    out,
    words: countWords(out),
    rw: countWords(raw),
    secs,
    mode: command ? 'command' : c.mode,
  };
  st.hist.unshift(entry);
  st.hist = st.hist.slice(0, 500);
  if (c.engine === 'groq') {
    st.use.push({ t: entry.t, secs });
    st.use.sort((a, b) => a.t - b.t);
  }
  persist();
  renderRecent();

  if (c.autoPaste) {
    setStateLabel('Pasting…');
    const pasted = await paste(out, enter);
    if (c.notify && pasted) {
      invoke('notify_paste', { words: entry.words }).catch(log);
    }
    if (!pasted) {
      setUiPhase('idle', { syncOverlay: true });
      return;
    }
  }

  setUiPhase('idle', { syncOverlay: true });
  $('#live').textContent = out;
}

/* ---------- Init ---------- */

$('#talk').onclick = toggleDictation;
$('#openDir').onclick = () => invoke('open_data_folder').catch((err) => toast(err));
$('#testPaste').onclick = () => {
  toast('Click into another app — pasting in 3 seconds…');
  setTimeout(() => {
    void paste('Hello from ZFlow 👋');
  }, 3000);
};

(async () => {
  try {
    st = await loadState();
  } catch (err) {
    toast(`ZFlow could not load settings: ${err}`);
  }
  await refreshKeyStatus();
  await refreshMics();
  bindSettings();
  showKey();
  renderChips();
  renderRows();
  renderRecent();
  setUiPhase('idle', { syncOverlay: true });
  updateStatus();
  invoke('start_overlay').catch((err) => log(`Overlay unavailable: ${err}`));
  await startWatcher();
})();
