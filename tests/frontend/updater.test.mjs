import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  computeProgressPercent,
  formatBytes,
  formatReleaseDate,
  shouldNotifyUpdate,
  shouldShowUpdateBanner,
} from '../../frontend/js/updater.js';

describe('updater helpers', () => {
  it('formats byte sizes cleanly', () => {
    assert.equal(formatBytes(0), '0 B');
    assert.equal(formatBytes(-10), '0 B');
    assert.equal(formatBytes(512), '512 B');
    assert.equal(formatBytes(1024 * 64), '64 KB');
    assert.equal(formatBytes(1024 * 1024 * 8.4), '8.4 MB');
  });

  it('computes clamped download percentages', () => {
    assert.equal(computeProgressPercent(50, 100), 50);
    assert.equal(computeProgressPercent(120, 100), 100);
    assert.equal(computeProgressPercent(0, 100), 0);
    assert.equal(computeProgressPercent(50, null), null);
    assert.equal(computeProgressPercent(50, 0), null);
  });

  it('formats release dates safely', () => {
    assert.equal(formatReleaseDate(''), '');
    assert.equal(formatReleaseDate(null), '');
    assert.ok(formatReleaseDate('2026-12-27T20:00:00Z').includes('2026'));
    assert.equal(formatReleaseDate('2026-12-27 +00:00:00'), '2026-12-27');
  });

  it('decides banner visibility across states and views', () => {
    const update = { version: '1.1.0' };
    assert.equal(
      shouldShowUpdateBanner({
        status: 'available',
        update,
        dismissedVersion: '',
        skippedVersion: '',
        inSettings: false,
      }),
      true,
    );
    assert.equal(
      shouldShowUpdateBanner({
        status: 'available',
        update,
        dismissedVersion: '',
        skippedVersion: '',
        inSettings: true,
      }),
      false,
    );
    assert.equal(
      shouldShowUpdateBanner({
        status: 'available',
        update,
        dismissedVersion: '1.1.0',
        skippedVersion: '',
        inSettings: false,
      }),
      false,
    );
    assert.equal(
      shouldShowUpdateBanner({
        status: 'available',
        update,
        dismissedVersion: '',
        skippedVersion: '1.1.0',
        inSettings: false,
      }),
      false,
    );
    assert.equal(
      shouldShowUpdateBanner({
        status: 'downloading',
        update,
        dismissedVersion: '1.1.0',
        skippedVersion: '1.1.0',
        inSettings: false,
      }),
      true,
    );
  });

  it('deduplicates tray notifications per version', () => {
    const update = { version: '1.1.0' };
    assert.equal(shouldNotifyUpdate({ update, skippedVersion: '', notifiedVersion: '' }), true);
    assert.equal(shouldNotifyUpdate({ update, skippedVersion: '1.1.0', notifiedVersion: '' }), false);
    assert.equal(shouldNotifyUpdate({ update, skippedVersion: '', notifiedVersion: '1.1.0' }), false);
    assert.equal(shouldNotifyUpdate({ update, skippedVersion: '1.0.1', notifiedVersion: '1.0.1' }), true);
  });
});
