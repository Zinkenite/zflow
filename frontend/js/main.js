import { $, $$ } from './dom.js';
import { initHistory } from './history.js';
import { keyName, vkOf } from './keys.js';
import { createPipeline, isRefinementReady, isSttReady } from './pipeline.js';
import { initSettings } from './settings.js';
import { flushStateSave, getState, loadState, saveState } from './state.js';
import { initUpdater } from './updater.js';
import { WaveformCanvas } from './waveform.js';

const { invoke, Channel } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const LOG = [];
const waveform = new WaveformCanvas($('#wave'));

let engineOk = false;
let phase = 'idle';
let capture = null;
let manualPending = false;
let watcherVersion = 0;
let watcherStarting = true;
let watcherReady = false;
let indicatorQueue = Promise.resolve();

function log(message) {
  const entry = `${new Date().toLocaleTimeString()}  ${String(message).trim()}`;
  LOG.unshift(entry);
  LOG.length = Math.min(LOG.length, 40);
  const dbg = $('#dbg');
  if (dbg) dbg.textContent = LOG.join('\n');
}

function persist(options) {
  saveState((err) => toast(err), options);
}

function setStateLabel(text) {
  $('#state').textContent = text;
}

function setLiveText(text) {
  $('#live').textContent = text;
}

function toast(message) {
  log(message);
  if (phase === 'idle') setStateLabel('Ready to listen');
  setLiveText(message);
}

function playCue(kind) {
  if (getState().cfg.soundCues) {
    invoke('play_cue', { kind }).catch(log);
  }
}

/* ---------- Navigation & Window Chrome ---------- */

let historyView = null;
let updaterView = null;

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
  updateBanner();
  if (updaterView) updaterView.renderBanner();
  if (name === 'history' && historyView) historyView.renderHistory();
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

/* ---------- Status, Banner & UI Phase ---------- */

function updateBanner() {
  const container = $('#banner');
  const inSettings = $('#main')?.dataset.view === 'settings';
  container.innerHTML =
    !inSettings && !isSttReady(getState().cfg)
      ? '<div class="banner"><p><b>Configure Speech-to-text</b> in Settings to start dictating.</p><button id="bSet" type="button">Open Settings</button></div>'
      : '';
  const openBtn = $('#bSet');
  if (openBtn) openBtn.onclick = () => openView('settings');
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

function updateStatus() {
  const c = getState().cfg;
  const sttOk = isSttReady(c);
  const refineLabel = isRefinementReady(c) ? 'Local AI' : 'Raw';
  const label = !sttOk ? 'Server setup needed' : `Server · ${refineLabel}`;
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

function setUiPhase(nextPhase, { syncOverlay = false } = {}) {
  const c = getState().cfg;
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
  setLiveText(
    nextPhase === 'rec'
      ? capture === 'hold'
        ? c.hands !== false
          ? 'Release quickly to lock hands-free, or hold while speaking (Esc cancels).'
          : 'Release your talk key to transcribe (Esc cancels).'
        : 'Stop dictation to transcribe (Esc cancels).'
      : nextPhase === 'locked'
        ? 'Hands-free locked. Tap your talk key to stop (Esc cancels).'
        : '',
  );
  updateTalkButton();
  if (updaterView) updaterView.syncBusyState();
  waveform.setPhase(nextPhase);
  const busy = nextPhase === 'busy';
  indicatorQueue = indicatorQueue
    .then(() => (syncOverlay ? invoke('set_recording_indicator', { phase: nextPhase }) : undefined))
    .then(() => invoke('set_busy', { busy }))
    .catch(log);
}

/* ---------- Modules ---------- */

historyView = initHistory({ getState, persist, toast });

const pipeline = createPipeline({
  invoke,
  getState,
  persist,
  log,
  toast,
  setStateLabel,
  setUiPhase,
  renderRecent: historyView.renderRecent,
  setLiveText,
});

async function stopWatcherForBind() {
  watcherVersion += 1;
  watcherReady = false;
  updateStatus();
  try {
    await invoke('stop_watcher');
    return true;
  } catch (err) {
    toast(`Could not pause the key listener: ${err}`);
    return false;
  }
}

const settingsView = initSettings({
  invoke,
  getState,
  persist,
  log,
  toast,
  callPolish: pipeline.callPolish,
  updateStatus,
  startWatcher,
  stopWatcherForBind,
  canStartKeyBind: () => phase === 'idle' && !manualPending,
});

updaterView = initUpdater({
  invoke,
  Channel,
  listen,
  getState,
  persist,
  flushStateSave,
  log,
  openView,
  canInstallUpdate: () => phase === 'idle' && !manualPending,
});

/* ---------- Watcher IPC ---------- */

async function startWatcher() {
  if (phase !== 'idle' || manualPending) {
    toast('Finish the current dictation before changing the listener.');
    return;
  }
  const c = getState().cfg;
  const keys = c.holdKeys.map(vkOf).filter(Boolean);
  if (!keys.length) return;
  const version = ++watcherVersion;
  const events = new Channel();
  watcherStarting = true;
  watcherReady = false;
  updateStatus();

  events.onmessage = (event) => {
    if (version === watcherVersion) onWatcherEvent(event);
  };
  try {
    await invoke('start_watcher', {
      keys,
      mic: c.mic || '',
      handsFree: c.hands !== false,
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

function onWatcherEvent(event) {
  if (!event || typeof event.type !== 'string') return;
  switch (event.type) {
    case 'level':
      if (capture && (phase === 'rec' || phase === 'locked')) {
        waveform.pushLevel(event.level);
      }
      return;
    case 'ready':
      watcherStarting = false;
      watcherReady = true;
      updateStatus();
      log('Key listener ready');
      return;
    case 'exit':
    case 'record_err':
      if (event.type === 'exit') {
        watcherStarting = false;
        watcherReady = false;
      }
      manualPending = false;
      capture = null;
      setUiPhase('idle', { syncOverlay: true });
      updateStatus();
      toast(
        event.type === 'exit'
          ? 'The key listener stopped. Refresh microphones to restart it.'
          : event.message,
      );
      return;
    case 'warn':
      log(`warn ${event.message}`);
      return;
    case 'hook_fail':
      log('hookfail');
      return;
    case 'down':
      if (event.manual) manualPending = false;
      if (phase === 'idle' && engineOk) {
        capture = event.manual ? 'manual' : 'hold';
        playCue('start');
        setUiPhase('rec');
        pipeline.preloadModels();
      } else {
        invoke('control_recorder', { action: 'cancel' }).catch(log);
      }
      return;
    case 'manual_rejected':
      manualPending = false;
      updateTalkButton();
      return;
    case 'locked':
      if (capture === 'hold') {
        playCue('lock');
        setUiPhase('locked');
      }
      return;
    case 'short':
      manualPending = false;
      capture = null;
      setUiPhase('idle');
      return;
    case 'cancelled': {
      manualPending = false;
      const wasManualOrHold = capture !== null;
      capture = null;
      if (wasManualOrHold) {
        playCue('cancel');
        setUiPhase('idle');
        setLiveText('Cancelled.');
      }
      return;
    }
    case 'stopped':
      if (!capture) return;
      manualPending = false;
      playCue('stop');
      setUiPhase('busy');
      return;
    case 'saved':
      capture = null;
      if (phase !== 'busy') setUiPhase('busy');
      void pipeline.processCapture(event.clip_id, event.secs);
      return;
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

/* ---------- Init ---------- */

$('#talk').onclick = toggleDictation;
$('#openDir').onclick = () => invoke('open_data_folder').catch((err) => toast(err));
$('#testPaste').onclick = () => {
  toast('Click into another app — pasting in 3 seconds…');
  setTimeout(() => {
    void pipeline.paste('Hello from ZFlow 👋');
  }, 3000);
};

(async () => {
  try {
    await loadState();
  } catch (err) {
    toast(`ZFlow could not load settings: ${err}`);
  }
  await settingsView.refreshMics();
  settingsView.bindSettings();
  updaterView.bindUI();
  settingsView.showKey();
  settingsView.renderChips();
  settingsView.renderRows();
  historyView.renderRecent();
  setUiPhase('idle', { syncOverlay: true });
  updateStatus();
  await invoke('start_overlay').catch((err) => log(`Overlay unavailable: ${err}`));
  await startWatcher();
})();
