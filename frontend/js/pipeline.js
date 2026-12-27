import {
  basicCleanup,
  buildCommandPrompts,
  buildPolishPrompts,
  buildSttDictionaryPrompt,
  countWords,
  effectiveModeId,
  expandSnippets,
  extractVoiceCommands,
  findReferencedSnippetVariables,
  hasDictionaryLeak,
  hasOnlyGroundedSnippetExpansions,
  isCommandModeAllowed,
  isModeAllowed,
  joinLineBreakSegments,
  matchedSnippetTriggers,
  parseCommandMode,
  restoreLineBreakTokens,
  shouldUseAiCleanup,
  splitAtSentenceEnds,
  splitLineBreakSegments,
  standaloneSnippetTrigger,
  stripLocalWhisperTimestamps,
} from './text.js';

export function isSttReady(cfg) {
  const url = String(cfg?.sttUrl ?? '').trim();
  if (!url) return false;
  if (/\/inference\/?$/i.test(url)) return true;
  return Boolean(String(cfg?.sttModel ?? '').trim());
}

export function isRefinementReady(cfg) {
  return (
    cfg?.refineEngine === 'local' &&
    Boolean(String(cfg?.localRefineUrl ?? '').trim()) &&
    Boolean(String(cfg?.localRefineModel ?? '').trim())
  );
}

export function createPipeline({
  invoke,
  getState,
  persist,
  log,
  toast,
  setStateLabel,
  setUiPhase,
  renderRecent,
  setLiveText,
}) {
  function preloadModels() {
    const c = getState().cfg;
    const targets = [];
    const sttUrl = String(c?.sttUrl ?? '').trim();
    const sttModel = String(c?.sttModel ?? '').trim();
    if (sttUrl && sttModel) {
      targets.push({ localUrl: sttUrl, localModel: sttModel });
    }
    if (isRefinementReady(c)) {
      targets.push({
        localUrl: String(c.localRefineUrl).trim(),
        localModel: String(c.localRefineModel).trim(),
      });
    }
    if (targets.length) {
      invoke('preload_models', { targets }).catch(log);
    }
  }

  async function callPolish(prompts, { throwOnError = false } = {}) {
    const c = getState().cfg;
    if (c.refineEngine === 'off') {
      return null;
    }
    if (c.refineEngine === 'local') {
      if (!isRefinementReady(c)) {
        if (throwOnError) {
          throw new Error('Configure your local refinement Server URL and Model in Settings.');
        }
        return null;
      }
      try {
        return await invoke('polish', {
          systemPrompt: prompts.systemPrompt,
          userContent: prompts.userContent,
          instruction: prompts.instruction ?? null,
          localUrl: c.localRefineUrl,
          localModel: c.localRefineModel || null,
          temperature: prompts.temperature ?? null,
          enableThinking: prompts.enableThinking ?? null,
        });
      } catch (err) {
        log(`Local cleanup failed: ${err}`);
        if (throwOnError) throw err;
        return null;
      }
    }
    return null;
  }

  async function grabSelection() {
    try {
      return await invoke('read_selection');
    } catch (err) {
      log(`Could not copy selection: ${err}`);
      return '';
    }
  }

  async function expandSnippetsWithContext(text, snips) {
    if (!text || !Array.isArray(snips) || !snips.length) return text;
    const needed = findReferencedSnippetVariables(text, snips);
    if (!needed.has('clipboard')) {
      return expandSnippets(text, snips);
    }
    let clipboard = '';
    try {
      const value = await invoke('read_clipboard');
      if (typeof value === 'string') clipboard = value;
    } catch (err) {
      log(`Could not read clipboard for snippet: ${err}`);
    }
    return expandSnippets(text, snips, { clipboard });
  }

  async function paste(text, enter = false) {
    try {
      await invoke('paste_text', {
        text,
        enter,
        restoreClipboard: Boolean(getState().cfg.restoreClipboard),
      });
      return true;
    } catch (err) {
      toast(`Paste failed: ${err.message || err}`);
      return false;
    }
  }

  async function finishDictation(raw, secs) {
    const st = getState();
    const c = st.cfg;
    let out;
    let enter = false;
    let trail = '';

    const command =
      c.commandMode !== false && isCommandModeAllowed(c)
        ? parseCommandMode(raw, c.wake, st.snips)
        : null;
    if (command) {
      if (c.refineEngine === 'off' || !isRefinementReady(c)) {
        toast('Command Mode needs a local refinement server. Configure one in Settings.');
        return;
      }
      const selection = await grabSelection();
      const instruction = await expandSnippetsWithContext(command.instruction, st.snips);
      setStateLabel(selection ? 'Rewriting selection…' : 'Running command…');
      try {
        out = await callPolish(buildCommandPrompts(instruction, selection), {
          throwOnError: true,
        });
      } catch (err) {
        toast(`Command Mode failed: ${err.message || err}`);
        return;
      }
      if (out === null) {
        toast('Command Mode needs a local refinement server. Configure one in Settings.');
        return;
      }
    } else {
      const vc = extractVoiceCommands(raw);
      enter = vc.enter;
      const working = vc.text.replace(/(\[\[N[PL]\]\]\s*)+$/, (match) => {
        trail = match.includes('NP') ? '\n\n' : '\n';
        return '';
      });

      const standalone = standaloneSnippetTrigger(working, st.snips);
      if (standalone !== null) {
        out = (await expandSnippetsWithContext(standalone, st.snips)) + trail;
      } else {
        const segments = splitLineBreakSegments(working);
        const useAi = shouldUseAiCleanup(c, working, st.dict);
        const skipSnippetGuard =
          isModeAllowed(c, 'custom') && c.mode === 'custom' && Boolean(String(c.custom ?? '').trim());
        if (useAi) setStateLabel('Polishing…');

        const cleanedSegments = [];
        for (const seg of segments) {
          if (seg.type === 'break') {
            cleanedSegments.push(seg);
            continue;
          }
          if (!useAi) {
            cleanedSegments.push({
              type: 'text',
              value: basicCleanup(seg.value),
            });
            continue;
          }
          const maxChunkWords = buildPolishPrompts(c, seg.value, st.dict).maxChunkWords;
          const chunks = maxChunkWords
            ? splitAtSentenceEnds(seg.value, maxChunkWords)
            : [seg.value];
          const cleanedChunks = [];
          for (const chunk of chunks) {
            const matchedTriggers = matchedSnippetTriggers(chunk, st.snips);
            const chunkDict = matchedTriggers.length ? [...st.dict, ...matchedTriggers] : st.dict;
            const prompts = buildPolishPrompts(c, chunk, chunkDict);
            const polished = await callPolish(prompts);
            if (polished === null) {
              cleanedChunks.push(basicCleanup(chunk));
            } else if (hasDictionaryLeak(chunk, polished, st.dict)) {
              log('Ignored cleanup output that echoed dictionary terms');
              cleanedChunks.push(basicCleanup(chunk));
            } else if (
              !skipSnippetGuard &&
              !hasOnlyGroundedSnippetExpansions(chunk, polished, st.snips)
            ) {
              log('Ignored cleanup output that inserted an unspoken snippet trigger');
              cleanedChunks.push(basicCleanup(chunk));
            } else {
              cleanedChunks.push(polished);
            }
          }
          cleanedSegments.push({
            type: 'text',
            value: cleanedChunks.filter(Boolean).join(' '),
          });
        }

        out = joinLineBreakSegments(cleanedSegments);
        out = restoreLineBreakTokens(out);
        out = (await expandSnippetsWithContext(out, st.snips)) + trail;
      }
    }

    const entry = {
      t: Date.now(),
      raw,
      out,
      words: countWords(out),
      rw: countWords(raw),
      secs,
      mode: command ? 'command' : effectiveModeId(c),
    };
    st.hist.unshift(entry);
    st.hist = st.hist.slice(0, 500);
    persist({ immediate: true });
    renderRecent();

    if (c.autoPaste) {
      setStateLabel('Pasting…');
      const pasted = await paste(out, enter);
      if (c.notify && pasted) {
        invoke('notify_paste', { words: entry.words }).catch(log);
      }
      if (!pasted) return;
    }

    setLiveText(out);
  }

  async function processCapture(clipId, secs) {
    let outcomeMessage = null;
    try {
      const st = getState();
      const c = st.cfg;
      const wake = c.commandMode !== false && isCommandModeAllowed(c) ? c.wake : '';
      const sttDict = buildSttDictionaryPrompt(st.dict, { snips: st.snips, wake });
      setStateLabel('Transcribing…');
      const transcribed = await invoke('transcribe', {
        clipId,
        localUrl: c.sttUrl,
        localModel: c.sttModel || null,
        prompt: sttDict.prompt || null,
        dictionaryWords: sttDict.dictionaryWords,
      });
      const raw = stripLocalWhisperTimestamps(transcribed);

      if (!raw) {
        outcomeMessage = 'Heard nothing. Check your microphone.';
        return;
      }

      await finishDictation(raw, secs);
    } catch (err) {
      outcomeMessage = `Dictation failed: ${err.message || err}`;
    } finally {
      setUiPhase('idle', { syncOverlay: true });
      if (outcomeMessage) toast(outcomeMessage);
    }
  }

  return { callPolish, paste, preloadModels, processCapture };
}
