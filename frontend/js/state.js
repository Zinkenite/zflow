import { normalizeDictionary, normalizeSnippets } from './text.js';

const { invoke } = window.__TAURI__.core;

export const DEFAULT_STT_URL = '';
export const DEFAULT_STT_MODEL = '';
export const DEFAULT_LOCAL_REFINE_URL = '';
export const DEFAULT_LOCAL_REFINE_MODEL = '';

const SAVE_DEBOUNCE_MS = 250;

export function defaultState() {
  return {
    cfg: {
      sttUrl: DEFAULT_STT_URL,
      sttModel: DEFAULT_STT_MODEL,
      refineEngine: 'local',
      localRefineUrl: DEFAULT_LOCAL_REFINE_URL,
      localRefineModel: DEFAULT_LOCAL_REFINE_MODEL,
      holdKeys: ['ControlLeft', 'AltLeft'],
      mic: '',
      mode: 'clean',
      autoPaste: true,
      restoreClipboard: true,
      notify: false,
      soundCues: false,
      custom: 'Write like a confident founder: short sentences, no fluff.',
      commandMode: true,
      wake: 'ZFlow',
      hands: true,
      autoCheckUpdates: true,
      skippedUpdateVersion: '',
      notifiedUpdateVersion: '',
    },
    hist: [],
    dict: ['Claude Code', 'n8n', 'GoHighLevel'],
    snips: [
      {
        trigger: 'my booking link',
        text: 'You can grab a time that works for you here: https://cal.com/your-link',
      },
    ],
  };
}

let state = defaultState();
let saves = Promise.resolve();
let storageReady = false;
let saveTimer = null;
let pendingErrorHandler = null;

export function getState() {
  return state;
}

export function flushStateSave() {
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
  }
  if (!storageReady) return;
  const onError = pendingErrorHandler;
  pendingErrorHandler = null;
  const snapshot = structuredClone(state);
  saves = saves
    .then(() => invoke('save_settings', { settings: snapshot }))
    .catch((err) => {
      if (onError) onError(`Could not save settings: ${err}`);
    });
}

export function saveState(onError, { immediate = false } = {}) {
  if (!storageReady) return;
  pendingErrorHandler = onError ?? pendingErrorHandler;
  if (immediate) {
    flushStateSave();
    return;
  }
  if (saveTimer !== null) clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    saveTimer = null;
    flushStateSave();
  }, SAVE_DEBOUNCE_MS);
}

window.addEventListener('pagehide', () => {
  if (saveTimer !== null) flushStateSave();
});

export async function loadState() {
  const defaults = defaultState();
  const data = await invoke('load_settings');
  if (data) {
    state = {
      ...defaults,
      ...data,
      cfg: { ...defaults.cfg, ...(data.cfg || {}) },
    };
    if (!['local', 'off'].includes(state.cfg.refineEngine)) {
      state.cfg.refineEngine = data.cfg?.aiClean === false ? 'off' : 'local';
    }
    delete state.cfg.hotkey;
    delete state.cfg.engine;
    delete state.cfg.aiClean;
    delete state.cfg.localCmd;
    delete state.cfg.localRefineMode;
    delete state.cfg.localRefineModelPath;
    delete state.cfg.localRefineExe;
    delete state.cfg.modelUnload;
    delete state.use;
  }
  if (!['local', 'off'].includes(state.cfg.refineEngine)) {
    state.cfg.refineEngine = 'local';
  }
  if (state.cfg.mode === 'raw') {
    state.cfg.mode = 'clean';
  }
  if (!Array.isArray(state.hist)) state.hist = [];
  state.dict = normalizeDictionary(state.dict);
  state.snips = normalizeSnippets(state.snips);
  storageReady = true;
  return state;
}

export function exportHistoryData() {
  return JSON.stringify(
    {
      exportedAt: new Date().toISOString(),
      entries: state.hist,
    },
    null,
    2,
  );
}

export function clearHistory(onError) {
  state.hist = [];
  saveState(onError, { immediate: true });
}
