import assert from 'node:assert/strict';
import test from 'node:test';

import { hasModifierOnlyCombo, keyName, vkOf } from '../../frontend/js/keys.js';
import {
  applyDictionary,
  basicCleanup,
  buildCommandPrompts,
  buildPolishPrompts,
  computeStats,
  computeUsage,
  extractVoiceCommands,
  parseCommandMode,
  protectSnippets,
  restoreLineBreakTokens,
  restoreSnippets,
  stripLocalWhisperTimestamps,
} from '../../frontend/js/text.js';

test('parseCommandMode matches configured wake names uniformly and rejects empty instructions', () => {
  assert.deepEqual(parseCommandMode('Hey ZFlow, make this shorter', 'ZFlow'), {
    instruction: 'make this shorter',
  });
  assert.deepEqual(parseCommandMode('Hey, ZFlow: fix grammar', 'ZFlow'), {
    instruction: 'fix grammar',
  });
  assert.deepEqual(parseCommandMode('Okay ZFlow — make this formal', 'ZFlow'), {
    instruction: 'make this formal',
  });
  assert.deepEqual(parseCommandMode('Hey Jarvis summarize', 'Jarvis'), {
    instruction: 'summarize',
  });
  assert.deepEqual(parseCommandMode('Hey My Assistant, draft a reply', 'My Assistant'), {
    instruction: 'draft a reply',
  });
  // Dictionary can normalize any misheard wake word before parseCommandMode runs.
  const normalized = applyDictionary('Hey see flow, bullet points', [
    { from: 'see flow', to: 'ZFlow' },
  ]);
  assert.deepEqual(parseCommandMode(normalized, 'ZFlow'), {
    instruction: 'bullet points',
  });
  assert.equal(parseCommandMode('Hey see flow, bullet points', 'ZFlow'), null);
  assert.equal(parseCommandMode('Hey ZFlow', 'ZFlow'), null);
  assert.equal(parseCommandMode('Hey ZFlow,   ', 'ZFlow'), null);
  assert.equal(parseCommandMode('Hey everyone how are you', ''), null);
  assert.equal(parseCommandMode('Okay sounds good', '   '), null);
  assert.equal(parseCommandMode('Just normal dictation', 'ZFlow'), null);
});

test('basicCleanup removes hesitations without deleting meaningful phrases', () => {
  assert.equal(basicCleanup('um so uh send it tomorrow'), 'So send it tomorrow.');
  assert.equal(basicCleanup('Do you know him?'), 'Do you know him?');
  assert.equal(basicCleanup('What kind of coffee?'), 'What kind of coffee?');
  assert.equal(basicCleanup('It is sort of working'), 'It is sort of working.');
  assert.equal(basicCleanup('well, you know, let us ship it'), 'Well, let us ship it.');
  assert.equal(basicCleanup('erm   hello , world'), 'Hello, world.');
});

test('applyDictionary supports Unicode, punctuation terms, single-pass, and $ literals', () => {
  const dict = [
    { from: 'c++', to: 'C++' },
    { from: 'dot net', to: '.NET' },
    { from: '.net', to: '.NET Core' },
    { from: 'claude', to: 'Claude AI' },
    { from: 'claude code', to: 'Claude Code' },
    { from: 'price token', to: '$& $$ $1' },
    { from: '앤에잇앤', to: 'n8n' },
    { from: '東京', to: 'Tokyo' },
  ];
  assert.equal(
    applyDictionary('I write c++ and claude code with dot net', dict),
    'I write C++ and Claude Code with .NET',
  );
  assert.equal(applyDictionary('Literal price token here', dict), 'Literal $& $$ $1 here');
  assert.equal(applyDictionary('저는 앤에잇앤을 써요', dict), '저는 n8n을 써요');
  assert.equal(applyDictionary('私は東京に行きます', dict), '私はTokyoに行きます');
  assert.equal(applyDictionary('Upgrade .net today', dict), 'Upgrade .NET Core today');
});

test('protectSnippets and restoreSnippets preserve exact URLs and $ characters', () => {
  const snips = [
    { trigger: 'my booking link', text: 'https://cal.com/example?ref=$&$$100' },
  ];
  const protectedResult = protectSnippets('Book at my booking link.', snips);
  assert.equal(protectedResult.text, 'Book at [[SNIP_0]]');

  // Simulate an AI rewrite touching surrounding punctuation without corrupting token.
  const aiOutput = 'Please book here: [[SNIP_0]].';
  assert.equal(
    restoreSnippets(aiOutput, protectedResult.tokens),
    'Please book here: https://cal.com/example?ref=$&$$100.',
  );
});

test('extractVoiceCommands and restoreLineBreakTokens preserve newlines and enter', () => {
  const cmd = extractVoiceCommands('hello new line world new paragraph thanks press enter');
  assert.equal(cmd.enter, true);
  assert.equal(restoreLineBreakTokens(cmd.text), 'hello\nWorld\n\nThanks');
});

test('buildPolishPrompts and buildCommandPrompts separate system and user content', () => {
  const polish = buildPolishPrompts(
    { mode: 'email', custom: '', aiClean: true },
    [{ from: 'zflow', to: 'ZFlow' }],
    'say hi to [[SNIP_0]]',
  );
  assert.equal(polish.large, true);
  assert.doesNotMatch(polish.systemPrompt, /ZFlow/);
  assert.equal(polish.userContent, 'say hi to [[SNIP_0]]');

  const cmd = buildCommandPrompts('Make formal', 'yo what is up');
  assert.equal(cmd.large, true);
  assert.match(cmd.systemPrompt, /writing assistant/);
  assert.equal(cmd.instruction, 'Make formal');
  assert.equal(cmd.userContent, 'yo what is up');

  const cmdNoSel = buildCommandPrompts('Write a haiku', '');
  assert.equal(cmdNoSel.instruction, 'Write a haiku');
  assert.equal(cmdNoSel.userContent, '');
});

test('stripLocalWhisperTimestamps removes bracketed timings', () => {
  assert.equal(
    stripLocalWhisperTimestamps('[00:00:00.000 --> 00:00:02.000]  Hello   world'),
    'Hello world',
  );
});

test('computeStats and computeUsage handle null fields and rolling windows', () => {
  const now = new Date('2026-12-23T12:00:00Z').getTime();
  const hist = [
    { t: now - 1000, raw: 'one two three four', out: 'One two three four.', words: 4, rw: 4, secs: 2 },
    { t: now - 5000, raw: null, out: 'Fallback entry', words: 2, rw: 2, secs: 4 },
  ];
  const stats = computeStats(hist, now);
  assert.equal(stats.todayCount, 2);
  assert.equal(stats.weekWords, 6);
  assert.equal(stats.avgWpm, 60);
  assert.equal(stats.totalCount, 2);

  const usage = computeUsage(
    [
      { t: now - 90_000_000, secs: 500 }, // older than 24h -> filtered
      { t: now - 1_000_000, secs: 60 },
      { t: now - 10_000_000, secs: 120 },
    ],
    now,
  );
  assert.equal(usage.filtered.length, 2);
  assert.equal(usage.hour.used, 60);
  assert.equal(usage.day.used, 180);
  assert.ok(usage.hour.freesInMs > 0);
});

test('keys helper maps virtual keys, labels, and modifier-only combos', () => {
  assert.equal(vkOf('ControlLeft'), 0xa2);
  assert.equal(vkOf('F9'), 0x78);
  assert.equal(vkOf('KeyA'), 65);
  assert.equal(vkOf('Digit5'), 53);
  assert.equal(keyName('ControlLeft'), 'Left Ctrl');
  assert.equal(keyName('BracketLeft'), '[');
  assert.equal(hasModifierOnlyCombo(['ControlLeft', 'AltLeft']), true);
  assert.equal(hasModifierOnlyCombo(['ControlLeft', 'BracketLeft']), false);
});
