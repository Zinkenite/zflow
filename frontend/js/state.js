import { DEFAULT_MODELS } from './text.js';

const { invoke } = window.__TAURI__.core;

export const DEFAULT_LOCAL_CMD =
  'C:\\Storage\\zcode\\local_models\\bin\\whisper\\whisper-cli.exe -m "C:\\Storage\\zcode\\local_models\\ggml-large-v3-turbo-q5_0.bin" -f "{file}" -nt -np';
export const DEFAULT_LOCAL_REFINE_MODEL_PATH =
  'C:\\Storage\\zcode\\local_models\\qwen2.5-3b-instruct-q4_k_m.gguf';
export const DEFAULT_LOCAL_REFINE_EXE =
  'C:\\Storage\\zcode\\local_models\\bin\\llama\\llama-server.exe';
export const DEFAULT_LOCAL_REFINE_URL = 'http://127.0.0.1:11434/v1';
export const DEFAULT_LOCAL_REFINE_MODEL = 'qwen2.5:3b';

export function defaultState() {
  return {
    cfg: {
      engine: 'groq',
      localCmd: DEFAULT_LOCAL_CMD,
      refineEngine: 'groq',
      localRefineMode: 'gguf',
      localRefineModelPath: DEFAULT_LOCAL_REFINE_MODEL_PATH,
      localRefineExe: DEFAULT_LOCAL_REFINE_EXE,
      localRefineUrl: DEFAULT_LOCAL_REFINE_URL,
      localRefineModel: DEFAULT_LOCAL_REFINE_MODEL,
      holdKeys: ['ControlLeft', 'AltLeft'],
      mic: '',
      mode: 'clean',
      autoPaste: true,
      restoreClipboard: true,
      aiClean: true,
      notify: false,
      soundCues: false,
      custom: 'Write like a confident founder: short sentences, no fluff.',
      commandMode: true,
      wake: 'ZFlow',
      lang: 'en',
      hands: true,
      groqWhisperModel: DEFAULT_MODELS.whisper,
      groqFastModel: DEFAULT_MODELS.fast,
      groqLargeModel: DEFAULT_MODELS.large,
    },
    hist: [],
    use: [],
    dict: [
      { from: 'claude code', to: 'Claude Code' },
      { from: 'n eight n', to: 'n8n' },
      { from: 'go high level', to: 'GoHighLevel' },
    ],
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

export function getState() {
  return state;
}

export function saveState(onError) {
  if (!storageReady) return;
  const snapshot = structuredClone(state);
  delete snapshot.cfg.groqKey;
  saves = saves
    .then(() => invoke('save_settings', { settings: snapshot }))
    .catch((err) => {
      if (onError) onError(`Could not save settings: ${err}`);
    });
}

export async function loadState() {
  const defaults = defaultState();
  const data = await invoke('load_settings');
  if (data) {
    state = {
      ...defaults,
      ...data,
      cfg: { ...defaults.cfg, ...(data.cfg || {}) },
    };
    delete state.cfg.groqKey;
    delete state.cfg.hotkey;
  }
  if (!['groq', 'local'].includes(state.cfg.engine)) {
    state.cfg.engine = 'groq';
  }
  if (!data?.cfg?.refineEngine) {
    state.cfg.refineEngine = state.cfg.aiClean === false ? 'off' : 'groq';
  }
  if (!['groq', 'local', 'off'].includes(state.cfg.refineEngine)) {
    state.cfg.refineEngine = 'groq';
  }
  state.cfg.aiClean = state.cfg.refineEngine !== 'off';
  if (!['gguf', 'server'].includes(state.cfg.localRefineMode)) {
    state.cfg.localRefineMode = 'gguf';
  }
  if (!Array.isArray(state.hist)) state.hist = [];
  if (!Array.isArray(state.dict)) state.dict = [];
  if (!Array.isArray(state.snips)) state.snips = [];
  if (!Array.isArray(state.use)) state.use = [];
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
  saveState(onError);
}
