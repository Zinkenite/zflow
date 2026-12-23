export const VK_MAP = {
  ControlLeft: 0xa2,
  ControlRight: 0xa3,
  AltLeft: 0xa4,
  AltRight: 0xa5,
  ShiftLeft: 0xa0,
  ShiftRight: 0xa1,
  MetaLeft: 0x5b,
  MetaRight: 0x5c,
  Space: 0x20,
  CapsLock: 0x14,
  Tab: 0x09,
  Enter: 0x0d,
  NumpadEnter: 0x0d,
  Backspace: 0x08,
  Delete: 0x2e,
  Insert: 0x2d,
  Home: 0x24,
  End: 0x23,
  PageUp: 0x21,
  PageDown: 0x22,
  ArrowLeft: 0x25,
  ArrowUp: 0x26,
  ArrowRight: 0x27,
  ArrowDown: 0x28,
  ScrollLock: 0x91,
  Pause: 0x13,
  NumLock: 0x90,
  ContextMenu: 0x5d,
  Semicolon: 0xba,
  Equal: 0xbb,
  Comma: 0xbc,
  Minus: 0xbd,
  Period: 0xbe,
  Slash: 0xbf,
  Backquote: 0xc0,
  BracketLeft: 0xdb,
  Backslash: 0xdc,
  BracketRight: 0xdd,
  Quote: 0xde,
  NumpadMultiply: 0x6a,
  NumpadAdd: 0x6b,
  NumpadSubtract: 0x6d,
  NumpadDecimal: 0x6e,
  NumpadDivide: 0x6f,
};

const KEY_LABELS = {
  BracketLeft: '[',
  BracketRight: ']',
  Semicolon: ';',
  Quote: "'",
  Comma: ',',
  Period: '.',
  Slash: '/',
  Backslash: '\\',
  Minus: '-',
  Equal: '=',
  Backquote: '`',
};

const MODIFIER_RE = /^(Control|Alt|Shift|Meta)(Left|Right)$/;

export function vkOf(code) {
  if (VK_MAP[code]) return VK_MAP[code];
  let match;
  if ((match = /^F(\d+)$/.exec(code))) {
    const num = Number(match[1]);
    return num >= 1 && num <= 24 ? 0x6f + num : 0;
  }
  if ((match = /^Key([A-Z])$/.exec(code))) return match[1].charCodeAt(0);
  if ((match = /^Digit(\d)$/.exec(code))) return 0x30 + Number(match[1]);
  if ((match = /^Numpad(\d)$/.exec(code))) return 0x60 + Number(match[1]);
  return 0;
}

export function keyName(code) {
  const match = MODIFIER_RE.exec(code);
  if (match) {
    const label = match[1] === 'Meta' ? 'Win' : match[1] === 'Control' ? 'Ctrl' : match[1];
    return `${match[2]} ${label}`;
  }
  return KEY_LABELS[code] || String(code ?? '').replace(/^(Key|Digit)/, '');
}

export function isModifierCode(code) {
  return MODIFIER_RE.test(String(code ?? ''));
}

export function hasModifierOnlyCombo(codes) {
  return Array.isArray(codes) && codes.length > 0 && codes.every(isModifierCode);
}
