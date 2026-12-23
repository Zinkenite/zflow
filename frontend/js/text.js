export const DEFAULT_MODELS = {
  whisper: 'whisper-large-v3-turbo',
  fast: 'openai/gpt-oss-20b',
  large: 'openai/gpt-oss-120b',
};

export const LIMITS = { h: 7200, d: 28800 };

export const MODES = [
  {
    id: 'clean',
    n: 'Clean',
    d: 'Removes ums and repeats, fixes punctuation. Keeps your words.',
    p: 'Clean up this dictated text: remove filler words (um, uh, like, you know), false starts and repetitions, fix punctuation, capitalization and obvious mis-hearings. Keep the speaker\'s wording, tone and meaning. If the speaker corrects themselves ("no wait, I mean…"), keep only the correction.',
  },
  {
    id: 'email',
    n: 'Email',
    d: 'Polished, friendly and professional, with paragraphs.',
    p: 'Turn this dictated text into a polished, friendly, professional email body. Use short paragraphs. Keep every fact and request. Do not invent a subject, names or a signature that were not said.',
  },
  {
    id: 'chat',
    n: 'Chat',
    d: 'Short and casual for Slack, Discord or texts.',
    p: 'Turn this dictated text into a short, casual chat message for Slack or a text. Lowercase is fine, no greeting or sign-off, keep it brief and natural.',
  },
  {
    id: 'prompt',
    n: 'AI prompt',
    d: 'Clear, structured instructions for Claude Code, Cursor or ChatGPT.',
    p: 'Turn this dictated text into a clear, well-structured prompt for an AI coding assistant. Keep every requirement, file name and technical term exactly. Use short paragraphs or a numbered list of steps where it helps. Do not add requirements that were not said.',
  },
  {
    id: 'notes',
    n: 'Notes',
    d: 'Bullet points you can scan later.',
    p: 'Turn this dictated text into concise bullet-point notes using "- " bullets. Keep every fact, number, name and action item.',
  },
  {
    id: 'custom',
    n: 'Custom',
    d: 'Your own instructions, below.',
    p: '',
  },
  {
    id: 'raw',
    n: 'Raw',
    d: 'Exactly what the engine heard. No AI.',
    p: '',
  },
];

const SMART_INSTRUCTION =
  'Also: if the speaker corrects themselves ("actually", "I mean", "no wait", "scratch that"), keep only the corrected version. If they list things with number or sequence words ("one … two …", "first … second …"), format them as a numbered list with one item per line. Keep the tokens [[NL]], [[NP]], and [[SNIP_N]] exactly as written.';

const NEED_AI_RE =
  /\b(actually|i mean|no wait|scratch that|rather)\b|\b(one|first)\b.*\b(two|second)\b/i;

const HESITATION_RE = /(?:^|\s)\b(?:um+|uh+|erm|uhm)\b[,.]?(?=\s|$)/gi;
const COMMA_FILLER_RE = /(?:,\s*)(?:you know|i mean)\s*,/gi;
const LEADING_FILLER_RE = /^(?:you know|i mean)\s*,\s*/i;
const WORD_CHAR_RE = /[\p{L}\p{N}]/u;
const CJK_RE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;

export function countWords(text) {
  return (String(text ?? '').trim().match(/\S+/g) || []).length;
}

export function escapeRegex(str) {
  return String(str).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function boundaryPair(term) {
  const chars = [...term];
  const first = chars[0] ?? '';
  const last = chars[chars.length - 1] ?? '';
  const left = CJK_RE.test(first)
    ? ''
    : WORD_CHAR_RE.test(first)
      ? '(?<![\\p{L}\\p{N}])'
      : '(?<!\\S)';
  const right = CJK_RE.test(last)
    ? ''
    : WORD_CHAR_RE.test(last)
      ? '(?![\\p{L}\\p{N}])'
      : '(?!\\S)';
  return [left, right];
}

function buildSinglePassTermRegex(terms, allowTrailingPunct = false) {
  const sorted = [...terms].sort((a, b) => b.length - a.length);
  const parts = sorted.map((term) => {
    const [left, right] = boundaryPair(term);
    const tail = allowTrailingPunct ? '[.!]?' : '';
    return `${left}${escapeRegex(term)}${right}${tail}`;
  });
  return new RegExp(parts.join('|'), 'giu');
}

export function applyDictionary(text, dict) {
  const src = String(text ?? '');
  if (!src || !Array.isArray(dict) || !dict.length) return src;
  const lookup = new Map();
  for (const entry of dict) {
    const from = String(entry?.from ?? '').trim();
    if (!from) continue;
    lookup.set(from.toLowerCase(), String(entry?.to ?? ''));
  }
  if (!lookup.size) return src;
  const re = buildSinglePassTermRegex(lookup.keys(), false);
  return src.replace(re, (match) => lookup.get(match.toLowerCase()) ?? match);
}

export function protectSnippets(text, snips) {
  const src = String(text ?? '');
  const tokens = new Map();
  if (!src || !Array.isArray(snips) || !snips.length) {
    return { text: src, tokens };
  }
  const lookup = new Map();
  for (const entry of snips) {
    const trigger = String(entry?.trigger ?? '').trim();
    if (!trigger) continue;
    lookup.set(trigger.toLowerCase(), String(entry?.text ?? ''));
  }
  if (!lookup.size) {
    return { text: src, tokens };
  }
  const re = buildSinglePassTermRegex(lookup.keys(), true);
  let counter = 0;
  const replaced = src.replace(re, (match) => {
    const key = match.replace(/[.!]$/, '').toLowerCase();
    const expansion = lookup.get(key);
    if (expansion === undefined) return match;
    const token = `[[SNIP_${counter++}]]`;
    tokens.set(token, expansion);
    return token;
  });
  return { text: replaced, tokens };
}

export function restoreSnippets(text, tokens) {
  let out = String(text ?? '');
  if (!tokens || !tokens.size) return out;
  for (const [token, expansion] of tokens.entries()) {
    out = out.replace(new RegExp(escapeRegex(token), 'g'), () => expansion);
  }
  return out;
}

export function basicCleanup(text) {
  let out = String(text ?? '');
  out = out.replace(HESITATION_RE, ' ');
  out = out.replace(COMMA_FILLER_RE, ',');
  out = out.replace(LEADING_FILLER_RE, '');
  out = out
    .replace(/\s+([,.!?])/g, '$1')
    .replace(/^[,\s]+/, '')
    .replace(/\s{2,}/g, ' ')
    .trim();
  if (!out) return out;
  out = out[0].toUpperCase() + out.slice(1);
  if (!/[.!?]$/.test(out)) out += '.';
  return out;
}

export function extractVoiceCommands(text) {
  let enter = false;
  let out = String(text ?? '');
  out = out.replace(/[\s,.]*\b(?:press|hit)\s+enter\b[\s.!]*$/i, () => {
    enter = true;
    return '';
  });
  out = out
    .replace(/[\s,.]*\bnew\s+paragraph\b[\s,.]*/gi, ' [[NP]] ')
    .replace(/[\s,.]*\b(?:new\s+line|next\s+line)\b[\s,.]*/gi, ' [[NL]] ');
  return { text: out.trim(), enter };
}

export function restoreLineBreakTokens(text) {
  return String(text ?? '')
    .replace(/\s*\[\[NP\]\]\s*/g, '\n\n')
    .replace(/\s*\[\[NL\]\]\s*/g, '\n')
    .replace(/(\n)([a-z])/g, (_, nl, ch) => nl + ch.toUpperCase())
    .trim();
}

export function parseCommandMode(raw, wakeName) {
  const trimmedWake = String(wakeName ?? '').trim();
  const parts = trimmedWake
    .split(/[\s\-_]+/)
    .map((part) => part.replace(/[^\p{L}\p{N}]/gu, ''))
    .filter(Boolean);
  if (!parts.length) return null;
  const spokenWake = parts.map(escapeRegex).join('[\\s.\\-]+');
  const re = new RegExp(
    `^\\s*(?:hey|ok|okay|hi)[,.:;!?]?\\s+${spokenWake}\\b(?:[,.:;!?—–\\-]|\\s)*`,
    'i',
  );
  const src = String(raw ?? '');
  if (!re.test(src)) return null;
  const instruction = src.replace(re, '').trim();
  if (!instruction) return null;
  return { instruction };
}

export function shouldUseAiCleanup(cfg, text) {
  if (cfg.mode === 'raw' || !cfg.aiClean) return false;
  if (cfg.mode === 'clean' && countWords(text) < 7 && !NEED_AI_RE.test(text)) return false;
  return true;
}

export function buildPolishPrompts(cfg, dict, text) {
  const mode = MODES.find((m) => m.id === cfg.mode);
  const instruction = cfg.mode === 'custom' ? cfg.custom : (mode?.p ?? MODES[0].p);
  const terms = (dict || [])
    .map((d) => String(d?.to ?? '').trim())
    .filter(Boolean)
    .join(', ');
  const systemPrompt = [
    instruction,
    `Spell these terms exactly: ${terms || '(none)'}.`,
    `Keep any URLs or snippet tokens (like [[SNIP_0]]) exactly as written. ${SMART_INSTRUCTION}`,
    'Return ONLY the final text with no preamble, quotes or explanation.',
  ].join('\n');
  return {
    systemPrompt,
    userContent: String(text ?? ''),
    large: cfg.mode === 'email' || cfg.mode === 'custom',
  };
}

export function buildCommandPrompts(instruction, selectedText) {
  const cleanInstruction = String(instruction ?? '').trim();
  const cleanSelection = String(selectedText ?? '');
  if (cleanSelection) {
    return {
      systemPrompt:
        'You are a writing assistant inside a dictation app. Apply the spoken instruction to the selected text and return ONLY the rewritten text, nothing else (no preamble, no quotes).',
      instruction: cleanInstruction,
      userContent: cleanSelection,
      large: true,
    };
  }
  return {
    systemPrompt:
      'You are a writing assistant inside a dictation app. Do what the spoken instruction asks and return ONLY the text to insert at the cursor, nothing else (no preamble, no quotes).',
    instruction: cleanInstruction,
    userContent: '',
    large: true,
  };
}

export function stripLocalWhisperTimestamps(text) {
  return String(text ?? '')
    .replace(/\[[\d:.\s\->]+\]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

export function formatDuration(ms) {
  const mins = Math.max(1, Math.ceil(ms / 60000));
  return mins >= 60 ? `${Math.floor(mins / 60)}h ${mins % 60}m` : `${mins}m`;
}

export function weekStartMs(nowMs = Date.now()) {
  const date = new Date(nowMs);
  date.setHours(0, 0, 0, 0);
  date.setDate(date.getDate() - ((date.getDay() + 6) % 7));
  return date.getTime();
}

export function computeUsage(useEntries, nowMs = Date.now()) {
  const list = (Array.isArray(useEntries) ? useEntries : []).filter(
    (entry) => entry && entry.t > nowMs - 864e5 && entry.secs >= 0,
  );
  const windowStats = (key, windowMs) => {
    const bucket = list.filter((entry) => entry.t > nowMs - windowMs);
    const used = bucket.reduce((sum, entry) => sum + (Number(entry.secs) || 0), 0);
    const limit = LIMITS[key];
    const pct = Math.min(100, (used / limit) * 100);
    const freesInMs = bucket.length ? Math.max(0, bucket[0].t + windowMs - nowMs) : 0;
    return { used, limit, pct, freesInMs, hasEntries: bucket.length > 0 };
  };
  return {
    filtered: list,
    hour: windowStats('h', 36e5),
    day: windowStats('d', 864e5),
  };
}

export function computeStats(hist, nowMs = Date.now()) {
  const items = Array.isArray(hist) ? hist : [];
  const startOfDay = new Date(nowMs);
  startOfDay.setHours(0, 0, 0, 0);
  const dayMs = startOfDay.getTime();
  const ws = weekStartMs(nowMs);

  const today = items.filter((h) => h && h.t >= dayMs);
  const week = items.filter((h) => h && h.t >= ws);

  const sum = (arr, key) => arr.reduce((acc, h) => acc + (Number(h?.[key]) || 0), 0);
  const totalRawWords = sum(items, 'rw');
  const totalSecs = sum(items, 'secs');
  const savedMinutes = Math.max(
    0,
    items.reduce((acc, h) => acc + (Number(h?.words) || 0) / 40 - (Number(h?.secs) || 0) / 60, 0),
  );
  const todayMins = sum(today, 'secs') / 60;

  return {
    todayCount: today.length,
    todayWords: sum(today, 'words'),
    todayMins: todayMins < 10 ? todayMins.toFixed(1) : String(Math.round(todayMins)),
    weekWords: sum(week, 'words'),
    allTimeWords: sum(items, 'words'),
    avgWpm: totalSecs > 3 ? Math.round(totalRawWords / (totalSecs / 60)) : 0,
    savedMinutes,
    totalCount: items.length,
  };
}
