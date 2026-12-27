import { $, esc } from './dom.js';

export function formatBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

export function computeProgressPercent(downloaded, contentLength) {
  const dl = Number(downloaded);
  const total = Number(contentLength);
  if (!Number.isFinite(dl) || !Number.isFinite(total) || total <= 0) return null;
  return Math.max(0, Math.min(100, Math.round((dl / total) * 100)));
}

export function formatReleaseDate(dateStr) {
  if (!dateStr) return '';
  const parsed = new Date(dateStr);
  if (Number.isNaN(parsed.getTime())) {
    const match = String(dateStr).match(/^\d{4}-\d{2}-\d{2}/);
    return match ? match[0] : '';
  }
  return parsed.toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  });
}

export function shouldShowUpdateBanner({
  status,
  update,
  dismissedVersion,
  skippedVersion,
  inSettings,
}) {
  if (!update) return false;
  if (status === 'downloading' || status === 'installing') {
    return !inSettings;
  }
  if (status !== 'available') return false;
  if (inSettings) return false;
  if (dismissedVersion && dismissedVersion === update.version) return false;
  if (skippedVersion && skippedVersion === update.version) return false;
  return true;
}

export function shouldNotifyUpdate({ update, skippedVersion, notifiedVersion }) {
  if (!update || !update.version) return false;
  if (skippedVersion && skippedVersion === update.version) return false;
  if (notifiedVersion && notifiedVersion === update.version) return false;
  return true;
}

export function initUpdater({
  invoke,
  Channel,
  listen,
  getState,
  persist,
  flushStateSave,
  log,
  openView,
  canInstallUpdate,
}) {
  let currentVersion = '';
  let status = 'idle'; // idle | checking | up_to_date | available | downloading | installing | error
  let update = null;
  let errorMessage = '';
  let lastCheckedAt = null;
  let dismissedVersion = '';
  let downloadedBytes = 0;
  let contentLength = null;

  function isInSettings() {
    return $('#main')?.dataset.view === 'settings';
  }

  function formatLastChecked() {
    if (!lastCheckedAt) return '';
    return lastCheckedAt.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }

  function renderNavBadge() {
    const dot = $('#settingsUpdateDot');
    if (!dot) return;
    const skipped = getState().cfg.skippedUpdateVersion || '';
    const hasPending =
      Boolean(update) &&
      (status === 'available' || status === 'downloading' || status === 'installing') &&
      update.version !== skipped;
    dot.hidden = !hasPending;
  }

  function renderBanner() {
    const container = $('#updateBanner');
    if (!container) return;
    const skippedVersion = getState().cfg.skippedUpdateVersion || '';
    const visible = shouldShowUpdateBanner({
      status,
      update,
      dismissedVersion,
      skippedVersion,
      inSettings: isInSettings(),
    });
    if (!visible) {
      container.innerHTML = '';
      return;
    }

    const ver = esc(update.version);
    if (status === 'downloading' || status === 'installing') {
      const pct = computeProgressPercent(downloadedBytes, contentLength);
      const label =
        status === 'installing'
          ? `Installing ZFlow v${ver}… restarting shortly.`
          : pct !== null
            ? `Downloading ZFlow v${ver}… ${pct}%`
            : `Downloading ZFlow v${ver}… ${formatBytes(downloadedBytes)}`;
      const fillWidth = status === 'installing' ? 100 : pct ?? 15;
      container.innerHTML =
        `<div class="banner banner-update">` +
        `<div class="banner-update-copy"><p><b>${label}</b></p>` +
        `<div class="update-progress-bar banner-progress"><div class="update-progress-fill" style="width:${fillWidth}%"></div></div>` +
        `</div>` +
        `<button id="bUpdView" type="button">Details</button>` +
        `</div>`;
      const viewBtn = $('#bUpdView');
      if (viewBtn) viewBtn.onclick = () => openUpdateSettings();
      return;
    }

    const busy = !canInstallUpdate();
    const disabledAttr = busy ? ' disabled title="Finish current dictation to update"' : '';
    container.innerHTML =
      `<div class="banner banner-update">` +
      `<p><b>ZFlow v${ver} is available.</b> Update now or review release notes in Settings.</p>` +
      `<div class="banner-actions">` +
      `<button id="bUpdInstall" class="btn-primary" type="button"${disabledAttr}>Update &amp; restart</button>` +
      `<button id="bUpdView" type="button">Release notes</button>` +
      `<button id="bUpdDismiss" class="banner-dismiss" type="button" aria-label="Dismiss update notice" title="Dismiss">✕</button>` +
      `</div>` +
      `</div>`;

    const installBtn = $('#bUpdInstall');
    if (installBtn) installBtn.onclick = () => void installPendingUpdate();
    const viewBtn = $('#bUpdView');
    if (viewBtn) viewBtn.onclick = () => openUpdateSettings();
    const dismissBtn = $('#bUpdDismiss');
    if (dismissBtn) {
      dismissBtn.onclick = () => {
        dismissedVersion = update.version;
        renderBanner();
      };
    }
  }

  function renderCard() {
    const versionEl = $('#appVersion');
    if (versionEl) {
      versionEl.textContent = currentVersion ? `Current version: v${currentVersion}` : 'Current version: —';
    }

    const checkBtn = $('#checkUpdates');
    if (checkBtn) {
      const busyChecking = status === 'checking' || status === 'downloading' || status === 'installing';
      checkBtn.disabled = busyChecking;
      checkBtn.textContent = status === 'checking' ? 'Checking…' : 'Check for updates';
    }

    const statusEl = $('#updateStatus');
    if (statusEl) {
      if (status === 'checking') {
        statusEl.className = 'key-status';
        statusEl.textContent = 'Checking GitHub Releases…';
      } else if (status === 'up_to_date') {
        statusEl.className = 'key-status ok';
        const checked = formatLastChecked();
        statusEl.textContent = checked ? `You're up to date · Checked at ${checked}` : "You're up to date.";
      } else if (status === 'available' && update) {
        statusEl.className = 'key-status';
        statusEl.textContent = '';
      } else if (status === 'downloading') {
        statusEl.className = 'key-status';
        statusEl.textContent = '';
      } else if (status === 'installing') {
        statusEl.className = 'key-status ok';
        statusEl.textContent = 'Installing update… ZFlow will restart shortly.';
      } else if (status === 'error') {
        statusEl.className = 'key-status err';
        statusEl.textContent = errorMessage || 'Could not check for updates.';
      } else {
        statusEl.className = 'key-status';
        statusEl.textContent = 'Updates are delivered securely from GitHub Releases.';
      }
    }

    const panel = $('#updatePanel');
    if (panel) {
      const showPanel =
        Boolean(update) &&
        (status === 'available' || status === 'downloading' || status === 'installing');
      panel.hidden = !showPanel;
      if (showPanel) {
        const badgeEl = $('#updateVersionBadge');
        if (badgeEl) {
          const from = update.currentVersion || currentVersion;
          badgeEl.textContent = from ? `v${from} → v${update.version}` : `v${update.version}`;
        }
        const dateEl = $('#updateDate');
        if (dateEl) {
          const formatted = formatReleaseDate(update.date);
          dateEl.textContent = formatted ? `Released ${formatted}` : '';
          dateEl.hidden = !formatted;
        }
        const notesEl = $('#updateNotes');
        if (notesEl) {
          const body = String(update.body || '').trim();
          notesEl.textContent = body;
          notesEl.hidden = !body;
        }

        const progressWrap = $('#updateProgress');
        const fillEl = $('#updateProgressFill');
        const progressTextEl = $('#updateProgressText');
        const showProgress = status === 'downloading' || status === 'installing';
        if (progressWrap) progressWrap.hidden = !showProgress;
        if (showProgress && fillEl && progressTextEl) {
          const pct = computeProgressPercent(downloadedBytes, contentLength);
          if (status === 'installing') {
            fillEl.style.width = '100%';
            fillEl.classList.remove('indeterminate');
            progressTextEl.textContent = 'Download verified. Launching installer…';
          } else if (pct !== null) {
            fillEl.style.width = `${pct}%`;
            fillEl.classList.remove('indeterminate');
            progressTextEl.textContent = `Downloading… ${pct}% (${formatBytes(downloadedBytes)} / ${formatBytes(contentLength)})`;
          } else {
            fillEl.style.width = '35%';
            fillEl.classList.add('indeterminate');
            progressTextEl.textContent = `Downloading… ${formatBytes(downloadedBytes)}`;
          }
        }

        const installBtn = $('#installUpdate');
        const skipBtn = $('#skipUpdate');
        const busyDictation = !canInstallUpdate();
        if (installBtn) {
          const inFlight = status === 'downloading' || status === 'installing';
          installBtn.disabled = inFlight || busyDictation;
          installBtn.title = busyDictation ? 'Finish current dictation to update' : '';
          installBtn.textContent =
            status === 'installing'
              ? 'Installing…'
              : status === 'downloading'
                ? 'Downloading…'
                : 'Update & restart';
        }
        if (skipBtn) {
          const inFlight = status === 'downloading' || status === 'installing';
          skipBtn.hidden = inFlight;
          const isSkipped = getState().cfg.skippedUpdateVersion === update.version;
          skipBtn.textContent = isSkipped ? 'Skipped' : 'Skip this version';
          skipBtn.disabled = isSkipped;
        }
      }
    }

    renderNavBadge();
    renderBanner();
  }

  function openUpdateSettings() {
    openView('settings');
    requestAnimationFrame(() => {
      $('#updateCard')?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    });
  }

  async function checkForUpdates({ silent = false } = {}) {
    if (status === 'checking' || status === 'downloading' || status === 'installing') return;
    status = 'checking';
    errorMessage = '';
    if (!silent) renderCard();

    try {
      const result = await invoke('check_for_update');
      lastCheckedAt = new Date();
      if (result && result.version) {
        update = result;
        status = 'available';
        if (!silent) {
          dismissedVersion = '';
        }
        log(`Update available: v${result.version}`);

        const cfg = getState().cfg;
        if (
          silent &&
          shouldNotifyUpdate({
            update: result,
            skippedVersion: cfg.skippedUpdateVersion,
            notifiedVersion: cfg.notifiedUpdateVersion,
          })
        ) {
          cfg.notifiedUpdateVersion = result.version;
          persist();
          invoke('notify_update_available', { version: result.version }).catch(log);
        }
      } else {
        update = null;
        status = 'up_to_date';
        if (!silent) log('ZFlow is up to date');
      }
    } catch (err) {
      const msg = String(err?.message || err);
      log(`Update check failed: ${msg}`);
      if (silent) {
        status = update ? 'available' : 'idle';
      } else {
        status = 'error';
        errorMessage = msg;
      }
    }

    renderCard();
  }

  async function installPendingUpdate() {
    if (!update || status === 'downloading' || status === 'installing') return;
    if (!canInstallUpdate()) return;

    status = 'downloading';
    downloadedBytes = 0;
    contentLength = null;
    errorMessage = '';
    renderCard();

    flushStateSave();

    const onProgress = new Channel();
    onProgress.onmessage = (msg) => {
      if (!msg || typeof msg.event !== 'string') return;
      if (msg.event === 'started') {
        contentLength = msg.contentLength ?? null;
      } else if (msg.event === 'progress') {
        downloadedBytes = msg.downloaded ?? downloadedBytes;
        if (msg.contentLength != null) contentLength = msg.contentLength;
      } else if (msg.event === 'finished') {
        status = 'installing';
      }
      renderCard();
    };

    try {
      await invoke('install_update', { onProgress });
    } catch (err) {
      const msg = String(err?.message || err);
      log(`Update install failed: ${msg}`);
      status = 'error';
      errorMessage = `Update failed: ${msg}`;
      update = null;
      renderCard();
    }
  }

  function bindUI() {
    const autoCheckEl = $('#autoCheckUpdates');
    if (autoCheckEl) {
      autoCheckEl.checked = getState().cfg.autoCheckUpdates !== false;
      autoCheckEl.onchange = () => {
        getState().cfg.autoCheckUpdates = autoCheckEl.checked;
        persist();
      };
    }

    const checkBtn = $('#checkUpdates');
    if (checkBtn) {
      checkBtn.onclick = () => void checkForUpdates({ silent: false });
    }

    const installBtn = $('#installUpdate');
    if (installBtn) {
      installBtn.onclick = () => void installPendingUpdate();
    }

    const skipBtn = $('#skipUpdate');
    if (skipBtn) {
      skipBtn.onclick = () => {
        if (!update) return;
        getState().cfg.skippedUpdateVersion = update.version;
        dismissedVersion = update.version;
        persist({ immediate: true });
        renderCard();
      };
    }

    if (typeof listen === 'function') {
      listen('zflow://check-updates', () => {
        openUpdateSettings();
        void checkForUpdates({ silent: false });
      }).catch(log);
    }

    invoke('get_app_version')
      .then((ver) => {
        currentVersion = String(ver || '');
        renderCard();
      })
      .catch(log);

    renderCard();

    if (getState().cfg.autoCheckUpdates !== false) {
      setTimeout(() => {
        void checkForUpdates({ silent: true });
      }, 4500);
    }
  }

  return {
    bindUI,
    checkForUpdates,
    renderBanner,
    syncBusyState: renderCard,
  };
}
