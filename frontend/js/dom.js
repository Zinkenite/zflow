export const $ = (selector) => document.querySelector(selector);
export const $$ = (selector) => [...document.querySelectorAll(selector)];

export const esc = (value) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch],
  );

export function debounce(fn, delayMs) {
  let timer = null;
  return (...args) => {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      fn(...args);
    }, delayMs);
  };
}

const CHEVRON_SVG =
  '<svg class="dropdown-chevron" viewBox="0 0 12 12" aria-hidden="true">' +
  '<path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" d="M2.5 4.25L6 7.75l3.5-3.5"/>' +
  '</svg>';

let dropdownListenersBound = false;

export function closeAllDropdowns(except = null) {
  for (const el of $$('.dropdown.open')) {
    if (el === except) continue;
    el.classList.remove('open', 'drop-up');
    const trigger = el.querySelector('.dropdown-trigger');
    if (trigger) trigger.setAttribute('aria-expanded', 'false');
  }
}

function setDropdownOpen(wrap, trigger, open) {
  if (open) closeAllDropdowns(wrap);
  wrap.classList.toggle('open', open);
  trigger.setAttribute('aria-expanded', String(open));
  if (open) {
    const rect = wrap.getBoundingClientRect();
    const container = wrap.closest('main');
    const bounds = container ? container.getBoundingClientRect() : { top: 0, bottom: window.innerHeight };
    const spaceBelow = bounds.bottom - rect.bottom;
    const spaceAbove = rect.top - bounds.top;
    wrap.classList.toggle('drop-up', spaceBelow < 180 && spaceAbove > spaceBelow);
  } else {
    wrap.classList.remove('drop-up');
  }
}

export function openSelectDropdown(select) {
  if (!select || !select._dropdown) return;
  const { wrap, trigger } = select._dropdown;
  setDropdownOpen(wrap, trigger, true);
}

export function syncSelectUI(select) {
  if (!select || !select._dropdown) return;
  const { wrap, label, menu } = select._dropdown;
  const selected = select.options[select.selectedIndex];
  label.textContent = selected ? selected.textContent : '';
  label.classList.toggle('is-placeholder', Boolean(selected?.dataset.placeholder === 'true'));
  menu.replaceChildren();
  const realOptions = [...select.options].filter((opt) => opt.dataset.placeholder !== 'true');
  if (!realOptions.length) {
    const empty = document.createElement('div');
    empty.className = 'dropdown-empty';
    empty.textContent = select.dataset.emptyText || 'No options available';
    menu.append(empty);
    return;
  }
  for (const opt of realOptions) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'dropdown-option';
    btn.role = 'option';
    btn.textContent = opt.textContent;
    btn.setAttribute('aria-selected', String(opt.value === select.value));
    btn.onclick = () => {
      if (select.value !== opt.value) {
        select.value = opt.value;
        select.dispatchEvent(new Event('change', { bubbles: true }));
      }
      syncSelectUI(select);
      closeAllDropdowns();
      wrap.querySelector('.dropdown-trigger')?.focus();
    };
    menu.append(btn);
  }
}

export function enhanceSelects() {
  if (!dropdownListenersBound) {
    dropdownListenersBound = true;
    document.addEventListener('click', (event) => {
      if (!event.target.closest('.dropdown')) closeAllDropdowns();
    });
    document.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') closeAllDropdowns();
    });
  }

  for (const select of $$('select')) {
    if (select._dropdown) {
      syncSelectUI(select);
      continue;
    }
    const wrap = document.createElement('div');
    wrap.className = 'dropdown';
    select.parentNode.insertBefore(wrap, select);
    wrap.append(select);
    select.classList.add('dropdown-native');
    select.tabIndex = -1;

    const trigger = document.createElement('button');
    trigger.type = 'button';
    trigger.className = 'dropdown-trigger';
    trigger.setAttribute('aria-haspopup', 'listbox');
    trigger.setAttribute('aria-expanded', 'false');
    const label = document.createElement('span');
    label.className = 'dropdown-label';
    trigger.append(label);
    trigger.insertAdjacentHTML('beforeend', CHEVRON_SVG);

    const menu = document.createElement('div');
    menu.className = 'dropdown-menu';
    menu.role = 'listbox';

    wrap.append(trigger, menu, select);
    select._dropdown = { wrap, trigger, label, menu };
    select.addEventListener('focus', () => trigger.focus());

    trigger.onclick = (event) => {
      event.preventDefault();
      event.stopPropagation();
      const opening = !wrap.classList.contains('open');
      setDropdownOpen(wrap, trigger, opening);
    };

    trigger.onkeydown = (event) => {
      if (event.key === 'Escape') {
        closeAllDropdowns();
      } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const dir = event.key === 'ArrowDown' ? 1 : -1;
        const realIndices = [...select.options]
          .map((opt, idx) => (opt.dataset.placeholder === 'true' ? -1 : idx))
          .filter((idx) => idx >= 0);
        if (!realIndices.length) return;
        const pos = realIndices.indexOf(select.selectedIndex);
        const nextPos = pos === -1
          ? (dir > 0 ? 0 : realIndices.length - 1)
          : Math.max(0, Math.min(realIndices.length - 1, pos + dir));
        const next = realIndices[nextPos];
        if (next !== select.selectedIndex) {
          select.selectedIndex = next;
          select.dispatchEvent(new Event('change', { bubbles: true }));
          syncSelectUI(select);
        }
      }
    };

    syncSelectUI(select);
  }
}
