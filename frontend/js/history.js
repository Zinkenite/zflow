import { $, debounce, esc } from './dom.js';
import { clearHistory, exportHistoryData } from './state.js';
import { computeStats, MODES } from './text.js';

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

export function initHistory({ getState, persist, toast }) {
  let clearConfirmTimer = null;

  function renderStats() {
    const stats = computeStats(getState().hist);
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

  function renderRecent() {
    const recent = getState().hist.slice(0, 4);
    $('#recent').innerHTML = recent.length
      ? recent.map(entryHTML).join('')
      : '<div class="empty">Nothing yet. Your first dictation shows up here.</div>';
    renderStats();
  }

  function renderHistory() {
    const query = ($('#q').value || '').toLowerCase();
    const matches = getState().hist.filter((entry) => {
      if (!query) return true;
      const out = String(entry?.out ?? '').toLowerCase();
      const raw = String(entry?.raw ?? '').toLowerCase();
      return out.includes(query) || raw.includes(query);
    });
    $('#hist').innerHTML = matches.length
      ? matches.map(entryHTML).join('')
      : `<div class="empty">${query ? 'No matches.' : 'No history yet.'}</div>`;
  }

  $('#q').oninput = debounce(renderHistory, 120);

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

  async function onEntryClick(event) {
    const copyBtn = event.target.closest('[data-copy]');
    const delBtn = event.target.closest('[data-del]');
    const st = getState();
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
      persist({ immediate: true });
      renderRecent();
      renderHistory();
    }
  }

  $('#recent').addEventListener('click', onEntryClick);
  $('#hist').addEventListener('click', onEntryClick);

  return { renderStats, renderRecent, renderHistory };
}
